//! Bản ghi chia cho một đơn vị ngừng tới việc đang chờ và file đã xuất của người đã rời đơn vị đó; job của lệnh đã duyệt không mượn
//! đơn vị của người duyệt. Đi trọn đường REST: chia sẻ, xếp job, xuất file, duyệt. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{
    ActorKind, Grant, OrgTarget, Principal, PrincipalSnapshot, Recheck, Rights, Scope,
    ScopedPermission,
};
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{ExportColumn, ExportContext, ExportHandler, ExportRow, Exporter};
use autoxide_kernel::http::{NoContent, Path, endpoint};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation, ShareTarget};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const READ: ScopedPermission = ScopedPermission::new("lab.read", "Read items.");
const ITEMS: ShareKind = ShareKind::new(
    "lab.item",
    READ.permission(),
    &[ShareRelation::new("viewer", &[READ.permission()])],
);
const COLUMNS: [ExportColumn; 1] = [ExportColumn::text("name", "Name of the item.")];
const EXPORT: Exporter = Exporter::new("lab.items", "Items.", READ.permission(), &COLUMNS);

/// Cây: gốc; `NORTH` dưới gốc; `SHOP` dưới `NORTH`; `SOUTH` dưới gốc. Món duy nhất nằm ở `SOUTH`, chia cho `SHOP`.
const NORTH: OrgId = unit(71);
const SHOP: OrgId = unit(72);
const SOUTH: OrgId = unit(73);
const ITEM: Uuid = Uuid::from_u128(0x1);
const ADA: u128 = 2;

const fn unit(id: u128) -> OrgId {
    OrgId::from_uuid(Uuid::from_u128(id))
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_t_moved_items", scope = tenant)]
struct Item {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    name: String,
}

/// Những món `who` thấy, như một module thật lọc danh sách.
fn visible(
    who: &Principal,
    tenant: &TenantContext,
) -> Result<autoxide_kernel::db::Cond<Item>, Error> {
    let owner = None::<autoxide_kernel::db::Col<Item, Uuid>>;
    who.scope_on(tenant, &READ, &ITEMS, Item::ID, Item::ORG_ID, owner)
}

struct Items;

#[async_trait::async_trait]
impl ShareTarget for Items {
    async fn target(&self, _: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error> {
        Ok((id == ITEM).then_some(OrgTarget::unowned(SOUTH)))
    }
}

#[async_trait::async_trait]
impl ExportHandler for Items {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let seen = visible(context.principal(), context.tenant())?;
        let read = context.tenant().db().read_latest();
        let page = read.find::<Item>().filter(seen).page(Item::ID, page).await?;
        Ok(page.map(|item| ExportRow::new().with("name", item.name)))
    }
}

/// Đếm món thay người đã xếp việc.
#[derive(Serialize, Deserialize)]
struct Count {
    by: PrincipalSnapshot,
}

impl Job for Count {
    const KIND: &'static str = "lab.count";
}

/// Mỗi lần job chạy thấy mấy món, kiểm lại một lần rồi kiểm lại lần nữa (như giữa hai lô).
type Counts = Arc<Mutex<Vec<[usize; 2]>>>;

struct Counter(Recheck, Counts);

#[async_trait::async_trait]
impl JobHandler for Counter {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref().unwrap();
        let count: Count = serde_json::from_value(job.payload.clone()).unwrap();
        let first = count.by.recheck(tenant, &self.0, Rights::Acting, &[]).await?;
        let second = first.snapshot().recheck(tenant, &self.0, Rights::Acting, &[]).await?;
        let mut seen = [0; 2];
        for (who, seen) in [first, second].iter().zip(&mut seen) {
            let read = tenant.db().read_latest();
            *seen = read.find::<Item>().filter(visible(who, tenant)?).all().await?.len();
        }
        self.1.lock().unwrap().push(seen);
        Ok(())
    }
}

/// Read one item.
#[endpoint(get, path = "/items/{id}", permission = "lab.read",
    params(("id" = Uuid, Path, description = "The item.")),
    responses((status = 204, description = "You may read it.")))]
async fn read_item(
    principal: Principal,
    tenant: TenantContext,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    let read = tenant.db().read_latest();
    principal.require_on(&read, &READ, &ITEMS, id, OrgTarget::unowned(SOUTH)).await?;
    Ok(NoContent)
}

/// Count the items later; an AI agent's call waits for approval.
#[endpoint(post, path = "/counts", permission = "lab.read", approval = "agent",
    responses((status = 204, description = "Queued.")))]
