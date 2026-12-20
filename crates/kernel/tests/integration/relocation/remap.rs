//! Gộp hai khách độc lập có role dựng sẵn trùng tên (`merge_remap`): module ánh xạ role `admin` của khách bị gộp sang
//! role `admin` của khách nhận; role đó và quyền đi theo nó không chép, thành viên trỏ role đó được trỏ sang role của
//! khách nhận. Bảng giả có foreign key. Chạy trên cả SQLite và Postgres.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{ForeignKey, ForeignKeyAction, Index, Plan, Table};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::unstable::tenancy::{MergeRemap, Relocation, RelocationContext};

use super::*;

mod freeze;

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
        // Tầng thứ hai của chuỗi `follow`: ghi chú đi theo quyền, quyền đi theo role. `perm_id` NULL được: ghi chú
        // không gắn quyền nào không phải "dòng đi theo dòng được ánh xạ".
        plan.create_table(
            Table::new("crew_perm_notes")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid_null("perm_id"))
                .foreign_key(
                    ForeignKey::new("crew_perm_notes_perm_fk")
                        .from("crew_perm_notes", ["perm_id"])
                        .to("crew_role_perms", ["id"]),
                ),
        );
        // Huy hiệu dựng sẵn (`gold`): bảng `referenced` — đi theo thành viên trỏ tới nó.
        plan.create_table(
            Table::new("crew_badges")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 50))
                .column(schema::string_len_null("code", 50)),
        );
        plan.create_index(
            Index::unique("crew_badges_name").on("crew_badges", ["tenant_id", "name"]),
        );
        // Mã huy hiệu unique trên mọi khách (không gồm `tenant_id`): khách thứ ba giữ mã thì dòng đi không ghi được.
        plan.create_index(Index::unique("crew_badges_code").on("crew_badges", ["code"]));
        plan.create_table(
            Table::new("crew_members")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("role_id"))
                .column(schema::uuid_null("badge_id"))
                .foreign_key(
                    ForeignKey::new("crew_members_role_fk")
                        .from("crew_members", ["role_id"])
                        .to("crew_roles", ["id"]),
                )
                .foreign_key(
                    ForeignKey::new("crew_members_badge_fk")
                        .from("crew_members", ["badge_id"])
                        .to("crew_badges", ["id"]),
                ),
        );
        // Một luật mỗi role (unique `role_id`): tham chiếu viết lại có thể trùng luật của khách nhận.
        plan.create_table(
            Table::new("crew_rules")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("role_id")),
        );
        plan.create_index(
            Index::unique("crew_rules_role").on("crew_rules", ["tenant_id", "role_id"]),
        );
        // Lượt xem role (`ephemeral`, không cascade): ở lại; dòng trỏ role sắp bị xoá ở khách bị gộp là xung đột.
        plan.create_table(
            Table::new("crew_role_views")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("role_id"))
                .foreign_key(
                    ForeignKey::new("crew_role_views_role_fk")
                        .from("crew_role_views", ["role_id"])
                        .to("crew_roles", ["id"]),
                ),
        );
        // Phiên của thành viên (`ephemeral`): ở lại, xoá theo thành viên khi bước dọn xoá khách bị gộp.
        plan.create_table(
            Table::new("crew_sessions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("member_id"))
                .foreign_key(
                    ForeignKey::new("crew_sessions_member_fk")
                        .from("crew_sessions", ["member_id"])
                        .to("crew_members", ["id"])
                        .on_delete(ForeignKeyAction::Cascade),
                ),
        );
        // Bảng nối: cột viết lại nằm trong khoá chính.
        plan.create_table(
            Table::new("crew_member_roles")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("member_id"))
                .column(schema::uuid("role_id"))
                .primary_key(["member_id", "role_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        for table in [
            "crew_member_roles",
            "crew_rules",
            "crew_sessions",
            "crew_role_views",
            "crew_members",
            "crew_badges",
            "crew_perm_notes",
            "crew_role_perms",
            "crew_roles",
        ] {
            plan.drop_table(table);
        }
    }
}

