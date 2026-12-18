//! Gộp hai khách độc lập có role dựng sẵn trùng tên (`merge_remap`): module ánh xạ role `admin` của khách bị gộp sang
//! role `admin` của khách nhận; role đó và quyền đi theo nó không chép, thành viên trỏ role đó được trỏ sang role của
//! khách nhận. Bảng giả có foreign key. Chạy trên cả SQLite và Postgres.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, Index, Plan, Table};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::unstable::tenancy::{MergeRemap, Relocation, RelocationContext};

use super::*;

const TARGET: &str = "alpha";
const SOURCE: &str = "beta";

struct CreateCrew;

impl autoxide_kernel::migration::Migration for CreateCrew {
    fn name(&self) -> &'static str {
        "m0001_crew"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("crew_roles")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 50)),
        );
        plan.create_index(Index::unique("crew_roles_name").on("crew_roles", ["tenant_id", "name"]));
        plan.create_table(
            Table::new("crew_role_perms")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("role_id"))
                .column(schema::string_len("permission", 50))
                .foreign_key(
                    ForeignKey::new("crew_role_perms_role_fk")
                        .from("crew_role_perms", ["role_id"])
                        .to("crew_roles", ["id"]),
                ),
        );
        // Tầng thứ hai của chuỗi `follow`: ghi chú đi theo quyền, quyền đi theo role.
        plan.create_table(
            Table::new("crew_perm_notes")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("perm_id"))
                .foreign_key(
                    ForeignKey::new("crew_perm_notes_perm_fk")
                        .from("crew_perm_notes", ["perm_id"])
                        .to("crew_role_perms", ["id"]),
                ),
        );
        plan.create_table(
            Table::new("crew_members")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("role_id"))
                .foreign_key(
                    ForeignKey::new("crew_members_role_fk")
                        .from("crew_members", ["role_id"])
                        .to("crew_roles", ["id"]),
                ),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in ["crew_members", "crew_perm_notes", "crew_role_perms", "crew_roles"] {
            plan.drop_table(table);
        }
    }
}

/// Ánh xạ role `admin` của khách bị gộp sang role `admin` của khách nhận; `wrong` bật thì trỏ sang role không có;
/// `many` bật thì ánh xạ thêm role `viewer` vào cùng role `admin` (nhiều-một).
#[derive(Default)]
struct AdminByName {
    wrong: AtomicBool,
    many: AtomicBool,
}

async fn admin(database: &Database, tenant: TenantId) -> Option<Uuid> {
    named(database, tenant, "admin").await
}

async fn named(database: &Database, tenant: TenantId, name: &str) -> Option<Uuid> {
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("crew_roles"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .and_where(Expr::col(Alias::new("name")).eq(name))
        .to_owned();
    database.read().query_one(&select).await.unwrap().map(|row| row.try_get("", "id").unwrap())
}

#[async_trait::async_trait]
impl MergeRemap for AdminByName {
    async fn remap(
        &self,
        context: &RelocationContext,
    ) -> Result<Vec<(Uuid, Uuid)>, autoxide_kernel::error::Error> {
        let Some(from) = admin(context.source(), context.source_tenant()).await else {
            return Ok(Vec::new());
        };
        if self.wrong.load(Ordering::SeqCst) {
            return Ok(vec![(from, Uuid::now_v7())]);
        }
        let Some(to) = admin(context.target(), context.target_tenant()).await else {
            return Ok(Vec::new());
        };
        let mut pairs = vec![(from, to)];
        if self.many.load(Ordering::SeqCst)
            && let Some(viewer) = named(context.source(), context.source_tenant(), "viewer").await
        {
            pairs.push((viewer, to));
        }
        Ok(pairs)
    }
}

/// Module `crew`; `remap` vắng thì không khai ánh xạ.
struct Crew(Option<Arc<AdminByName>>);

impl Module for Crew {
    fn manifest(&self) -> Manifest {
        let mut relocation = Relocation::new()
            .copy_on_split(&["crew_roles"])
            .follow("crew_role_perms", "role_id", "crew_roles")
            .follow("crew_perm_notes", "perm_id", "crew_role_perms")
            .by_org(&["crew_members"]);
        if let Some(remap) = &self.0 {
            relocation =
                relocation.merge_remap("crew_roles", &[("crew_members", "role_id")], remap.clone());
        }
        Manifest::new("crew", "").migrations(|| vec![Box::new(CreateCrew)]).relocation(relocation)
    }
}

async fn crew_app(test: &TestDatabase, remap: Option<Arc<AdminByName>>) -> TestApp {
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "5")
        .module(Crew(remap))
        .tenant(TARGET)
        .tenant_dedicated(SOURCE)
        .build()
        .await
        .unwrap();
    app.skip_relocation_wait().unwrap();
    for slug in [TARGET, SOURCE] {
        let tenant = app.tenant(slug).await.unwrap();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, tenant.id()).await;
        write.commit().await.unwrap();
    }
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
    app
}