async fn count(principal: Principal, tenant: TenantContext) -> Result<NoContent, Error> {
    principal.may_attempt(&READ)?;
    let transaction = tenant.db().begin_write().await?;
    let job = Count { by: principal.snapshot() };
    JobQueue::new("lab").enqueue(&transaction, &tenant, &job, EnqueueOptions::default()).await?;
    transaction.commit().await?;
    Ok(NoContent)
}

struct Lab(Counts);

impl Module for Lab {
    fn manifest(&self) -> Manifest {
        Manifest::new("lab", "").permissions([READ.permission()]).exporters([EXPORT]).migrations(
            || {
                vec![autoxide_testkit::migration(
                    "m0001_jobs",
                    |plan| helper_tables(plan, "lab", &[HelperTable::Jobs]),
                    |plan| drop_helper_tables(plan, "lab", &[HelperTable::Jobs]),
                )]
            },
        )
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let counter = Counter(context.recheck(), self.0.clone());
        context.job(JobRegistration::new(Count::KIND, Arc::new(counter)))?;
        context.shareable(ITEMS, Arc::new(Items))?;
        context.export_handler(&EXPORT, Arc::new(Items))?;
        context.routes(routes![read_item, count])
    }
}

fn person(id: u128, places: &[(OrgId, Scope)]) -> Principal {
    let grants =
        places.iter().map(|(org, scope)| (READ.name().to_owned(), Grant::new(*org, *scope)));
    Principal::with_grants(Uuid::from_u128(id), grants)
}

fn branch(id: u128, org: OrgId) -> Principal {
    person(id, &[(org, Scope::Subtree)])
}

struct Bench {
    app: TestApp,
    counts: Counts,
}

