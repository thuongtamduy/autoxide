//! Chia sẻ bản ghi quyết định trên bản ghi mới nhất: người gọi còn với tới bản ghi không, nút nhận có trong cây không —
//! dữ liệu dẫn tới một lần ghi, nên đọc `read_latest()`, không đọc bản sao trễ (`TestDatabase::freeze_reads`). Chạy
//! trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::{Grant, OrgTarget, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation, ShareTarget};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

const READ: Permission = ScopedPermission::new("probe.read", "Read probes.").permission();
const WRITE: Permission = ScopedPermission::new("probe.write", "Edit probes.").permission();
const ITEMS: ShareKind = ShareKind::new(
    "probe.item",
    WRITE,
    &[ShareRelation::new("viewer", &[READ]), ShareRelation::new("editor", &[READ, WRITE])],
);
const ITEM: Uuid = Uuid::from_u128(0x1);
/// Nút của bản ghi: cố định, để test chuyển nút (không chuyển bản ghi).
const NODE: OrgId = OrgId::from_uuid(Uuid::from_u128(0xA1));

struct Items;

#[async_trait::async_trait]
impl ShareTarget for Items {
    async fn target(&self, _: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error> {
        Ok((id == ITEM).then(|| OrgTarget::unowned(NODE)))
    }
}

struct Probe;

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([READ, WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.shareable(ITEMS, Arc::new(Items))
    }
}

fn manager(org: OrgId) -> Principal {
    Principal::with_grants(
        Uuid::from_u128(7),
        [
            ("probe.read".to_owned(), Grant::new(org, Scope::Subtree)),
            ("probe.write".to_owned(), Grant::new(org, Scope::Subtree)),
        ],
    )
}

fn share(subject_kind: &str, subject_id: Uuid) -> serde_json::Value {
    json!({
        "object_kind": "probe.item", "object_id": ITEM,
        "subject_kind": subject_kind, "subject_id": subject_id, "relation": "viewer",
    })
}

#[tokio::test]
async fn chia_se_doc_ban_moi_nhat_khong_doc_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let (a, b) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let app =
            TestApp::builder(test).principal("a", manager(a)).module(Probe).build().await.unwrap();
        // Cây: gốc → A → NODE (nút của bản ghi), gốc → B.
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, a, 8).await.unwrap();
        write.commit().await.unwrap();

        let answer = app
            .post("/api/v1/kernel/shares")
            .token("a")
            .json(share("user", Uuid::now_v7()))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());

        // Bản đọc dừng ở đây. Nút C mới dưới A chia được ngay: kiểm nút đọc bản mới nhất.
        test.freeze_reads(app.database()).await.unwrap();
        let c = OrgId::from_uuid(Uuid::now_v7());
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, c, a, 8).await.unwrap();
        write.commit().await.unwrap();
        let answer = app
            .post("/api/v1/kernel/shares")
            .token("a")
            .json(share("org", c.as_uuid()))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());

        // Nút của bản ghi chuyển sang B: người chỉ có phạm vi A không còn chia sẻ được, dù bản sao đọc còn thấy cây cũ.
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, DEFAULT_TENANT, NODE, b, 8).await.unwrap();
        write.commit().await.unwrap();
        let answer = app
            .post("/api/v1/kernel/shares")
            .token("a")
            .json(share("user", Uuid::now_v7()))
            .unchecked()
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.text());
        assert_eq!(answer.json()["code"], "kernel.share_object_not_found");
    })
    .await
    .unwrap();
}