/// Ánh xạ dòng tên `name` của bảng `table` ở khách bị gộp sang dòng cùng tên ở khách nhận, đọc hai khách qua snapshot.
/// Công tắc làm câu trả lời sai theo từng cách: `wrong` trỏ sang dòng không có; `many` ánh xạ thêm `viewer` vào cùng
/// dòng (nhiều-một); `twice` ánh xạ cùng dòng sang hai dòng; `identity` thêm cặp `viewer → viewer` (dòng vào chính nó).
struct ByName {
    table: &'static str,
    name: &'static str,
    wrong: AtomicBool,
    many: AtomicBool,
    twice: AtomicBool,
    identity: AtomicBool,
    /// Ánh xạ `admin` sang dòng có id của `viewer` (khách nhận cũng có dòng mang id đó, khách bị gộp vẫn giữ nó).
    onto_kept: AtomicBool,
    /// Ánh xạ một dòng khách bị gộp không có.
    foreign: AtomicBool,
    /// Trả quá 1000 cặp.
    flood: AtomicBool,
    /// Hook lỗi (database…): lỗi của bước, không phải từ chối.
    down: AtomicBool,
}

impl ByName {
    fn new(table: &'static str, name: &'static str) -> Arc<Self> {
        Arc::new(ByName {
            table,
            name,
            wrong: AtomicBool::new(false),
            many: AtomicBool::new(false),
            twice: AtomicBool::new(false),
            identity: AtomicBool::new(false),
            onto_kept: AtomicBool::new(false),
            foreign: AtomicBool::new(false),
            flood: AtomicBool::new(false),
            down: AtomicBool::new(false),
        })
    }

    fn roles() -> Arc<Self> {
        Self::new("crew_roles", "admin")
    }
}

/// ID của dòng tên `name` của khách `tenant` ở bảng `table`, đọc qua `handle` (snapshot của lượt).
async fn named<H: autoxide_kernel::db::Handle>(
    handle: &H,
    table: &str,
    tenant: TenantId,
    name: &str,
) -> Result<Option<Uuid>, autoxide_kernel::error::Error> {
    let rows: Vec<(Uuid,)> = handle
        .sql(&format!("SELECT id FROM {table} WHERE tenant_id = :owner AND name = :name"))
        .bind("owner", tenant.as_uuid())
        .bind("name", name.to_owned())
        .all()
        .await?;
    Ok(rows.first().map(|(id,)| *id))
}

#[async_trait::async_trait]
impl MergeRemap for ByName {
    async fn remap(
        &self,
        context: &RelocationContext,
    ) -> Result<Vec<(Uuid, Uuid)>, autoxide_kernel::error::Error> {
        let (source, target) = (context.source_snapshot().await?, context.target_snapshot().await?);
        let from = named(&source, self.table, context.source_tenant(), self.name).await?;
        let to = named(&target, self.table, context.target_tenant(), self.name).await?;
        let viewer = named(&source, self.table, context.source_tenant(), "viewer").await?;
        source.finish().await?;
        target.finish().await?;
        if self.down.load(Ordering::SeqCst) {
            return Err(autoxide_kernel::error::Error::internal("the hook's database is down"));
        }
        let (Some(from), Some(to)) = (from, to) else { return Ok(Vec::new()) };
        if self.wrong.load(Ordering::SeqCst) {
            return Ok(vec![(from, Uuid::now_v7())]);
        }
        if self.flood.load(Ordering::SeqCst) {
            return Ok((0..1001).map(|_| (Uuid::now_v7(), Uuid::now_v7())).collect());
        }
        if self.foreign.load(Ordering::SeqCst) {
            return Ok(vec![(Uuid::now_v7(), to)]);
        }
        if self.onto_kept.load(Ordering::SeqCst)
            && let Some(viewer) = viewer
        {
            return Ok(vec![(from, viewer)]);
        }
        let mut pairs = vec![(from, to)];
        if self.twice.load(Ordering::SeqCst) {
            pairs.push((from, Uuid::now_v7()));
        }
        if let Some(viewer) = viewer {
            if self.many.load(Ordering::SeqCst) {
                pairs.push((viewer, to));
            }
            if self.identity.load(Ordering::SeqCst) {
                pairs.push((viewer, viewer));
            }
        }
        Ok(pairs)
    }
}

