//! Chia sẻ ghi chú — ví dụ mẫu của "bản ghi chia sẻ được": chia sẻ mở rộng ghi chú nào người nhận
//! với tới, không thêm permission; không trao quyền mình không có; hết hạn / thu hồi có hiệu lực ở request kế;
//! chia cho role, cho nút; API key "chỉ bản ghi đã chọn" chỉ thấy ghi chú chia cho key. Danh sách (`scope_on`)
//! và đọc từng ghi chú (`require_on`) luôn khớp. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::{Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::access::Shares;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const READ: &str = "notes.read";
const WRITE: &str = "notes.write";
/// Chia sẻ ghi chú không phải của mình đòi quyền này (`ShareKind::guarded_by`); chủ không cần.
const PERSONAL: &str = "notes.read_personal";
const ROLE: Uuid = Uuid::from_u128(0xA0);
const KEY: Uuid = Uuid::from_u128(0xC0FFEE);

struct Tree {
    a: OrgId,
    b: OrgId,
}

fn member(user: u128, org: OrgId, grants: &[(&str, Scope)]) -> Principal {
    Principal::with_grants(
        Uuid::from_u128(user),
        grants.iter().map(|(name, scope)| {
            ((*name).to_owned(), autoxide_kernel::access::Grant::new(org, *scope))
        }),
    )
}

/// API key "chỉ bản ghi đã chọn" của `north` (user 1).
fn fenced_key(a: OrgId) -> Principal {
    member(1, a, &[(READ, Scope::Subtree), (WRITE, Scope::Subtree)])
        .via_api_key(KEY)
        .with_record_fence([READ.to_owned(), WRITE.to_owned()])
}

/// Hạn của lần kích hoạt của `elevated` (cố định cho cả lần chạy test, đủ xa để chưa hết).
fn elevated_until() -> autoxide_kernel::time::Timestamp {
    static UNTIL: std::sync::OnceLock<autoxide_kernel::time::Timestamp> =
        std::sync::OnceLock::new();
    *UNTIL.get_or_init(|| {
        autoxide_kernel::time::Timestamp::now() + autoxide_kernel::time::Duration::from_hours(1)
    })
}

async fn app(test: &TestDatabase) -> (TestApp, Tree) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let tree = Tree { a: org(), b: org() };
    let full = [(READ, Scope::Subtree), (WRITE, Scope::Subtree), (PERSONAL, Scope::Subtree)];
    let app = TestApp::builder(test)
        .principal("north", member(1, tree.a, &full))
        .principal("south", member(2, tree.b, &full))
        // Chỉ ghi chú của mình, giữ role `ROLE`.
        .principal(
            "member",
            member(3, tree.b, &[(READ, Scope::Own), (WRITE, Scope::Own)]).with_roles([ROLE]),
        )
        // Quyền tạm: role đang kích hoạt tới `ELEVATED_UNTIL`; membership có điều kiện IP / giờ.
        .principal(
            "elevated",
            member(6, tree.a, &full).with_roles([ROLE]).with_temporary_access(
                Some(elevated_until()),
                false,
                [ROLE],
                [tree.a.as_uuid()],
            ),
        )
        // Đang kích hoạt role toàn quyền; membership cố định ở nút A và role `ROLE` (chờ MFA) không có hiệu lực lúc
        // này nhưng vẫn là "của mình".
        .principal(
            "elevated_admin",
            Principal::with_all_permissions(Uuid::from_u128(8)).with_temporary_access(
                Some(elevated_until()),
                false,
                [ROLE],
                [tree.a.as_uuid()],
            ),
        )
        .principal(
            "conditional",
            member(7, tree.a, &full).with_temporary_access(None, true, [], [tree.a.as_uuid()]),
        )
        // Phiên cũ ở khách đánh dấu `notes.read` là nhạy cảm (`auth.step_up_permissions`): chia `viewer` là trao nó.
        .principal(
            "stale",
            member(10, tree.a, &full).with_step_up(
                autoxide_kernel::unstable::access::StepUp::new(
                    None,
                    autoxide_kernel::time::Duration::from_mins(15),
                )
                .with_marked([READ.to_owned()]),
            ),
        )
        // Không có permission nào của `notes`: chia sẻ không cho thêm quyền.
        .principal("nobody", member(4, tree.b, &[]))
        // Ghi được cả nhánh A nhưng không đọc: quản lý chia sẻ được, không chia `viewer` được.
        .principal(
            "writer",
            member(5, tree.a, &[(WRITE, Scope::Subtree), (PERSONAL, Scope::Subtree)]),
        )
        // API key "chỉ bản ghi đã chọn" của `north`.
        .principal("key", fenced_key(tree.a))
        // Toàn khách nhưng là key gắn nút A: bản ghi được chia ở nhánh B vẫn ngoài rào.
        .principal(
            "fenced",
            member(9, root_of(DEFAULT_TENANT), &full)
                .via_api_key(Uuid::from_u128(0xF9))
                .with_fence(tree.a),
        )
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, tree.a, root, 8).await.unwrap();
    OrgTree::insert(&write, DEFAULT_TENANT, tree.b, root, 8).await.unwrap();
    write.commit().await.unwrap();
    (app, tree)
}