/// Role (tên → id) với quyền, của một khách.
async fn role(database: &Database, tenant: TenantId, name: &str, permissions: &[&str]) -> Uuid {
    let id = Uuid::now_v7();
    insert(
        database,
        "crew_roles",
        &["id", "tenant_id", "name"],
        vec![id.into(), tenant.as_uuid().into(), name.into()],
    )
    .await;
    for permission in permissions {
        let perm = Uuid::now_v7();
        insert(
            database,
            "crew_role_perms",
            &["id", "tenant_id", "role_id", "permission"],
            vec![perm.into(), tenant.as_uuid().into(), id.into(), (*permission).into()],
        )
        .await;
        insert(
            database,
            "crew_perm_notes",
            &["id", "tenant_id", "perm_id"],
            vec![Uuid::now_v7().into(), tenant.as_uuid().into(), perm.into()],
        )
        .await;
    }
    id
}

async fn member(database: &Database, tenant: TenantId, role: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    insert(
        database,
        "crew_members",
        &["id", "tenant_id", "org_id", "role_id"],
        vec![id.into(), tenant.as_uuid().into(), tenant.as_uuid().into(), role.into()],
    )
    .await;
    id
}

fn merge_beta(target: TenantId) -> RelocationInput {
    RelocationInput::new(RelocationKind::Merge, SOURCE.to_owned(), "Beta joins Alpha.".to_owned())
        .into(Some(TARGET.to_owned()))
        .under_org(Some(target.as_uuid()))
}

/// Hai khách độc lập, mỗi khách một role `admin`: cột của role trỏ về `crew_roles` theo id.
struct Crews {
    alpha: TenantContext,
    beta: TenantContext,
    alpha_admin: Uuid,
    beta_admin: Uuid,
    viewer: Uuid,
    boss: Uuid,
    watcher: Uuid,
}

async fn crews(app: &TestApp) -> Crews {
    let (alpha, beta) = (tenant(app, TARGET).await, tenant(app, SOURCE).await);
    let alpha_admin = role(alpha.database(), alpha.id(), "admin", &["all"]).await;
    role(alpha.database(), alpha.id(), "editor", &["write"]).await;
    let beta_admin = role(beta.database(), beta.id(), "admin", &["all", "extra"]).await;
    let viewer = role(beta.database(), beta.id(), "viewer", &["read"]).await;
    let boss = member(beta.database(), beta.id(), beta_admin).await;
    let watcher = member(beta.database(), beta.id(), viewer).await;
    Crews { alpha, beta, alpha_admin, beta_admin, viewer, boss, watcher }
}

async fn role_of(database: &Database, member: Uuid) -> Uuid {
    let select = Query::select()
        .column(Alias::new("role_id"))
        .from(Alias::new("crew_members"))
        .and_where(Expr::col(Alias::new("id")).eq(member))
        .to_owned();
    database.write().query_one(&select).await.unwrap().unwrap().try_get("", "role_id").unwrap()
}