/// Module `crew`: ánh xạ role (`roles`, kèm cột tham chiếu `references`) và huy hiệu (`badges`, viết lại qua bảng
/// `referenced`), cái nào vắng thì không khai.
struct Crew {
    roles: Option<Arc<ByName>>,
    references: Vec<(&'static str, &'static str)>,
    badges: Option<Arc<ByName>>,
    /// Bảng luật bắt giữ của module.
    retained: Vec<&'static str>,
    /// Bảng module để ngoài bản xuất dữ liệu của khách.
    unexported: Vec<&'static str>,
}

impl Crew {
    fn new(roles: Option<Arc<ByName>>) -> Self {
        Crew {
            roles,
            references: vec![("crew_members", "role_id"), ("crew_member_roles", "role_id")],
            badges: Some(ByName::new("crew_badges", "gold")),
            retained: Vec::new(),
            unexported: Vec::new(),
        }
    }
}

impl Module for Crew {
    fn manifest(&self) -> Manifest {
        let mut relocation = Relocation::new()
            .copy_on_split(&["crew_roles"])
            .follow("crew_role_perms", "role_id", "crew_roles")
            .follow("crew_perm_notes", "perm_id", "crew_role_perms")
            .referenced("crew_badges", "crew_members", "badge_id")
            .ephemeral(&["crew_sessions", "crew_role_views"])
            .by_org(&["crew_members", "crew_rules", "crew_member_roles"]);
        if let Some(remap) = &self.roles {
            relocation = relocation.merge_remap("crew_roles", &self.references, remap.clone());
        }
        if let Some(remap) = &self.badges {
            relocation = relocation.merge_remap("crew_badges", &[], remap.clone());
        }
        Manifest::new("crew", "")
            .migrations(|| vec![Box::new(CreateCrew)])
            .relocation(relocation)
            .retained_tables(self.retained.clone())
            .unexported_tables(self.unexported.clone())
    }
}

async fn crew_app(test: &TestDatabase, crew: Crew) -> TestApp {
    crew_app_with(test, crew, &[]).await
}

/// Như `crew_app`, thêm các khách `others` ở database chung (cùng database với khách nhận).
async fn crew_app_with(test: &TestDatabase, crew: Crew, others: &[&str]) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "5")
        .module(crew)
        .tenant(TARGET)
        .tenant_dedicated(SOURCE);
    for slug in others {
        builder = builder.tenant(slug);
    }
    let app = builder.build().await.unwrap();
    app.skip_relocation_wait().unwrap();
    for slug in [TARGET, SOURCE].iter().chain(others) {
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
        note(database, tenant, Some(perm)).await;
    }
    id
}

async fn note(database: &Database, tenant: TenantId, perm: Option<Uuid>) {
    insert(
        database,
        "crew_perm_notes",
        &["id", "tenant_id", "perm_id"],
        vec![Uuid::now_v7().into(), tenant.as_uuid().into(), perm.into()],
    )
    .await;
}

async fn badge(database: &Database, tenant: TenantId, name: &str) -> Uuid {
    let id = Uuid::now_v7();
    insert(
        database,
        "crew_badges",
        &["id", "tenant_id", "name"],
        vec![id.into(), tenant.as_uuid().into(), name.into()],
    )
    .await;
    id
}

async fn member(database: &Database, tenant: TenantId, role: Uuid, badge: Option<Uuid>) -> Uuid {
    let id = Uuid::now_v7();
    insert(
        database,
        "crew_members",
        &["id", "tenant_id", "org_id", "role_id", "badge_id"],
        vec![
            id.into(),
            tenant.as_uuid().into(),
            tenant.as_uuid().into(),
            role.into(),
            badge.into(),
        ],
    )
    .await;
    insert(
        database,
        "crew_member_roles",
        &["tenant_id", "org_id", "member_id", "role_id"],
        vec![tenant.as_uuid().into(), tenant.as_uuid().into(), id.into(), role.into()],
    )
    .await;
    id
}

async fn rule(database: &Database, tenant: TenantId, role: Uuid) {
    insert(
        database,
        "crew_rules",
        &["id", "tenant_id", "org_id", "role_id"],
        vec![Uuid::now_v7().into(), tenant.as_uuid().into(), tenant.as_uuid().into(), role.into()],
    )
    .await;
}

fn merge_beta(target: TenantId) -> RelocationInput {
    RelocationInput::new(RelocationKind::Merge, SOURCE.to_owned(), "Beta joins Alpha.".to_owned())
        .into(Some(TARGET.to_owned()))
        .under_org(Some(target.as_uuid()))
}