async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

async fn create(app: &TestApp, who: &str, title: &str, org: OrgId) -> String {
    let body = json!({"title": title, "body": "", "org_id": org.as_uuid()});
    let (status, created) = call(app, "POST", "/notes", who, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// Tên các ghi chú trong danh sách của `who` — và mỗi ghi chú trong danh sách mở được (danh sách khớp kiểm từng
/// bản ghi).
async fn titles(app: &TestApp, who: &str) -> Vec<String> {
    let (status, listed) = call(app, "GET", "/notes?order=asc", who, None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let mut titles = Vec::new();
    for note in listed["data"].as_array().unwrap() {
        let (status, one) =
            call(app, "GET", &format!("/notes/{}", note["id"].as_str().unwrap()), who, None).await;
        assert_eq!(status, StatusCode::OK, "listed but not readable: {one}");
        titles.push(note["title"].as_str().unwrap().to_owned());
    }
    titles
}

async fn share(
    app: &TestApp,
    who: &str,
    note: &str,
    kind: &str,
    subject: Uuid,
    relation: &str,
) -> (StatusCode, Value) {
    let body = json!({
        "object_kind": "notes.note",
        "object_id": note,
        "subject_kind": kind,
        "subject_id": subject,
        "relation": relation,
    });
    call(app, "POST", "/kernel/shares", who, Some(body)).await
}

#[tokio::test]
async fn chia_se_mo_rong_ban_ghi_khong_them_quyen() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        assert!(titles(&app, "south").await.is_empty());
        let (status, _) = call(&app, "GET", &format!("/notes/{note}"), "south", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, shared) =
            share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        assert_eq!(titles(&app, "south").await, ["north plan"]);
        // `viewer` không cho sửa dù `south` có `notes.write` (ở nhánh B).
        let edit = json!({"body": "changed"});
        let (status, refused) =
            call(&app, "PATCH", &format!("/notes/{note}"), "south", Some(edit.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "org_out_of_scope");
        // Chia lại cùng chủ thể, cùng quan hệ: 200, một dòng.
        let (status, again) =
            share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["data"]["id"], shared["data"]["id"]);
        let (status, _) = share(&app, "north", &note, "user", Uuid::from_u128(2), "editor").await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, edited) =
            call(&app, "PATCH", &format!("/notes/{note}"), "south", Some(edit)).await;
        assert_eq!(status, StatusCode::OK, "{edited}");

        // Người không có `notes.read` ở đâu cả: chia sẻ không cho thêm permission.
        let (status, _) = share(&app, "north", &note, "user", Uuid::from_u128(4), "viewer").await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, refused) = call(&app, "GET", &format!("/notes/{note}"), "nobody", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "permission_denied");
        let (status, _) = call(&app, "GET", "/notes", "nobody", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Các loại bản ghi chia sẻ được: chỉ cần đăng nhập; ghi chú nằm trong đó.
        let (status, kinds) = call(&app, "GET", "/kernel/shares/kinds", "nobody", None).await;
        assert_eq!(status, StatusCode::OK, "{kinds}");
        assert!(
            kinds["data"].as_array().unwrap().iter().any(|kind| kind["kind"] == "notes.note"),
            "{kinds}"
        );

        // Danh sách chia sẻ của ghi chú: chỉ người quản lý được.
        let uri = format!("/kernel/shares?object_kind=notes.note&object_id={note}&order=asc");
        let (status, listed) = call(&app, "GET", &uri, "north", None).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(listed["data"].as_array().unwrap().len(), 3);
        let (status, _) = call(&app, "GET", &uri, "nobody", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Thu hồi: có hiệu lực ở request kế tiếp.
        for row in listed["data"].as_array().unwrap() {
            let (status, _) = call(
                &app,
                "DELETE",
                &format!("/kernel/shares/{}", row["id"].as_str().unwrap()),
                "north",
                None,
            )
            .await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        assert!(titles(&app, "south").await.is_empty());
        let (status, _) = call(&app, "GET", &format!("/notes/{note}"), "south", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_trao_quyen_minh_khong_co() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        // Người không thấy ghi chú: như không có.
        let (status, refused) =
            share(&app, "south", &note, "user", Uuid::from_u128(3), "viewer").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
        // Quản lý được (có `notes.write` trên ghi chú) nhưng thiếu `notes.read`: không chia `viewer` được.
        let (status, refused) =
            share(&app, "writer", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "kernel.share_escalation");
        // Người được chia `viewer` không chia tiếp được (quản lý cần `notes.write` trên ghi chú).
        share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
        let (status, _) = share(&app, "south", &note, "user", Uuid::from_u128(3), "viewer").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Đầu vào sai: báo một lần.
        let body = json!({
            "object_kind": "notes.note", "object_id": note, "subject_kind": "api_key",
            "subject_id": KEY, "relation": "owner", "expires_at": "2000-01-01T00:00:00Z",
        });
        let (status, refused) = call(&app, "POST", "/kernel/shares", "north", Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["errors"].as_array().unwrap().len(), 3, "{refused}");
        let (status, refused) =
            share(&app, "north", &Uuid::now_v7().to_string(), "user", Uuid::from_u128(2), "viewer")
                .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(refused["code"], "kernel.share_object_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chia_cho_role_cho_nut_va_het_han() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let by_role = create(&app, "north", "for the role", tree.a).await;
        let by_unit = create(&app, "north", "for unit B", tree.a).await;
        let brief = create(&app, "north", "brief", tree.a).await;
        assert!(titles(&app, "member").await.is_empty());
        share(&app, "north", &by_role, "role", ROLE, "viewer").await;
        assert_eq!(titles(&app, "member").await, ["for the role"]);
        assert!(titles(&app, "south").await.is_empty(), "south does not hold the role");
        let (status, _) = share(&app, "north", &by_unit, "org", tree.b.as_uuid(), "viewer").await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(titles(&app, "south").await, ["for unit B"]);
        assert_eq!(titles(&app, "member").await, ["for the role", "for unit B"]);
        // Chia cho một nút không có trong cây: lỗi ở ô `subject_id`.
        let (status, _) = share(&app, "north", &by_unit, "org", Uuid::now_v7(), "viewer").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // Hết hạn: không cần ai thu hồi.
        let soon =
            autoxide_kernel::time::Timestamp::now() + autoxide_kernel::time::Duration::from_secs(1);
        let body = json!({
            "object_kind": "notes.note", "object_id": brief, "subject_kind": "user",
            "subject_id": Uuid::from_u128(2), "relation": "viewer", "expires_at": soon,
        });
        let (status, created) = call(&app, "POST", "/kernel/shares", "north", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(titles(&app, "south").await, ["for unit B", "brief"]);
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert_eq!(titles(&app, "south").await, ["for unit B"]);
        let (status, _) = call(&app, "GET", &format!("/notes/{brief}"), "south", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Xoá ghi chú thì xoá luôn các chia sẻ của nó.
        let (status, _) = call(&app, "DELETE", &format!("/notes/{by_role}"), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let uri = format!("/kernel/shares?object_kind=notes.note&object_id={by_role}");
        let (status, _) = call(&app, "GET", &uri, "north", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "the note is gone");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn api_key_chi_ban_ghi_da_chon() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let chosen = create(&app, "north", "chosen", tree.a).await;
        create(&app, "north", "other", tree.a).await;
        let south = create(&app, "south", "south only", tree.b).await;
        // Chưa chọn bản ghi nào: key không thấy gì, dù chủ key thấy cả nhánh A.
        assert!(titles(&app, "key").await.is_empty());
        assert_eq!(titles(&app, "north").await, ["chosen", "other"]);

        let shares = app.api::<Shares>().unwrap();
        let tenant = app.default_tenant();
        let owner = member(1, tree.a, &[(READ, Scope::Subtree), (WRITE, Scope::Subtree)]);
        // Bản ghi chủ key không với tới: từ chối, báo theo vị trí.
        let refused = shares
            .prepare_for_key(
                &tenant,
                &owner,
                &[("notes.note".to_owned(), south.parse().unwrap(), "viewer".to_owned())],
            )
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "validation_failed");
        let chosen_id: Uuid = chosen.parse().unwrap();
        let records = shares
            .prepare_for_key(
                &tenant,
                &owner,
                &[("notes.note".to_owned(), chosen_id, "viewer".to_owned())],
            )
            .await
            .unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        shares.grant_to_key(&write, &tenant, KEY, &owner, &records, None).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(
            shares.of_key(&tenant, KEY).await.unwrap(),
            [("notes.note".to_owned(), chosen_id, "viewer".to_owned())]
        );

        assert_eq!(titles(&app, "key").await, ["chosen"]);
        // `viewer` chỉ đọc: key không sửa được dù chủ key sửa được.
        let (status, _) =
            call(&app, "PATCH", &format!("/notes/{chosen}"), "key", Some(json!({"body": "x"})))
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Ghi chú chia cho chủ key (không cho key) không mở rộng key.
        share(&app, "south", &south, "user", Uuid::from_u128(1), "viewer").await;
        assert_eq!(titles(&app, "north").await, ["chosen", "other", "south only"]);
        assert_eq!(titles(&app, "key").await, ["chosen"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_duoc_chia_khong_chia_tiep_khong_tu_gia_han() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let soon = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_secs(3600);
        let body = json!({
            "object_kind": "notes.note", "object_id": note, "subject_kind": "user",
            "subject_id": Uuid::from_u128(2), "relation": "editor", "expires_at": soon,
        });
        let (status, shared) = call(&app, "POST", "/kernel/shares", "north", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        // `editor` sửa được nhưng không quản lý chia sẻ: không tự bỏ hạn, không chia tiếp, không thu hồi.
        let (status, _) = share(&app, "south", &note, "user", Uuid::from_u128(2), "editor").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = share(&app, "south", &note, "org", tree.b.as_uuid(), "viewer").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let id = shared["data"]["id"].as_str().unwrap();
        let (status, _) =
            call(&app, "DELETE", &format!("/kernel/shares/{id}"), "south", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let uri = format!("/kernel/shares?object_kind=notes.note&object_id={note}");
        let (_, listed) = call(&app, "GET", &uri, "north", None).await;
        assert_eq!(
            listed["data"][0]["expires_at"], shared["data"]["expires_at"],
            "expiry unchanged"
        );
        // Người không có permission quản lý: 403 như nhau dù bản ghi có hay không (không dò được bản ghi).
        let (status, _) = share(&app, "nobody", &note, "user", Uuid::from_u128(4), "viewer").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let missing = Uuid::now_v7().to_string();
        let (status, _) =
            share(&app, "nobody", &missing, "user", Uuid::from_u128(4), "viewer").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn key_chi_ban_ghi_dong_o_moi_duong_khac() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        // Tạo ghi chú đi đường không xét chia sẻ (`require_write_at`): key chỉ bản ghi bị đóng.
        let body = json!({"title": "by key", "body": "", "org_id": tree.a.as_uuid()});
        let (status, refused) = call(&app, "POST", "/notes", "key", Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        let (status, _) = call(&app, "GET", &format!("/notes/{note}"), "key", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Luồng thay đổi cho app ngoại tuyến không xét chia sẻ: key không nhận ghi chú nào (kể cả ID).
        let (status, changes) = call(&app, "GET", "/notes/changes", "key", None).await;
        assert_eq!(status, StatusCode::OK, "{changes}");
        assert_eq!(changes["data"].as_array().unwrap().len(), 0, "{changes}");
        let (_, own) = call(&app, "GET", "/notes/changes", "north", None).await;
        assert_eq!(own["data"].as_array().unwrap().len(), 1, "{own}");

        // Luật tự động hoá lưu bằng key: quyền lúc chạy dựng lại từ chủ key, giới hạn bởi bản chụp — rào vẫn còn.
        let tenant = app.default_tenant();
        let catalog = autoxide_kernel::unstable::access::PermissionCatalog::new(vec![(
            "notes",
            crate::permissions::all(),
        )])
        .unwrap();
        let limit = fenced_key(tree.a).snapshot().restore();
        let owner = member(1, tree.a, &[(READ, Scope::Subtree), (WRITE, Scope::Subtree)]);
        let bounded = owner.bounded_by(&tenant, &limit, &catalog).await.unwrap().via_api_key(KEY);
        assert!(bounded.has_record_fence());
        let read = tenant.db().read();
        let target = autoxide_kernel::access::OrgTarget::owned(tree.a, Some(Uuid::from_u128(1)));
        let read_permission = &crate::permissions::NOTES_READ;
        assert_eq!(
            bounded.check(&read, read_permission, target).await.unwrap(),
            autoxide_kernel::access::Decision::OutOfScope
        );
        let id: Uuid = note.parse().unwrap();
        let shares = crate::permissions::NOTE_SHARES;
        assert_eq!(
            bounded.check_on(&read, read_permission, &shares, id, target).await.unwrap(),
            autoxide_kernel::access::Decision::OutOfScope
        );
    })
    .await
    .unwrap();
}

/// Danh sách bằng đúng tập ghi chú mở được, với chia sẻ sinh ngẫu nhiên (người, role, nút; `viewer` / `editor`),
/// người theo nhánh, người chỉ-của-mình, key gắn nút A và key chỉ bản ghi đã chọn.
#[tokio::test]
async fn danh_sach_khop_kiem_tung_ban_ghi_voi_chia_se_ngau_nhien() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let mut seed: u64 = 0x5EED_0054;
        let mut next = move |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut notes = Vec::new();
        for index in 0..12 {
            let (who, org) = if next(2) == 0 { ("north", tree.a) } else { ("south", tree.b) };
            notes.push(create(&app, who, &format!("note {index}"), org).await);
        }
        let subjects = [
            ("user", Uuid::from_u128(2)),
            ("user", Uuid::from_u128(3)),
            ("user", Uuid::from_u128(9)),
            ("role", ROLE),
            ("org", tree.a.as_uuid()),
            ("org", tree.b.as_uuid()),
        ];
        for _ in 0..14 {
            let note = &notes[usize::try_from(next(12)).unwrap()];
            let (kind, subject) = subjects[usize::try_from(next(6)).unwrap()];
            let relation = if next(2) == 0 { "viewer" } else { "editor" };
            // Chủ của ghi chú chia (người khác thì 404, cũng được: không trao quyền mình không có).
            for owner in ["north", "south"] {
                share(&app, owner, note, kind, subject, relation).await;
            }
        }
        let shares = app.api::<Shares>().unwrap();
        let tenant = app.default_tenant();
        let owner = member(1, tree.a, &[(READ, Scope::Subtree), (WRITE, Scope::Subtree)]);
        let chosen: Vec<(String, Uuid, String)> = notes
            .iter()
            .take(6)
            .map(|note| ("notes.note".to_owned(), note.parse().unwrap(), "viewer".to_owned()))
            .collect();
        if let Ok(records) = shares.prepare_for_key(&tenant, &owner, &chosen).await {
            let write = tenant.db().begin_write().await.unwrap();
            shares.grant_to_key(&write, &tenant, KEY, &owner, &records, None).await.unwrap();
            write.commit().await.unwrap();
        }
        for who in ["north", "south", "member", "fenced", "key", "writer"] {
            let (status, listed) = call(&app, "GET", "/notes?limit=100", who, None).await;
            let listed: std::collections::BTreeSet<String> = if status == StatusCode::OK {
                listed["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|note| note["id"].as_str().unwrap().to_owned())
                    .collect()
            } else {
                assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {listed}");
                Default::default()
            };
            let mut readable = std::collections::BTreeSet::new();
            for note in &notes {
                let (status, _) = call(&app, "GET", &format!("/notes/{note}"), who, None).await;
                if status == StatusCode::OK {
                    readable.insert(note.clone());
                }
            }
            assert_eq!(listed, readable, "list and per-record check disagree for `{who}`");
        }
    })
    .await
    .unwrap();
}

/// Cùng một chia sẻ gửi đồng thời: đúng một dòng; mỗi request 201, 200 hay 409 `kernel.share_busy` (gửi lại là xong).
#[tokio::test]
async fn chia_dong_thoi_mot_dong() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let app = std::sync::Arc::new(app);
        let attempts: Vec<_> = (0..6)
            .map(|_| {
                let (app, note) = (app.clone(), note.clone());
                tokio::spawn(async move {
                    share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await
                })
            })
            .collect();
        let mut created = 0;
        for attempt in attempts {
            let (status, body) = attempt.await.unwrap();
            match status {
                StatusCode::CREATED => created += 1,
                StatusCode::OK => {}
                StatusCode::CONFLICT => assert_eq!(body["code"], "kernel.share_busy"),
                other => panic!("unexpected {other}: {body}"),
            }
        }
        assert_eq!(created, 1);
        let uri = format!("/kernel/shares?object_kind=notes.note&object_id={note}");
        let (_, listed) = call(&app, "GET", &uri, "north", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Quyền tạm không tự kéo dài bằng chia sẻ cho chính mình: đang kích hoạt role thì chia cho mình / role
/// mình giữ hết hạn cùng lần kích hoạt; membership có điều kiện thì không chia cho mình / nút mình được. Chia cho
/// người khác cũng hết hạn cùng lần kích hoạt (rút được khi quyền tạm kết thúc sớm).
#[tokio::test]
async fn quyen_tam_khong_tu_chia_se_cho_minh_lau_hon() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let until = serde_json::to_value(elevated_until()).unwrap();
        for (kind, subject) in [("user", Uuid::from_u128(6)), ("role", ROLE)] {
            let (status, shared) = share(&app, "elevated", &note, kind, subject, "viewer").await;
            assert_eq!(status, StatusCode::CREATED, "{shared}");
            assert_eq!(shared["data"]["expires_at"], until, "{kind}: {shared}");
        }
        for (kind, subject) in [("org", tree.a.as_uuid()), ("role", ROLE)] {
            let (status, shared) =
                share(&app, "elevated_admin", &note, kind, subject, "viewer").await;
            // Role đã có chia sẻ (ở trên): chỉ đặt lại hạn.
            assert!(status.is_success(), "{shared}");
            assert_eq!(shared["data"]["expires_at"], until, "admin {kind}: {shared}");
        }
        let (status, other) =
            share(&app, "elevated", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{other}");
        assert_eq!(other["data"]["expires_at"], until, "{other}");

        for (kind, subject) in [("user", Uuid::from_u128(7)), ("org", tree.a.as_uuid())] {
            let (status, refused) =
                share(&app, "conditional", &note, kind, subject, "viewer").await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{kind}: {refused}");
            assert_eq!(refused["code"], "kernel.share_self_temporary");
        }
        let (status, other) =
            share(&app, "conditional", &note, "user", Uuid::from_u128(3), "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{other}");
    })
    .await
    .unwrap();
}

/// Chia sẻ trao permission nhạy cảm (`destructive` / `money` / khách đánh dấu) đòi người chia vừa xác nhận lại (step-up):
/// phiên cũ ở khách đánh dấu `notes.read` không chia `viewer` được, dù quản lý được chia sẻ của ghi chú.
#[tokio::test]
async fn chia_se_quyen_nhay_cam_doi_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "stale", "mine", tree.a).await;
        let (status, refused) =
            share(&app, "stale", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required")),
            "{refused}"
        );
        // Cùng ghi chú, người không bị đánh dấu chia được.
        let other = create(&app, "north", "theirs", tree.a).await;
        let (status, created) =
            share(&app, "north", &other, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
    })
    .await
    .unwrap();
}

/// Xoá tài khoản xoá ghi chú của người đó cùng các dòng chia sẻ của chúng (như xoá từng ghi chú), không để
/// dòng chia sẻ mồ côi trỏ tới ghi chú đã mất.
#[tokio::test]
async fn xoa_tai_khoan_xoa_ca_chia_se_cua_ghi_chu() {
    use autoxide_kernel::event::{Delivered, EventHandler as _, Outbox};
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let (status, _) = share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::CREATED);
        let service = crate::service::NoteService::new(
            Outbox::standalone("notes", crate::events::all()),
            Default::default(),
            autoxide_kernel::unstable::sync::SyncLog::standalone("notes"),
            autoxide_kernel::db::trash::Trash::standalone(),
        );
        let deleted = Delivered::new(
            app.default_tenant(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(1)}}),
        );
        service.handle(&deleted).await.unwrap();
        service.handle(&deleted).await.unwrap();
        let sql = "SELECT object_id FROM kernel_shares WHERE object_kind = 'notes.note'";
        let rows: Vec<(Uuid,)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        let note: Uuid = note.parse().unwrap();
        assert!(!rows.iter().any(|(id,)| *id == note), "{rows:?}");
    })
    .await
    .unwrap();
}