/// Tool chia sẻ: cùng service và cùng chốt với REST (chia, liệt kê, thu hồi); agent chia sẻ thì chờ người duyệt, thu hồi thì
/// không.
#[tokio::test]
async fn tool_chia_se_cung_rest() {
    TestDatabase::run(async |test| {
        let a = OrgId::from_uuid(Uuid::now_v7());
        let agent = manager(a).with_actor_kind(autoxide_kernel::access::ActorKind::Agent);
        let app = TestApp::builder(test)
            .principal("a", manager(a))
            .principal("agent", agent)
            .module(Probe)
            .build()
            .await
            .unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, a, 8).await.unwrap();
        write.commit().await.unwrap();
        let mcp = app.mcp("a").await.unwrap();
        let call = async |client: &autoxide_testkit::mcp::McpClient,
                          name: &str,
                          arguments: serde_json::Value| {
            client
                .call_tool(autoxide_testkit::tool(name, arguments))
                .await
                .unwrap()
                .structured_content
                .unwrap()
        };
        let rest = async |uri: &str| app.get(uri).token("a").send().await.unwrap().json();

        let kinds = call(&mcp, "kernel.list_share_kinds", json!({"limit": 5})).await;
        assert_eq!(kinds, rest("/api/v1/kernel/shares/kinds?limit=5").await);
        let shared = call(&mcp, "kernel.share_record", share("user", Uuid::now_v7())).await;
        let id = shared["data"]["id"].as_str().unwrap().to_owned();
        let list = format!("object_kind=probe.item&object_id={ITEM}&limit=5");
        let listed = call(
            &mcp,
            "kernel.list_shares",
            json!({"object_kind": "probe.item", "object_id": ITEM, "limit": 5}),
        )
        .await;
        assert_eq!(listed, rest(&format!("/api/v1/kernel/shares?{list}")).await);
        assert_eq!(listed["data"].as_array().unwrap().len(), 1, "{listed}");

        let agent = app.mcp("agent").await.unwrap();
        let held = call(&agent, "kernel.share_record", share("user", Uuid::now_v7())).await;
        assert_eq!(held["code"], "approval_required", "{held}");
        // Thu hồi chỉ thu hẹp quyền: agent làm ngay, như REST.
        let revoked = call(&agent, "kernel.revoke_share", json!({"id": id})).await;
        assert_eq!(revoked["data"]["revoked"], true, "{revoked}");
        let shared = call(&mcp, "kernel.share_record", share("user", Uuid::now_v7())).await;
        let path = format!("/api/v1/kernel/shares/{}", shared["data"]["id"].as_str().unwrap());
        let revoked = app.delete(&path).token("agent").send().await.unwrap();
        assert_eq!(revoked.status_code(), StatusCode::NO_CONTENT, "{}", revoked.text());

        let shared = call(&mcp, "kernel.share_record", share("user", Uuid::now_v7())).await;
        let id = shared["data"]["id"].as_str().unwrap().to_owned();
        let revoked = call(&mcp, "kernel.revoke_share", json!({"id": id})).await;
        assert_eq!(revoked["data"]["revoked"], true, "{revoked}");
        let again = call(&mcp, "kernel.revoke_share", json!({"id": id})).await;
        assert_eq!(again["code"], "kernel.share_not_found", "{again}");
    })
    .await
    .unwrap();
}

