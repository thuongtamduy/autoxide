//! Hộp việc của người chỉ có quyền ở một đơn vị: không nêu `org_id` vẫn thấy việc của đơn vị mình, không bao giờ thấy (hay
//! đếm) việc của nhánh khác; quyền không theo đơn vị giữ nguyên luật cũ. REST và MCP như nhau. Chạy trên cả SQLite và
//! Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::{
    AccessPath, Grant, OrgTarget, Permission, Principal, Scope, ScopedPermission,
};
use autoxide_kernel::db::{Cond, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::approvals::{NewApproval, raise};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::work::{Severity, WorkItem, WorkSource};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, register_tenant_tables, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::approvals_work::approved_scope::insert_scoped_request;

const REVIEW: ScopedPermission = ScopedPermission::new("desk.review", "Review tickets.");

// Bảng tên `kernel_…` vì crate đang biên dịch là `autoxide-kernel` (derive kiểm tiền tố).
#[derive(Record, Clone, Debug)]
#[record(table = "kernel_t_ticket", scope = tenant)]
struct Ticket {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    title: String,
}

struct Waiting;

impl Waiting {
    // Đúng mẫu của `docs/MODULE_GUIDE.md`: phạm vi người gọi VÀ đơn vị đang hỏi.
    fn visible(
        tenant: &TenantContext,
        principal: &Principal,
        target: OrgTarget,
    ) -> Result<Cond<Ticket>, Error> {
        let mut rows = Cond::all().with(principal.scope(
            &REVIEW,
            Ticket::ORG_ID,
            None::<autoxide_kernel::db::Col<Ticket, Uuid>>,
        )?);
        if target.org != root_of(tenant.id()) {
            rows = rows.with(OrgTree::subtree(tenant, &[target.org], Ticket::ORG_ID));
        }
        Ok(rows)
    }
}

#[async_trait::async_trait]
impl WorkSource for Waiting {
    fn id(&self) -> &'static str {
        "desk.waiting"
    }

    fn permission(&self) -> Permission {
        REVIEW.permission()
    }

    async fn count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: OrgTarget,
    ) -> Result<u64, Error> {
        let rows = Self::visible(tenant, principal, target)?;
        Ok(tenant.db().read().find::<Ticket>().filter(rows).count().await?.unsigned_abs())
    }

    async fn items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: OrgTarget,
        limit: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        let rows = Self::visible(tenant, principal, target)?;
        let read = tenant.db().read();
        let found = read.find::<Ticket>().filter(rows).order_asc(Ticket::ID);
        Ok(found
            .all()
            .await?
            .into_iter()
            .take(usize::from(limit))
            .map(|row| {
                WorkItem::new(row.id.to_string(), Severity::Attention, "Review {title}", "desk")
                    .param("title", row.title)
            })
            .collect())
    }
}

struct Desk;

impl Module for Desk {
    fn manifest(&self) -> Manifest {
        Manifest::new("desk", "").permissions([REVIEW.permission()])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn WorkSource>(Arc::new(Waiting))
    }
}