/// Id các ghi chú trong luồng thay đổi (sync ngoại tuyến) của `who`, sau `cursor`; kèm con trỏ cuối.
async fn feed(app: &TestApp, who: &str, cursor: Option<&str>) -> (Vec<String>, Option<String>) {
    let uri = match cursor {
        Some(cursor) => format!("/notes/changes?cursor={cursor}"),
        None => "/notes/changes".to_owned(),
    };
    let (status, page) = call(app, "GET", &uri, who, None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let items = page["data"].as_array().unwrap();
    let ids = items
        .iter()
        .filter(|item| item["deleted"] == json!(false))
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect();
    (ids, items.last().map(|item| item["cursor"].as_str().unwrap().to_owned()))
}

// Sync ngoại tuyến xét chia sẻ như danh sách: ghi chú chia cho mình hiện trong luồng thay đổi — kể cả thiết bị đã
// đồng bộ trước lúc chia (chia sẻ ghi một dòng thay đổi); key "chỉ bản ghi đã chọn" chỉ thấy ghi chú chia cho key.
#[tokio::test]
async fn sync_ngoai_tuyen_xet_chia_se() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let note = create(&app, "north", "north plan", tree.a).await;
        let other = create(&app, "north", "north other", tree.a).await;
        let (seen, _) = feed(&app, "south", None).await;
        assert!(seen.is_empty(), "{seen:?}");
        // Thiết bị của `south` đã đồng bộ (con trỏ trước lúc chia; ghi chú của chính nó để có con trỏ).
        let own = create(&app, "south", "south own", tree.b).await;
        let (seen, cursor) = feed(&app, "south", None).await;
        assert_eq!(seen, std::slice::from_ref(&own));

        let (status, shared) =
            share(&app, "north", &note, "user", Uuid::from_u128(2), "viewer").await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        let (seen, _) = feed(&app, "south", cursor.as_deref()).await;
        assert!(seen.contains(&note), "{seen:?}");
        assert!(!seen.contains(&other), "{seen:?}");
        let (seen, latest) = feed(&app, "south", None).await;
        assert!(seen.contains(&note) && seen.contains(&own) && !seen.contains(&other), "{seen:?}");

        // Key "chỉ bản ghi đã chọn": trước khi chia không thấy gì; chia cho key thì thấy đúng ghi chú đó.
        let (seen, _) = feed(&app, "key", None).await;
        assert!(seen.is_empty(), "{seen:?}");
        let shares = app.api::<Shares>().unwrap();
        let tenant = app.default_tenant();
        let owner = member(1, tree.a, &[(READ, Scope::Subtree), (WRITE, Scope::Subtree)]);
        let chosen = [("notes.note".to_owned(), note.parse().unwrap(), "viewer".to_owned())];
        let records = shares.prepare_for_key(&tenant, &owner, &chosen).await.unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        shares.grant_to_key(&write, &tenant, KEY, &owner, &records, None).await.unwrap();
        write.commit().await.unwrap();
        let (seen, _) = feed(&app, "key", None).await;
        assert_eq!(seen, std::slice::from_ref(&note));
        // Chia cho key cũng ghi dòng thay đổi: thiết bị đã đồng bộ tới sau lần chia trước vẫn nhận ghi chú.
        let (seen, _) = feed(&app, "key", latest.as_deref()).await;
        assert_eq!(seen, std::slice::from_ref(&note));
    })
    .await
    .unwrap();
}