/// `Principal::access_on`: nguồn quyền đọc một bản ghi — phạm vi của chính người đọc, hay chỉ nhờ chia sẻ; không đọc
/// được thì `None`, đúng như `check_on`.
#[tokio::test]
async fn nguon_quyen_doc_pham_vi_hay_chia_se() {
    use autoxide_kernel::unstable::access::RecordAccess;
    TestDatabase::run(async |test| {
        let (a, b) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let reader = Uuid::from_u128(8);
        let app =
            TestApp::builder(test).principal("a", manager(a)).module(Probe).build().await.unwrap();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, NODE, a, 8).await.unwrap();
        write.commit().await.unwrap();
        let tenant = app.default_tenant();
        let read = tenant.db().read_latest();
        let target = OrgTarget::unowned(NODE);
        let access = async |principal: &Principal| {
            principal.access_on(&read, &READ, &ITEMS, ITEM, target).await.unwrap()
        };
        // Người đọc chỉ có quyền ở nhánh B: chưa chia sẻ thì không đọc được.
        let at_b = Principal::with_grants(
            reader,
            [("probe.read".to_owned(), Grant::new(b, Scope::Subtree))],
        );
        assert_eq!(access(&manager(a)).await, Some(RecordAccess::Scope));
        assert_eq!(access(&at_b).await, None);
        let decision = at_b.check_on(&read, &READ, &ITEMS, ITEM, target).await.unwrap();
        assert_eq!(decision, autoxide_kernel::access::Decision::OutOfScope);

        let answer = app
            .post("/api/v1/kernel/shares")
            .token("a")
            .json(share("user", reader))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        assert_eq!(access(&at_b).await, Some(RecordAccess::Share));
        // Theo lô (một trang): cùng câu trả lời với từng bản ghi, cùng thứ tự.
        let page = [
            (ITEM, target),
            (Uuid::from_u128(0x2), OrgTarget::unowned(b)),
            (Uuid::from_u128(0x3), target),
        ];
        for (principal, expected) in [
            (manager(a), [Some(RecordAccess::Scope), None, Some(RecordAccess::Scope)]),
            (at_b.clone(), [Some(RecordAccess::Share), Some(RecordAccess::Scope), None]),
        ] {
            let many = principal.access_on_many(&read, &READ, &ITEMS, &page).await.unwrap();
            assert_eq!(many, expected);
            for ((id, at), answer) in page.iter().zip(&many) {
                assert_eq!(
                    principal.access_on(&read, &READ, &ITEMS, *id, *at).await.unwrap(),
                    *answer
                );
            }
        }
        // Id trùng, rỗng, và rào nhánh: người được chia sẻ mà bị rào ở nhánh B không tới bản ghi ở nhánh A qua chia sẻ.
        let twice = [(ITEM, target), (ITEM, target)];
        let many = at_b.access_on_many(&read, &READ, &ITEMS, &twice).await.unwrap();
        assert_eq!(many, [Some(RecordAccess::Share), Some(RecordAccess::Share)]);
        assert!(at_b.access_on_many(&read, &READ, &ITEMS, &[]).await.unwrap().is_empty());
        let fenced = at_b.clone().with_fence(b);
        let many = fenced.access_on_many(&read, &READ, &ITEMS, &page).await.unwrap();
        for ((id, at), answer) in page.iter().zip(&many) {
            assert_eq!(fenced.access_on(&read, &READ, &ITEMS, *id, *at).await.unwrap(), *answer);
        }
        assert_eq!(many[0], None, "fenced to B: the share of a record in A does not reach it");
        // Nhiều bản ghi hơn một khúc truy vấn (500): vẫn đúng.
        let large: Vec<(Uuid, OrgTarget)> = (0..1200u128)
            .map(|n| (Uuid::from_u128(0x10_000 + n), target))
            .chain([(ITEM, target)])
            .collect();
        let many = at_b.access_on_many(&read, &READ, &ITEMS, &large).await.unwrap();
        assert_eq!(many.iter().filter(|answer| answer.is_some()).count(), 1);
        assert_eq!(many[1200], Some(RecordAccess::Share));
        // API key "chỉ bản ghi đã chọn" của người quản lý nhánh A: chỉ tới bản ghi chia cho key, nguồn là chia sẻ.
        let key = Uuid::from_u128(0x4e7);
        let shares = app.api::<autoxide_kernel::unstable::access::Shares>().unwrap();
        let chosen = shares
            .prepare_for_key(
                &tenant,
                &manager(a),
                &[("probe.item".to_owned(), ITEM, "viewer".to_owned())],
            )
            .await
            .unwrap();
        let tx = tenant.db().begin_write().await.unwrap();
        shares.grant_to_key(&tx, &tenant, key, &manager(a), &chosen, None).await.unwrap();
        tx.commit().await.unwrap();
        let keyed = manager(a).via_api_key(key).with_record_fence(["probe.read".to_owned()]);
        let many = keyed.access_on_many(&read, &READ, &ITEMS, &page).await.unwrap();
        assert_eq!(many, [Some(RecordAccess::Share), None, None]);
        for ((id, at), answer) in page.iter().zip(&many) {
            assert_eq!(keyed.access_on(&read, &READ, &ITEMS, *id, *at).await.unwrap(), *answer);
        }
        let none = Principal::new(reader, Vec::<String>::new());
        assert_eq!(
            none.access_on_many(&read, &READ, &ITEMS, &page).await.unwrap(),
            [None, None, None]
        );
        // Không có permission nào: không đọc được, kể cả khi bản ghi được chia cho họ.
        let bare = Principal::new(reader, Vec::<String>::new());
        assert_eq!(access(&bare).await, None);
    })
    .await
    .unwrap();
}

// Mặc định của `ShareTarget::targets`: hỏi `target` từng id, bỏ id không có.
#[tokio::test]
async fn nut_theo_lo_mac_dinh_hoi_tung_ban_ghi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Probe).build().await.unwrap();
        let tenant = app.default_tenant();
        let found = Items.targets(&tenant, &[Uuid::from_u128(2), ITEM]).await.unwrap();
        assert_eq!(found, vec![(ITEM, OrgTarget::unowned(NODE))]);
    })
    .await
    .unwrap();
}