/// Hai khách độc lập, mỗi khách một role `admin` và một huy hiệu `gold`: cột của role / huy hiệu trỏ theo id.
struct Crews {
    alpha: TenantContext,
    beta: TenantContext,
    alpha_admin: Uuid,
    beta_admin: Uuid,
    viewer: Uuid,
    alpha_gold: Uuid,
    silver: Uuid,
    boss: Uuid,
    watcher: Uuid,
}

async fn crews(app: &TestApp) -> Crews {
    let (alpha, beta) = (tenant(app, TARGET).await, tenant(app, SOURCE).await);
    let alpha_admin = role(alpha.database(), alpha.id(), "admin", &["all"]).await;
    role(alpha.database(), alpha.id(), "editor", &["write"]).await;
    let alpha_gold = badge(alpha.database(), alpha.id(), "gold").await;
    let beta_admin = role(beta.database(), beta.id(), "admin", &["all", "extra"]).await;
    let viewer = role(beta.database(), beta.id(), "viewer", &["read"]).await;
    let beta_gold = badge(beta.database(), beta.id(), "gold").await;
    let silver = badge(beta.database(), beta.id(), "silver").await;
    let boss = member(beta.database(), beta.id(), beta_admin, Some(beta_gold)).await;
    let watcher = member(beta.database(), beta.id(), viewer, Some(silver)).await;
    // Ghi chú không gắn quyền nào: không phải dòng đi theo role được ánh xạ, vẫn đi.
    note(beta.database(), beta.id(), None).await;
    Crews { alpha, beta, alpha_admin, beta_admin, viewer, alpha_gold, silver, boss, watcher }
}

async fn column_of(database: &Database, table: &str, column: &str, id: Uuid) -> Option<Uuid> {
    let select = Query::select()
        .column(Alias::new(column))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    database.write().query_one(&select).await.unwrap().unwrap().try_get("", column).unwrap()
}

async fn roles_of(database: &Database, member: Uuid) -> Vec<Uuid> {
    let select = Query::select()
        .column(Alias::new("role_id"))
        .from(Alias::new("crew_member_roles"))
        .and_where(Expr::col(Alias::new("member_id")).eq(member))
        .to_owned();
    database
        .write()
        .query_all(&select)
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get("", "role_id").unwrap())
        .collect()
}

/// Chạy lượt tới `frozen` (bước đóng băng đã lưu câu trả lời của hook), rồi (hàm `after` đổi câu trả lời của
/// module…) tới hết.
async fn run_merge(
    service: &TenantRelocations,
    merge: &RelocationInput,
    after: impl FnOnce(),
) -> autoxide_kernel::unstable::tenancy::TenantRelocation {
    let started = service.start(Actor::system(), merge, None, false).await.unwrap();
    let mut step = service.step(started.id, "test").await.unwrap();
    while step.state != "frozen" {
        assert_ne!(step.state, "failed", "{step:?}");
        step = service.step(started.id, "test").await.unwrap();
    }
    after();
    service.run(started.id, "test").await.unwrap()
}