async fn bench(test: &TestDatabase) -> Bench {
    let counts = Counts::default();
    let app = TestApp::builder(test)
        .module(Lab(counts.clone()))
        .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
        .principal("ada", branch(ADA, SHOP))
        .principal("chief", Principal::with_all_permissions(Uuid::from_u128(1)))
        .publish_users()
        .build()
        .await
        .unwrap();
    autoxide_testkit::register_tenant_tables(&["kernel_t_moved_items"]);
    let all = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    all.sql("CREATE TABLE kernel_t_moved_items (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, org_id uuid NOT NULL, name text NOT NULL)")
        .execute()
        .await
        .unwrap();
    let root = OrgTree::insert_root(&all, DEFAULT_TENANT).await.unwrap();
    for (child, parent) in [(NORTH, root), (SHOP, NORTH), (SOUTH, root)] {
        OrgTree::insert(&all, DEFAULT_TENANT, child, parent, 8).await.unwrap();
    }
    all.commit().await.unwrap();
    let bench = Bench { app, counts };
    let tenant = bench.app.default_tenant();
    let write = tenant.db().begin_write().await.unwrap();
    let tenant_id = TenantKey::new(DEFAULT_TENANT);
    let item = Item { id: ITEM, tenant_id, org_id: SOUTH.as_uuid(), name: "pump".to_owned() };
    write.insert(item).exec().await.unwrap();
    write.commit().await.unwrap();
    let share = json!({"object_kind": "lab.item", "object_id": ITEM, "subject_kind": "org", "subject_id": SHOP.as_uuid(), "relation": "viewer"});
    let (status, made) = bench.send(Method::POST, "chief", "kernel/shares", Some(share)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    bench
}

impl Bench {
    async fn send(
        &self,
        method: Method,
        token: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = self.app.request(method, &format!("/api/v1/{path}")).token(token);
        if let Some(body) = body {
            request = request.json(body);
        }
        let answer = request.send().await.unwrap();
        let text = answer.text();
        (answer.status_code(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    /// Người đó đọc thẳng món ấy được không.
    async fn opens(&self, token: &str) -> bool {
        let path = format!("lab/items/{ITEM}");
        self.send(Method::GET, token, &path, None).await.0 == StatusCode::NO_CONTENT
    }

    async fn drain(&self) {
        for _ in 0..30 {
            if self.app.run_jobs().await.unwrap() == 0 {
                return;
            }
        }
        panic!("jobs keep running");
    }

    /// Chạy job đang chờ; nó thấy mấy món.
    async fn counted(&self) -> [usize; 2] {
        self.drain().await;
        self.counts.lock().unwrap().pop().expect("the job ran")
    }

    async fn download(&self, token: &str, id: &str) -> (StatusCode, String) {
        let path = format!("/api/v1/kernel/exports/{id}/download");
        let answer = self.app.get(&path).token(token).send().await.unwrap();
        (answer.status_code(), answer.text())
    }
}

/// Xếp việc lúc còn ở `SHOP`, rồi đổi chỗ trước khi việc chạy: việc thấy món đó chỉ khi họ vẫn ở `SHOP`, đúng như họ tự mở.
#[tokio::test]
async fn viec_dang_cho_khong_con_thay_ban_ghi_cua_don_vi_da_roi() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let whole = root_of(DEFAULT_TENANT);
        for (now, sees) in [
            (branch(ADA, SHOP), 1),
            (person(ADA, &[(SHOP, Scope::Unit), (NORTH, Scope::Unit)]), 1),
            (branch(ADA, NORTH), 0),
            (person(ADA, &[(whole, Scope::Unit)]), 0),
            (Principal::with_all_permissions(Uuid::from_u128(ADA)), 1),
        ] {
            bench.app.users().set("ada", branch(ADA, SHOP));
            assert!(bench.opens("ada").await);
            let (status, queued) = bench.send(Method::POST, "ada", "lab/counts", None).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{queued}");
            bench.app.users().set("ada", now.clone());
            assert_eq!(bench.opens("ada").await, sees == 1, "{now:?}");
            assert_eq!(bench.counted().await, [sees; 2], "{now:?}");
        }
    })
    .await
    .unwrap();
}

/// File xuất lúc còn ở `SHOP` có món đó: rời đơn vị thì không tải được nữa, xuất lại thì file không có nó; quay về thì tải được.
#[tokio::test]
async fn file_da_xuat_khong_giao_cho_nguoi_da_roi_don_vi() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let export = async || {
            let asked = Some(json!({"exporter": "lab.items"}));
            let (status, made) = bench.send(Method::POST, "ada", "kernel/exports", asked).await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
            bench.drain().await;
            made["data"]["id"].as_str().unwrap().to_owned()
        };
        let id = export().await;
        let (status, file) = bench.download("ada", &id).await;
        assert!(status == StatusCode::OK && file.contains("pump"), "{status} {file}");

        bench.app.users().set("ada", branch(ADA, NORTH));
        assert!(!bench.opens("ada").await);
        let (status, refused) = bench.download("ada", &id).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert!(refused.contains("export_access_narrowed"), "{refused}");
        let (status, file) = bench.download("ada", &export().await).await;
        assert!(status == StatusCode::OK && !file.contains("pump"), "{status} {file}");

        bench.app.users().set("ada", branch(ADA, SHOP));
        assert_eq!(bench.download("ada", &id).await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Agent của người ở `NORTH`, người duyệt ở `SHOP`: lệnh được duyệt, nhưng job nó xếp không thấy món chia cho `SHOP`, vì chủ agent
/// không ở đó. Chủ agent cũng ở `SHOP` thì thấy.
#[tokio::test]
async fn job_cua_lenh_da_duyet_khong_muon_don_vi_cua_nguoi_duyet() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let users = bench.app.users();
        users.set("approver", branch(3, SHOP));
        let both = person(ADA, &[(SHOP, Scope::Subtree), (NORTH, Scope::Subtree)]);
        for (owner, sees) in [
            (branch(ADA, SHOP), 1),
            (both, 1),
            (person(ADA, &[(SHOP, Scope::Unit)]), 1),
            (branch(ADA, NORTH), 0),
        ] {
            users.set("ada", owner.clone());
            let key = owner.clone().via_api_key(Uuid::from_u128(10));
            users.set("robot", key.with_actor_kind(ActorKind::Agent));
            let (status, asked) = bench.send(Method::POST, "robot", "lab/counts", None).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{asked}");
            let id = asked["data"]["id"].as_str().unwrap();
            let approve = format!("kernel/approvals/{id}/approve");
            // Người duyệt chỉ ở `SHOP` không phủ nhánh `NORTH`: người có cả hai duyệt thay.
            let decided = bench.send(Method::POST, "approver", &approve, None).await;
            if decided.0 != StatusCode::OK {
                let wide = person(3, &[(SHOP, Scope::Unit), (NORTH, Scope::Subtree)]);
                users.set("approver", wide);
                let decided = bench.send(Method::POST, "approver", &approve, None).await;
                assert_eq!(decided.0, StatusCode::OK, "{}", decided.1);
            }
            let ran = bench
                .app
                .post("/api/v1/lab/counts")
                .token("robot")
                .header("autoxide-approval", id)
                .send()
                .await
                .unwrap();
            assert_eq!(ran.status_code(), StatusCode::NO_CONTENT, "{}", ran.text());
            assert_eq!(bench.counted().await, [sees; 2], "{owner:?}");
            users.set("approver", branch(3, SHOP));
        }
    })
    .await
    .unwrap();
}