// Yêu cầu duyệt của agent (nguồn `kernel.approvals`): quản lý một nhánh thấy và đếm lệnh của agent nhánh mình, không thấy
// lệnh của agent nhánh khác hay agent cả khách (họ không quyết được).
#[tokio::test]
async fn yeu_cau_duyet_cua_nhanh_khac_khong_vao_hop_viec() {
    TestDatabase::run(async |test| {
        let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let at = |user: u128, org: OrgId| {
            let grant = Grant::new(org, Scope::Subtree);
            Principal::with_grants(Uuid::from_u128(user), [("desk.review".to_owned(), grant)])
        };
        let robot = |user: u128, org: OrgId| {
            at(user, org)
                .via_api_key(Uuid::from_u128(user))
                .with_actor_kind(autoxide_kernel::access::ActorKind::Agent)
        };
        let app = TestApp::builder(test)
            .principal("north", at(1, north))
            .principal("south", at(2, south))
            .user("head", 3, &["desk.review"])
            .module(Desk)
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("default").await.unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        for unit in [north, south] {
            OrgTree::insert(&write, tenant.id(), unit, root, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let mut ids = Vec::new();
        for (user, org) in [(11, north), (12, south), (13, root), (11, north)] {
            let agent = robot(user, org);
            ids.push(insert_scoped_request(&app, &agent, "desk.review").await);
        }
        let inbox = async |token: &str| -> (Vec<String>, Value) {
            let work = app.get("/api/v1/kernel/work").token(token).send().await.unwrap().json();
            let items = work["data"]["items"].as_array().unwrap();
            let mut found: Vec<String> = items
                .iter()
                .filter(|item| item["source"] == "kernel.approvals")
                .map(|item| item["target"]["record_id"].as_str().unwrap().to_owned())
                .collect();
            found.sort();
            let counts = app.get("/api/v1/kernel/work/counts").token(token).send().await.unwrap();
            (found, counts.json()["data"]["counts"]["kernel.approvals"].clone())
        };
        assert_eq!(inbox("north").await, (vec![ids[0].clone(), ids[3].clone()], json!(2)));
        assert_eq!(inbox("south").await, (vec![ids[1].clone()], json!(1)));
        assert_eq!(inbox("head").await, (ids.clone(), json!(4)));

        // Hơn một trang (500) lệnh mới hơn của nhánh khác không che việc của nhánh mình.
        let busy = robot(12, south);
        for _ in 0..501 {
            insert_scoped_request(&app, &busy, "desk.review").await;
        }
        // Hỏi danh sách, không hỏi số đếm (nhớ 10 giây).
        let work = app.get("/api/v1/kernel/work").token("north").send().await.unwrap().json();
        assert_eq!(work["data"]["items"].as_array().unwrap().len(), 2, "{work}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_mot_nhanh_thay_dung_viec_cua_nhanh_minh() {
    TestDatabase::run(async |test| {
        let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let shop = OrgId::from_uuid(Uuid::now_v7());
        let at = |user: u128, org: OrgId, scope: Scope| {
            Principal::with_grants(
                Uuid::from_u128(user),
                [("desk.review".to_owned(), Grant::new(org, scope))],
            )
        };
        let app = TestApp::builder(test)
            .principal("north", at(1, north, Scope::Subtree))
            .principal("shop", at(2, shop, Scope::Unit))
            .user("head", 3, &["desk.review"])
            .user("nobody", 4, &[])
            .module(Desk)
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("default").await.unwrap();
        register_tenant_tables(&["kernel_t_ticket"]);
        let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let table = "CREATE TABLE kernel_t_ticket (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, \
                     org_id uuid NOT NULL, title text NOT NULL)";
        all.sql(table).execute().await.unwrap();
        all.commit().await.unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        for (unit, parent) in [(north, root), (south, root), (shop, north)] {
            OrgTree::insert(&write, tenant.id(), unit, parent, 8).await.unwrap();
        }
        for (org, title) in [(north, "north-1"), (shop, "shop-1"), (south, "south-1")] {
            let row = Ticket {
                tenant_id: TenantKey::new(tenant.id()),
                id: Uuid::now_v7(),
                org_id: org.as_uuid(),
                title: title.to_owned(),
            };
            write.insert(row).exec().await.unwrap();
        }
        write.commit().await.unwrap();

        let titles = async |token: &str, query: &str| -> Vec<String> {
            let answer = app.get(&format!("/api/v1/kernel/work{query}")).token(token).send();
            let answer = answer.await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            let body = answer.json();
            assert_eq!(body["data"]["incomplete"], json!([]), "{body}");
            let items = body["data"]["items"].as_array().unwrap().clone();
            let mut titles: Vec<String> =
                items.iter().map(|item| item["title"].as_str().unwrap().to_owned()).collect();
            titles.sort();
            titles
        };
        let count = async |token: &str, query: &str| -> Value {
            let answer = app.get(&format!("/api/v1/kernel/work/counts{query}")).token(token);
            answer.send().await.unwrap().json()["data"]["counts"]["desk.waiting"].clone()
        };
        let ours = ["Review north-1", "Review shop-1"];
        assert_eq!(titles("north", "").await, ours);
        assert_eq!(count("north", "").await, 2);
        assert_eq!(titles("shop", "").await, ["Review shop-1"]);
        assert_eq!(count("shop", "").await, 1);
        assert_eq!(titles("head", "").await.len(), 3);
        assert_eq!(count("head", "").await, 3);
        assert_eq!(titles("nobody", "").await, Vec::<String>::new());
        assert_eq!(count("nobody", "").await, Value::Null);
        // Nêu đơn vị: trong phạm vi thì thấy phần của đơn vị đó, ngoài phạm vi (nhánh khác, nút gốc) thì không có gì.
        assert_eq!(titles("north", &format!("?org_id={shop}")).await, ["Review shop-1"]);
        for outside in [south, root] {
            assert_eq!(titles("north", &format!("?org_id={outside}")).await, Vec::<String>::new());
            assert_eq!(count("north", &format!("?org_id={outside}")).await, Value::Null);
        }
        // MCP: cùng hàm.
        let mcp = app.mcp("north").await.unwrap();
        let listed = mcp.call_tool(tool("kernel.list_work", json!({}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"]["items"].as_array().unwrap().len(), 2, "{listed}");
        assert!(!listed.to_string().contains("south"), "{listed}");
    })
    .await
    .unwrap();
}

// Yêu cầu do module tạo chỉ người của chính khách, vào trực tiếp, quyết được: người vào bằng uỷ quyền, lần cấp hỗ trợ hay
// từ khách khác không thấy và không đếm nó trong hộp việc — nhưng vẫn mở được yêu cầu, và bấm duyệt thì nhận 403 nói rõ lý
// do (không phải 404). Lệnh của agent thì họ quyết được nên vẫn thấy.
#[tokio::test]
async fn yeu_cau_cua_module_khong_vao_hop_viec_cua_nguoi_ngoai_khach() {
    TestDatabase::run(async |test| {
        let person = |id: u128| Principal::new(Uuid::from_u128(id), ["desk.review".to_owned()]);
        let app = TestApp::builder(test)
            .module(Desk)
            .principal("member", person(1))
            .principal("delegate", person(2).with_access(AccessPath::Delegation(Uuid::now_v7())))
            .principal("support", person(3).with_access(AccessPath::Support(Uuid::now_v7())))
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("default").await.unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        let asked = NewApproval::new(
            "desk.two_people",
            "ticket-1",
            "Close ticket 1",
            Uuid::from_u128(9),
            vec!["desk.review".to_owned()],
        );
        let id = raise(&write, &tenant, asked).await.unwrap().to_string();
        write.commit().await.unwrap();
        let robot = person(8)
            .via_api_key(Uuid::from_u128(8))
            .with_actor_kind(autoxide_kernel::access::ActorKind::Agent);
        let command = insert_scoped_request(&app, &robot, "desk.review").await;

        let mine = async |token: &str| -> (Vec<String>, u64) {
            let work = app.get("/api/v1/kernel/work").token(token).send().await.unwrap().json();
            let items = work["data"]["items"].as_array().unwrap().clone();
            let ids = items
                .iter()
                .filter(|item| item["source"] == "kernel.approvals")
                .map(|item| item["target"]["record_id"].as_str().unwrap().to_owned());
            let counts = app.get("/api/v1/kernel/work/counts").token(token).send().await.unwrap();
            let count = counts.json()["data"]["counts"]["kernel.approvals"].as_u64().unwrap();
            (ids.collect(), count)
        };
        let (ids, count) = mine("member").await;
        assert_eq!(count, 2);
        assert!(ids.contains(&id) && ids.contains(&command), "{ids:?}");
        for outsider in ["delegate", "support"] {
            assert_eq!(mine(outsider).await, (vec![command.clone()], 1), "{outsider}");
            let path = format!("/api/v1/kernel/approvals/{id}");
            let seen = app.get(&path).token(outsider).send().await.unwrap();
            assert_eq!(seen.status_code(), StatusCode::OK, "{outsider}: {}", seen.text());
            let refused =
                app.post(&format!("{path}/approve")).token(outsider).send().await.unwrap();
            assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
            assert_eq!(refused.json()["code"], "kernel.approval_members_only");
        }
    })
    .await
    .unwrap();
}