/// Không khai ánh xạ: role `admin` trùng tên chặn gộp. Có ánh xạ: kế hoạch qua (cảnh báo số dòng ánh xạ), lượt gộp
/// xong; role `admin` của khách bị gộp và quyền của nó không sang, thành viên trỏ role `admin` của khách nhận (cả cột
/// thường, cả khoá chính của bảng nối, cả cột của bảng `referenced`).
#[tokio::test]
async fn gop_hai_khach_doc_lap_anh_xa_role_dung_san() {
    TestDatabase::run(async |test| {
        let app = crew_app(test, Crew::new(None)).await;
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
        let remap = ByName::roles();
        let app = crew_app(test, Crew::new(Some(remap.clone()))).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let plan = service.plan(&merge, Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        assert!(plan.conflicts.is_empty(), "{plan:?}");
        let mut warned: Vec<&str> = plan
            .warnings
            .iter()
            .filter(|warning| warning.code == "relocation_merge_remap")
            .map(|warning| warning.table.as_str())
            .collect();
        warned.sort_unstable();
        assert_eq!(warned, ["crew_badges", "crew_roles"], "{plan:?}");
        let rows = |name: &str| plan.tables.iter().find(|table| table.table == name).unwrap().rows;
        assert_eq!(rows("crew_roles"), 1, "only `viewer` goes: {plan:?}");
        assert_eq!(rows("crew_role_perms"), 1, "only the permission of `viewer` goes: {plan:?}");
        assert_eq!(rows("crew_perm_notes"), 2, "`read`'s note and the loose note: {plan:?}");
        assert_eq!(rows("crew_badges"), 1, "only `silver` goes: {plan:?}");

        // Sau bước đóng băng câu trả lời của module đổi (hook không tất định, role đích bị xoá sau bước chuyển…): bước
        // chép, kiểm dùng bản đồ đã lưu, không hỏi lại.
        let done = run_merge(&service, &merge, || remap.wrong.store(true, Ordering::SeqCst)).await;
        assert_eq!(done.state, "done", "{done:?}");
        let (alpha, beta) = (crews.alpha.database(), crews.beta.database());
        assert_eq!(count(alpha, "crew_roles", crews.alpha.id()).await, 3, "admin, editor, viewer");
        assert_eq!(count(alpha, "crew_role_perms", crews.alpha.id()).await, 3, "all, write, read");
        assert_eq!(
            count(alpha, "crew_perm_notes", crews.alpha.id()).await,
            4,
            "one per permission and the loose note"
        );
        assert_eq!(count(alpha, "crew_badges", crews.alpha.id()).await, 2, "gold, silver");
        let role_of = |member| column_of(alpha, "crew_members", "role_id", member);
        assert_eq!(role_of(crews.boss).await, Some(crews.alpha_admin));
        assert_eq!(role_of(crews.watcher).await, Some(crews.viewer));
        assert_eq!(
            roles_of(alpha, crews.boss).await,
            [crews.alpha_admin],
            "join table key rewritten"
        );
        let badge_of = |member| column_of(alpha, "crew_members", "badge_id", member);
        assert_eq!(badge_of(crews.boss).await, Some(crews.alpha_gold));
        assert_eq!(badge_of(crews.watcher).await, Some(crews.silver));
        for table in [
            "crew_roles",
            "crew_role_perms",
            "crew_perm_notes",
            "crew_badges",
            "crew_members",
            "crew_member_roles",
        ] {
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

/// Tham chiếu viết lại trùng unique ở khách nhận (cả hai khách có luật cho role `admin` của mình): kế hoạch báo xung
/// đột `unique` thay vì để bước chép bỏ dòng im lặng rồi bước kiểm lệch mãi; lượt không bắt đầu.
#[tokio::test]
async fn tham_chieu_viet_lai_trung_unique_thi_ke_hoach_bao() {
    TestDatabase::run(async |test| {
        let mut crew = Crew::new(Some(ByName::roles()));
        crew.references.push(("crew_rules", "role_id"));
        let app = crew_app(test, crew).await;
        let crews = crews(&app).await;
        rule(crews.alpha.database(), crews.alpha.id(), crews.alpha_admin).await;
        rule(crews.beta.database(), crews.beta.id(), crews.beta_admin).await;
        rule(crews.beta.database(), crews.beta.id(), crews.viewer).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let plan = service.plan(&merge, Language::En).await.unwrap();
        assert!(!plan.ready, "{plan:?}");
        let conflict = plan
            .conflicts
            .iter()
            .find(|conflict| conflict.table == "crew_rules" && conflict.code == "unique");
        assert_eq!(conflict.map(|conflict| conflict.rows.len()), Some(1), "{plan:?}");
        assert!(service.start(Actor::system(), &merge, None, false).await.is_err());
    })
    .await
    .unwrap();
}

/// Ánh xạ sang dòng khách nhận không có: kế hoạch chặn, lượt không bắt đầu. Dòng đích bị xoá sau khi bắt đầu: lần
/// kiểm cuối bước đóng băng dừng lượt trước khi chép gì, hai khách phục vụ lại.
#[tokio::test]
async fn anh_xa_sang_dong_khong_co_thi_chan() {
    TestDatabase::run(async |test| {
        let remap = ByName::roles();
        let app = crew_app(test, Crew::new(Some(remap.clone()))).await;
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

/// Câu trả lời sai hợp đồng (nhiều-một, một dòng sang hai dòng, cột tham chiếu không có…): kế hoạch chặn với mã riêng
/// của từng lỗi, lượt không bắt đầu. Câu tiếng Việt dịch trọn (không chèn câu tiếng Anh làm tham số).
#[tokio::test]
async fn anh_xa_sai_hop_dong_bi_tu_choi() {
    for (case, code) in [
        ("many", "tenancy.relocation_remap_not_one_to_one"),
        ("twice", "tenancy.relocation_remap_not_one_to_one"),
        ("column", "tenancy.relocation_remap_column_not_uuid"),
        ("onto_kept", "tenancy.relocation_remap_onto_kept"),
        ("foreign", "tenancy.relocation_remap_unknown_rows"),
        ("flood", "tenancy.relocation_remap_too_many"),
        ("retained", "tenancy.relocation_remap_retained"),
    ] {
        TestDatabase::run(async |test| {
            let remap = ByName::roles();
            let mut crew = Crew::new(Some(remap.clone()));
            match case {
                "many" => remap.many.store(true, Ordering::SeqCst),
                "twice" => remap.twice.store(true, Ordering::SeqCst),
                "onto_kept" => remap.onto_kept.store(true, Ordering::SeqCst),
                "foreign" => remap.foreign.store(true, Ordering::SeqCst),
                "flood" => remap.flood.store(true, Ordering::SeqCst),
                // Bảng con (đi theo role) là bảng luật bắt giữ: bước dọn sẽ xoá quyền của role được ánh xạ.
                "retained" => crew.retained.push("crew_role_perms"),
                _ => crew.references.push(("crew_members", "no_such_column")),
            }
            let app = crew_app(test, crew).await;
            let crews = crews(&app).await;
            // Tách rồi gộp lại: khách nhận có dòng mang cùng id với `viewer` của khách bị gộp.
            insert(
                crews.alpha.database(),
                "crew_roles",
                &["id", "tenant_id", "name"],
                vec![crews.viewer.into(), crews.alpha.id().as_uuid().into(), "viewer".into()],
            )
            .await;
            let service = app.api::<TenantRelocations>().unwrap();
            let merge = merge_beta(crews.alpha.id());
            let plan = service.plan(&merge, Language::En).await.unwrap();
            assert!(!plan.ready, "{case}: {plan:?}");
            assert_eq!(
                plan.blocking.first().map(|reason| reason.code.as_str()),
                Some(code),
                "{case}: {plan:?}"
            );
            let vi = service.plan(&merge, Language::Vi).await.unwrap();
            let message = vi.blocking.first().map(|reason| reason.message.clone()).unwrap();
            assert!(message.contains("Sửa cách ánh xạ"), "{case}: {message}");
            assert!(
                !message.contains("mapping") && !message.contains(" the "),
                "{case}: {message}"
            );
            let refused = service.start(Actor::system(), &merge, None, false).await.unwrap_err();
            assert_eq!(refused.code(), code, "{case}");
        })
        .await
        .unwrap();
    }
}

/// Cặp ánh xạ một dòng vào chính nó (tách rồi gộp lại: cùng một dòng) bị bỏ qua: dòng đó không bị loại khỏi lượt chép
/// — ở đây `viewer` (chỉ khách bị gộp có) và quyền của nó vẫn sang.
#[tokio::test]
async fn anh_xa_dong_vao_chinh_no_khong_doi_gi() {
    TestDatabase::run(async |test| {
        let remap = ByName::roles();
        remap.identity.store(true, Ordering::SeqCst);
        let app = crew_app(test, Crew::new(Some(remap))).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let plan = service.plan(&merge, Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        let rows = |name: &str| plan.tables.iter().find(|table| table.table == name).unwrap().rows;
        assert_eq!(rows("crew_roles"), 1, "`viewer` still goes: {plan:?}");
        assert_eq!(rows("crew_role_perms"), 1, "its permission too: {plan:?}");
        let warning = plan.warnings.iter().find(|warning| {
            warning.code == "relocation_merge_remap" && warning.table == "crew_roles"
        });
        assert!(warning.is_some_and(|warning| warning.message.starts_with("1 rows")), "{plan:?}");
        let done = run_merge(&service, &merge, || {}).await;
        assert_eq!(done.state, "done", "{done:?}");
        let alpha = crews.alpha.database();
        assert_eq!(
            column_of(alpha, "crew_members", "role_id", crews.watcher).await,
            Some(crews.viewer)
        );
        assert_eq!(count(alpha, "crew_role_perms", crews.alpha.id()).await, 3, "all, write, read");
    })
    .await
    .unwrap();
}

/// Khách xem yêu cầu / lượt của chính mình (`get_own`): bảng module để ngoài bản xuất (`crew_member_roles`) không có số
/// dòng ở kế hoạch hay lượt chạy, tổng không tính nó; nhân sự nền tảng (`get`) thấy đủ.
#[tokio::test]
async fn khach_khong_thay_so_dong_bang_khong_xuat() {
    TestDatabase::run(async |test| {
        let mut crew = Crew::new(Some(ByName::roles()));
        crew.unexported.push("crew_member_roles");
        let app = crew_app(test, crew).await;
        let crews = crews(&app).await;
        let service = app.api::<TenantRelocations>().unwrap();
        let merge = merge_beta(crews.alpha.id());
        let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
        let has = |relocation: &autoxide_kernel::unstable::tenancy::TenantRelocation| {
            let plan = relocation.plan.as_ref().unwrap();
            (
                plan.tables.iter().any(|table| table.table == "crew_member_roles"),
                relocation.tables.iter().any(|table| table.table == "crew_member_roles"),
                plan.rows,
            )
        };
        let staff = service.get(started.id).await.unwrap();
        let own = service.get_own(&crews.beta, started.id).await.unwrap();
        let (staff_plan, _, staff_rows) = has(&staff);
        let (own_plan, _, own_rows) = has(&own);
        assert!(staff_plan && !own_plan, "{own:?}");
        // Hàng đợi job / event: nhân sự nền tảng thấy, khách không (số việc chờ gồm job ẩn).
        let queues = |relocation: &autoxide_kernel::unstable::tenancy::TenantRelocation| {
            relocation
                .plan
                .as_ref()
                .unwrap()
                .tables
                .iter()
                .any(|table| table.policy == "must_be_empty")
        };
        assert!(queues(&staff) && !queues(&own), "{own:?}");
        assert_eq!(own_rows, staff_rows - 2, "the two member roles are not counted for the tenant");

        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        let staff = service.get(started.id).await.unwrap();
        let own = service.get_own(&crews.beta, started.id).await.unwrap();
        assert!(has(&staff).1, "{staff:?}");
        assert!(!has(&own).1, "{own:?}");
    })
    .await
    .unwrap();
}

/// Bảng đi theo bảng không xuất cũng tự không xuất, không cần module khai: ẩn `crew_roles` thì `crew_role_perms` (đi
/// theo role) và `crew_perm_notes` (đi theo quyền, tầng hai) cũng không có số dòng trong góc nhìn của khách; ẩn
/// `crew_members` thì `crew_badges` (`referenced` bởi thành viên) cũng vậy. Nhân sự nền tảng thấy đủ.
#[tokio::test]
async fn bang_di_theo_bang_khong_xuat_cung_an() {
    for (hidden, follows) in [
        ("crew_roles", ["crew_role_perms", "crew_perm_notes"].as_slice()),
        ("crew_members", ["crew_badges"].as_slice()),
    ] {
        TestDatabase::run(async |test| {
            let mut crew = Crew::new(Some(ByName::roles()));
            crew.unexported.push(hidden);
            let app = crew_app(test, crew).await;
            let crews = crews(&app).await;
            let service = app.api::<TenantRelocations>().unwrap();
            let merge = merge_beta(crews.alpha.id());
            let started = service.start(Actor::system(), &merge, None, false).await.unwrap();
            let listed = |relocation: &autoxide_kernel::unstable::tenancy::TenantRelocation,
                          table: &str| {
                relocation.plan.as_ref().unwrap().tables.iter().any(|row| row.table == table)
            };
            let staff = service.get(started.id).await.unwrap();
            let own = service.get_own(&crews.beta, started.id).await.unwrap();
            for table in std::iter::once(&hidden).chain(follows) {
                assert!(listed(&staff, table), "{table}: {staff:?}");
                assert!(!listed(&own, table), "{hidden} hides {table}: {own:?}");
            }
            assert!(listed(&own, "crew_rules"), "an unrelated table stays: {own:?}");
        })
        .await
        .unwrap();
    }
}