/// Không khai ánh xạ: role `admin` trùng tên chặn gộp. Có ánh xạ: kế hoạch qua (cảnh báo số dòng ánh xạ), lượt gộp
/// xong; role `admin` của khách bị gộp và quyền của nó không sang, thành viên trỏ role `admin` của khách nhận.
#[tokio::test]
async fn gop_hai_khach_doc_lap_anh_xa_role_dung_san() {
    TestDatabase::run(async |test| {
        let app = crew_app(test, None).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let plan = service.plan(&merge_beta(crews.alpha.id()), Language::En).await.unwrap();
        assert!(!plan.ready, "{plan:?}");
        assert!(
            plan.conflicts
                .iter()
                .any(|conflict| conflict.table == "crew_roles" && conflict.code == "unique"),
            "{plan:?}"
        );
    })
    .await
    .unwrap();

    TestDatabase::run(async |test| {
        let remap = Arc::new(AdminByName::default());
        let app = crew_app(test, Some(remap.clone())).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let plan = service.plan(&merge, Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        assert!(plan.conflicts.is_empty(), "{plan:?}");
        let warning = plan.warnings.iter().find(|warning| warning.code == "relocation_merge_remap");
        assert_eq!(warning.map(|warning| warning.table.as_str()), Some("crew_roles"), "{plan:?}");
        let roles = plan.tables.iter().find(|table| table.table == "crew_roles").unwrap();
        assert_eq!(roles.rows, 1, "only `viewer` goes: {plan:?}");
        let perms = plan.tables.iter().find(|table| table.table == "crew_role_perms").unwrap();
        assert_eq!(perms.rows, 1, "only the permission of `viewer` goes: {plan:?}");

        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let mut step = service.step(started.id, "test").await.unwrap();
        while step.state != "switched" {
            assert_ne!(step.state, "failed", "{step:?}");
            step = service.step(started.id, "test").await.unwrap();
        }
        // Sau bước chuyển khách nhận phục vụ lại: câu trả lời của module đổi (role đích bị xoá…) không giữ lượt lại.
        remap.wrong.store(true, Ordering::SeqCst);
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        let (alpha, beta) = (crews.alpha.database(), crews.beta.database());
        assert_eq!(count(alpha, "crew_roles", crews.alpha.id()).await, 3, "admin, editor, viewer");
        assert_eq!(count(alpha, "crew_role_perms", crews.alpha.id()).await, 3, "all, write, read");
        assert_eq!(
            count(alpha, "crew_perm_notes", crews.alpha.id()).await,
            3,
            "one per permission"
        );
        assert_eq!(role_of(alpha, crews.boss).await, crews.alpha_admin);
        assert_eq!(role_of(alpha, crews.watcher).await, crews.viewer);
        for table in ["crew_roles", "crew_role_perms", "crew_perm_notes", "crew_members"] {
            assert_eq!(
                count(beta, table, crews.beta.id()).await,
                0,
                "{table} left at the merged tenant"
            );
        }
        assert_ne!(crews.beta_admin, crews.alpha_admin);
    })
    .await
    .unwrap();
}

/// Ánh xạ sang dòng khách nhận không có: kế hoạch chặn, lượt không bắt đầu. Dòng đích bị xoá sau khi bắt đầu: lần
/// kiểm cuối bước đóng băng dừng lượt trước khi chép gì, hai khách phục vụ lại.
#[tokio::test]
async fn anh_xa_sang_dong_khong_co_thi_chan() {
    TestDatabase::run(async |test| {
        let remap = Arc::new(AdminByName::default());
        let app = crew_app(test, Some(remap.clone())).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        remap.wrong.store(true, Ordering::SeqCst);
        let plan = service.plan(&merge, Language::En).await.unwrap();
        assert!(!plan.ready, "{plan:?}");
        assert!(
            plan.blocking.iter().any(|reason| reason.code == "tenancy.relocation_remap_missing"),
            "{plan:?}"
        );
        let refused = service.start(Actor::system(), &merge, None, false).await.unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_remap_missing");

        remap.wrong.store(false, Ordering::SeqCst);
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        // Dòng đích biến mất sau khi lượt bắt đầu (module trỏ sang dòng không còn): lần kiểm cuối dừng lượt.
        remap.wrong.store(true, Ordering::SeqCst);
        let stopped = service.run(started.id, "test").await.unwrap();
        assert_eq!(stopped.state, "failed", "{stopped:?}");
        assert!(stopped.tables.is_empty(), "nothing copied: {stopped:?}");
        assert_eq!(count(crews.alpha.database(), "crew_members", crews.alpha.id()).await, 0);
        assert_eq!(tenant(&app, SOURCE).await.status().as_str(), "active");
        assert_eq!(tenant(&app, TARGET).await.status().as_str(), "active");
    })
    .await
    .unwrap();
}

/// Hai dòng ánh xạ vào cùng một dòng (nhiều-một): bị từ chối — tham chiếu viết lại có thể trùng unique ở khách nhận.
#[tokio::test]
async fn anh_xa_nhieu_mot_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let remap = Arc::new(AdminByName::default());
        remap.many.store(true, Ordering::SeqCst);
        let app = crew_app(test, Some(remap)).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let plan = service.plan(&merge, Language::En).await.unwrap();
        assert!(!plan.ready, "{plan:?}");
        assert!(service.start(Actor::system(), &merge, None, false).await.is_err());
    })
    .await
    .unwrap();
}
