//! Chế độ "nghỉ": module có trong chương trình nhưng đang tắt
//! vẫn góp phần vào bản xuất dữ liệu cá nhân, vẫn xoá dữ liệu khi tài khoản bị xoá, và bảng của nó đi
//! theo khách khi xoá hẳn / dời khách. Database chưa từng có bảng của nó thì không có gì để làm (và không
//! lỗi). Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::ExprTrait as _;
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, Event, EventHandler, EventInfo, Outbox};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan, Table};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{DormantContext, Module, StartContext};
use autoxide_kernel::privacy::{PersonalData, Subject, SubjectData, USER_DELETED, deleted_user};
use autoxide_kernel::tenancy::{Relocation, TenantContext, TenantId};
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::TenantMoves;
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::sea_query::{Alias, Expr, Query};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

/// Module `legacy` có trong chương trình nhưng đang tắt, với một bảng ghi chú theo người dùng từ hồi nó
/// còn chạy.
pub(super) struct Legacy;

struct CreateLegacyNotes;

impl autoxide_kernel::migration::Migration for CreateLegacyNotes {
    fn name(&self) -> &'static str {
        "m0001_create_legacy_notes"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("legacy_notes")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("user_id"))
                .primary_key(["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("legacy_notes");
    }
}

/// Phần dữ liệu cá nhân của `legacy`: số ghi chú của người đó; xoá tài khoản thì xoá ghi chú.
struct LegacyPrivacy;

#[async_trait::async_trait]
impl PersonalData for LegacyPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        Ok(json!({"notes": notes(tenant, user_id).await}))
    }
}

#[async_trait::async_trait]
impl EventHandler for LegacyPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = deleted_user(event) else { return Ok(()) };
        let delete = Query::delete()
            .from_table(Alias::new("legacy_notes"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(event.tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("user_id")).eq(user))
            .to_owned();
        event.tenant.database().write().execute(&delete).await?;
        Ok(())
    }
}

/// Ghi chú theo bản ghi người (`Subject::Contact`): cột `user_id` giữ ID của bản ghi đó.
#[async_trait::async_trait]
impl SubjectData for LegacyPrivacy {
    async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
        match subject {
            Subject::Contact(id) => Ok(json!({"notes": notes(tenant, *id).await})),
            _ => Ok(Value::Null),
        }
    }

    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        let Subject::Contact(id) = subject else { return Ok(()) };
        let delete = Query::delete()
            .from_table(Alias::new("legacy_notes"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("user_id")).eq(*id))
            .to_owned();
        tenant.database().write().execute(&delete).await?;
        Ok(())
    }
}

/// Người dùng có ghi chú "chặn": hook trước khi xoá khách báo lỗi (như bản ghi còn ở nhà cung cấp mà bộ nối tắt).
const BLOCKER: Uuid = Uuid::from_u128(0xB10C);

/// Người dùng có ghi chú "nhận lease": hook ghi lease của khách (như khách bị mở lại, một lượt gieo lại nhận lease, rồi
/// khách bị tạm khoá lại — giữa lúc xoá hẳn).
const LEASER: Uuid = Uuid::from_u128(0x1EA5E);

#[async_trait::async_trait]
impl autoxide_kernel::unstable::tenancy::BeforeTenantErased for LegacyPrivacy {
    async fn before_erase(&self, tenant: &TenantContext) -> Result<(), Error> {
        // Đọc bảng của module: database chưa có bảng thì lỗi — kernel không được gọi hook ở đó.
        if notes(tenant, BLOCKER).await > 0 {
            return Err(Error::unavailable(
                "legacy.outside_copy",
                "A copy is still kept outside; try again later.",
            ));
        }
        if notes(tenant, LEASER).await > 0 {
            // Mốc năm 2100 (mili giây): còn hạn theo bất kỳ đồng hồ database nào.
            let update = Query::update()
                .table(Alias::new("kernel_tenants"))
                .value(Alias::new("lease_holder"), Uuid::now_v7())
                .value(Alias::new("lease_until"), 4_102_444_800_000_i64)
                .and_where(Expr::col(Alias::new("id")).eq(tenant.id().as_uuid()))
                .to_owned();
            tenant.database().write().execute(&update).await?;
        }
        Ok(())
    }
}

impl Module for Legacy {
    fn manifest(&self) -> Manifest {
        Manifest::new("legacy", "")
            .migrations(|| vec![Box::new(CreateLegacyNotes)])
            .relocation(Relocation::new().stay(&["legacy_notes"]))
    }

    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.personal_data(Arc::new(LegacyPrivacy))?;
        context.subject_data(Arc::new(LegacyPrivacy))?;
        context.before_tenant_erased(Arc::new(LegacyPrivacy))?;
        context.on_user_deleted(Arc::new(LegacyPrivacy))
    }

    // Module tắt không bao giờ chạy `start`, nên không bao giờ nghe event khác (chỉ `USER_DELETED` qua `dormant`);
    // nếu có, `Unreachable` ghi lại.
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.subscribe(autoxide_kernel::event::Subscription::new(
            SIGNED_UP,
            Arc::new(Unreachable),
        ))?;
        panic!("a turned-off module never starts");
    }
}

/// Bên nghe event khác của module tắt: không bao giờ được gọi. Đặt cờ thay vì chỉ panic — dispatcher bắt panic
/// của bên nghe, nên panic một mình không làm test đỏ.
struct Unreachable;

/// Có lần `Unreachable` bị gọi.
static REACHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[async_trait::async_trait]
impl EventHandler for Unreachable {
    async fn handle(&self, _event: &Delivered) -> Result<(), Error> {
        REACHED.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

const SIGNED_UP: &str = "auth.signed_up";

#[derive(Serialize)]
struct SignedUp {
    id: Uuid,
}

impl Event for SignedUp {
    const NAME: &'static str = SIGNED_UP;
}

/// Module quản lý tài khoản giả: phát `auth.user_deleted` (và `auth.signed_up`).
struct Accounts(Arc<Mutex<Option<Outbox>>>);

const USER_DELETED_INFO: EventInfo = EventInfo::new(USER_DELETED, "An account was deleted.");

#[derive(Serialize)]
struct UserDeleted {
    before: Value,
}

impl Event for UserDeleted {
    const NAME: &'static str = USER_DELETED;
}

impl Module for Accounts {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            "auth",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "auth",
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                )]
            })
            .events([USER_DELETED_INFO, EventInfo::new(SIGNED_UP, "An account was created.")])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel::<autoxide_kernel::event::Outbox>()?);
        Ok(())
    }
}

const PLATFORM: [&str; 4] = [
    "kernel.tenants.move",
    "kernel.tenants.read",
    "kernel.tenants.manage",
    "kernel.tenants.delete",
];

async fn app(test: &TestDatabase) -> (TestApp, Outbox) {
    let outbox = Arc::new(Mutex::new(None));
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .module(Accounts(outbox.clone()))
        .module_turned_off(Legacy)
        .tenant("a")
        .tenant("b")
        .placement("spare")
        .user("platform", 1, &PLATFORM)
        .build()
        .await
        .unwrap();
    let outbox = outbox.lock().unwrap().clone().unwrap();
    (app, outbox)
}

/// Bảng của `legacy` ở database chính, như hồi nó còn chạy.
pub(super) async fn install_legacy(app: &TestApp) {
    let legacy = Modules::new(vec![Box::new(Legacy)]).unwrap().migrator().unwrap();
    legacy.up(app.database()).await.unwrap();
}

pub(super) async fn add_note(tenant: &TenantContext, user: Uuid) {
    let insert = Query::insert()
        .into_table(Alias::new("legacy_notes"))
        .columns(["tenant_id", "id", "user_id"].map(Alias::new))
        .values_panic([tenant.id().as_uuid().into(), Uuid::now_v7().into(), user.into()])
        .to_owned();
    tenant.database().write().execute(&insert).await.unwrap();
}

async fn notes(tenant: &TenantContext, user: Uuid) -> i64 {
    count(tenant.database(), tenant.id(), Some(user)).await
}

/// Khoá rồi xoá hẳn khách `id` qua REST; trả mã HTTP và thân trả lời của lượt xoá.
async fn suspend_and_erase(app: &TestApp, id: Uuid, slug: &str) -> (u16, Value) {
    let suspend = json!({"status": "suspended", "reason": "Closing"});
    let answer = app
        .patch(&format!("/api/v1/kernel/tenants/{id}"))
        .token("platform")
        .json(suspend)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 200, "{}", answer.json());
    erase(app, id, slug).await
}

async fn erase(app: &TestApp, id: Uuid, slug: &str) -> (u16, Value) {
    let body = json!({"confirm": slug, "reason": "Asked to close the account"});
    let answer = app
        .post(&format!("/api/v1/kernel/tenants/{id}/erase"))
        .token("platform")
        .json(body)
        .send()
        .await
        .unwrap();
    (answer.status_code().as_u16(), answer.json())
}

pub(super) async fn count(
    database: &autoxide_kernel::database::Database,
    tenant: TenantId,
    user: Option<Uuid>,
) -> i64 {
    let mut select = Query::select();
    select
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new("legacy_notes"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()));
    if let Some(user) = user {
        select.and_where(Expr::col(Alias::new("user_id")).eq(user));
    }
    let row = database.write().query_one(&select).await.unwrap().unwrap();
    row.try_get("", "n").unwrap()
}

async fn delete_account(app: &TestApp, outbox: &Outbox, tenant: &TenantContext, user: Uuid) {
    let event = UserDeleted { before: json!({"id": user}) };
    let write_tx = tenant.db().begin_write().await.unwrap();
    outbox.record(&write_tx, tenant, Actor::system(), None, &event).await.unwrap();
    write_tx.commit().await.unwrap();
    app.modules().dispatcher().unwrap().run_once().await.unwrap();
}

#[tokio::test]
async fn module_nghi_van_xuat_va_xoa_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let (app, outbox) = app(test).await;
        assert_eq!(app.modules().inactive()[0].name, "legacy");
        let registry = app.modules().personal_data();
        let parts = registry.modules().unwrap();
        assert!(parts.contains(&"legacy"), "{parts:?}");
        let a = app.tenant("a").await.unwrap();
        let (ann, bob) = (Uuid::now_v7(), Uuid::now_v7());

        // Database chưa từng có bảng của `legacy`: bản xuất không có phần của nó, xoá tài khoản vẫn
        // giao xong event (không lỗi, không thử lại mãi).
        let exported = registry.export(&a, ann).await.unwrap();
        assert!(!exported.contains_key("legacy"), "{exported:?}");
        delete_account(&app, &outbox, &a, ann).await;
        let pending = Query::select()
            .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
            .from(Alias::new("auth_events"))
            .and_where(Expr::col(Alias::new("delivered_at")).is_null())
            .to_owned();
        let row = app.database().write().query_one(&pending).await.unwrap().unwrap();
        assert_eq!(row.try_get::<i64>("", "n").unwrap(), 0);

        // Hồi `legacy` còn chạy: ghi chú của Ann và Bob.
        install_legacy(&app).await;
        add_note(&a, ann).await;
        add_note(&a, ann).await;
        add_note(&a, bob).await;
        let exported = registry.export(&a, ann).await.unwrap();
        assert_eq!(exported["legacy"], json!({"notes": 2}), "{exported:?}");

        // Xoá tài khoản của Ann: module đang tắt vẫn xoá phần của Ann, không chạm Bob.
        delete_account(&app, &outbox, &a, ann).await;
        assert_eq!(notes(&a, ann).await, 0);
        assert_eq!(notes(&a, bob).await, 1);

        // Event khác (không phải xoá tài khoản) không tới module tắt: `Unreachable` không bị gọi.
        let signed = SignedUp { id: Uuid::now_v7() };
        let write_tx = a.db().begin_write().await.unwrap();
        outbox.record(&write_tx, &a, Actor::system(), None, &signed).await.unwrap();
        write_tx.commit().await.unwrap();
        app.modules().dispatcher().unwrap().run_once().await.unwrap();
        assert!(
            !REACHED.load(std::sync::atomic::Ordering::SeqCst),
            "a turned-off module got an event"
        );
    })
    .await
    .unwrap();
}

/// Người không có tài khoản: module đang tắt vẫn xuất và xoá phần của mình, đúng khách; database chưa từng có bảng của
/// nó thì không hỏi (không lỗi).
#[tokio::test]
async fn module_nghi_van_xuat_va_xoa_du_lieu_nguoi_khong_tai_khoan() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let registry = app.modules().personal_data();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let person = Uuid::now_v7();
        let subject = Subject::Contact(person);
        assert!(!registry.subjects().export(&a, &subject).await.unwrap().contains_key("legacy"));
        // Kernel luôn có phần của mình (yêu cầu duyệt nêu tên người đó); `legacy` chưa có bảng nên không bị hỏi.
        assert_eq!(registry.subjects().erase(&a, &subject).await.unwrap(), ["kernel"]);

        install_legacy(&app).await;
        add_note(&a, person).await;
        add_note(&a, Uuid::now_v7()).await;
        add_note(&b, person).await;
        let exported = registry.subjects().export(&a, &subject).await.unwrap();
        assert_eq!(exported["legacy"], json!({"notes": 1}), "{exported:?}");
        // Gọi lại: không còn gì, vẫn xong.
        for _ in 0..2 {
            assert_eq!(
                registry.subjects().erase(&a, &subject).await.unwrap(),
                ["kernel", "legacy"]
            );
        }
        assert_eq!(count(a.database(), a.id(), None).await, 1);
        assert_eq!(count(b.database(), b.id(), Some(person)).await, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_han_khach_xoa_ca_bang_cua_module_nghi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        install_legacy(&app).await;
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        add_note(&a, Uuid::now_v7()).await;
        add_note(&b, Uuid::now_v7()).await;

        let id = a.id().as_uuid();
        let suspend = json!({"status": "suspended", "reason": "Closing"});
        let answer = app
            .patch(&format!("/api/v1/kernel/tenants/{id}"))
            .token("platform")
            .json(suspend)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 200, "{}", answer.json());
        let body = json!({"confirm": "a", "reason": "Asked to close the account"});
        let answer = app
            .post(&format!("/api/v1/kernel/tenants/{id}/erase"))
            .token("platform")
            .json(body)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 200, "{}", answer.json());
        let erased = answer.json()["data"].clone();
        let tables: Vec<&str> = erased["tables"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["table"].as_str())
            .collect();
        assert!(tables.contains(&"legacy_notes"), "{erased}");
        assert_eq!(count(app.database(), a.id(), None).await, 0);
        assert_eq!(count(app.database(), b.id(), None).await, 1);
    })
    .await
    .unwrap();
}

/// Lượt dời chép cả bảng của module đang tắt: migration của nó được áp ở đích trước khi chép (đích chưa
/// từng có bảng đó), dữ liệu không bị để lại ở nguồn.
#[tokio::test]
async fn doi_khach_mang_theo_bang_cua_module_nghi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        install_legacy(&app).await;
        let a = app.tenant("a").await.unwrap();
        let main = a.database().clone();
        let (ann, bob) = (Uuid::now_v7(), Uuid::now_v7());
        add_note(&a, ann).await;
        add_note(&a, bob).await;
        let b = app.tenant("b").await.unwrap();
        add_note(&b, ann).await;

        let moves = app.api::<TenantMoves>().unwrap();
        let plan = moves.plan("a", "spare", false, Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        let legacy = plan.tables.iter().find(|table| table.table == "legacy_notes");
        assert_eq!(legacy.map(|table| table.rows), Some(2), "{plan:?}");
        // Kế hoạch (dry run) không đổi schema: đích chưa có bảng của module tắt thì vẫn chưa có.
        let target = placement(&app, "spare").await;
        let tables = autoxide_testkit::schema_snapshot(&target).await.unwrap();
        assert!(!tables.table_names().contains(&"legacy_notes"), "a dry run creates no table");

        let started = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
        app.skip_move_wait().await.unwrap();
        let done = moves.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
        app.registry().invalidate(a.id());
        let a = app.tenant("a").await.unwrap();
        let spare = a.database().clone();
        assert_eq!(count(&spare, a.id(), None).await, 2);
        assert_eq!(count(&main, a.id(), None).await, 0);
        assert_eq!(count(&main, b.id(), None).await, 1);
    })
    .await
    .unwrap();
}

/// Database của placement `name`.
pub(super) async fn placement(app: &TestApp, name: &str) -> autoxide_kernel::database::Database {
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("kernel_placements"))
        .and_where(Expr::col(Alias::new("name")).eq(name))
        .to_owned();
    let row = app.database().write().query_one(&select).await.unwrap().unwrap();
    let id: Uuid = row.try_get("", "id").unwrap();
    let id = autoxide_kernel::unstable::tenancy::PlacementId::from_uuid(id);
    app.registry().placement_database(id).await.unwrap()
}

/// Chiều ngược: nguồn chưa từng có bảng của module tắt, đích thì có (placement cũ). Kế hoạch (dry run) không
/// đổi schema và không lỗi; lượt chạy thật tạo bảng ở nguồn rồi dời bình thường.
#[tokio::test]
async fn doi_khach_toi_noi_da_co_bang_cua_module_nghi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let spare = placement(&app, "spare").await;
        let legacy = Modules::new(vec![Box::new(Legacy)]).unwrap().migrator().unwrap();
        legacy.up(&spare).await.unwrap();
        let has_table = |database: autoxide_kernel::database::Database| async move {
            autoxide_testkit::schema_snapshot(&database)
                .await
                .unwrap()
                .table_names()
                .contains(&"legacy_notes")
        };
        assert!(!has_table(app.database().clone()).await);

        let moves = app.api::<TenantMoves>().unwrap();
        let plan = moves.plan("a", "spare", false, Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        assert!(!has_table(app.database().clone()).await, "a dry run changes no schema");
        let started = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap();
        app.skip_move_wait().await.unwrap();
        let done = moves.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");
    })
    .await
    .unwrap();
}

/// `legacy` bản mới: thêm cột `title`.
pub(super) struct LegacyV2;

struct AddTitle;

impl autoxide_kernel::migration::Migration for AddTitle {
    fn name(&self) -> &'static str {
        "m0002_add_title"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("legacy_notes").add_column(schema::string_len_null("title", 100)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("legacy_notes").drop_column("title"));
    }
}

impl Module for LegacyV2 {
    fn manifest(&self) -> Manifest {
        Manifest::new("legacy", "")
            .migrations(|| vec![Box::new(CreateLegacyNotes), Box::new(AddTitle)])
            .relocation(Relocation::new().stay(&["legacy_notes"]))
    }
}

/// Nâng cấp khi module đang tắt: `migrate up` áp migration mới của nó ở database đã có bảng của nó (phần
/// xuất / xoá chạy trên schema mới), không tạo bảng ở database chưa từng có.
#[tokio::test]
async fn nang_cap_ap_migration_cua_module_nghi_noi_no_da_chay() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module_turned_off(LegacyV2)
            .placement("spare")
            .build()
            .await
            .unwrap();
        let old = Modules::new(vec![Box::new(Legacy)]).unwrap().migrator().unwrap();
        old.up(app.database()).await.unwrap();
        let migrator = app.modules().migrator().unwrap();
        let pending = migrator.pending(app.database()).await.unwrap();
        assert!(
            pending.iter().any(|state| state.module == "legacy" && state.name == "m0002_add_title"),
            "{pending:?}"
        );
        migrator.up(app.database()).await.unwrap();
        assert!(migrator.pending(app.database()).await.unwrap().is_empty());
        let columns = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        assert!(format!("{columns:?}").contains("title"), "the new column exists");

        // Database chưa từng có bảng của `legacy`: không có gì chờ, `up` không tạo bảng.
        let spare = placement(&app, "spare").await;
        let pending = migrator.pending(&spare).await.unwrap();
        assert!(pending.iter().all(|state| state.module != "legacy"), "{pending:?}");
        migrator.up(&spare).await.unwrap();
        let tables = autoxide_testkit::schema_snapshot(&spare).await.unwrap();
        assert!(!tables.table_names().contains(&"legacy_notes"));
    })
    .await
    .unwrap();
}

/// Gỡ hẳn module tắt: `migrate down` hết migration của nó để lại bảng lịch sử rỗng — module coi như chưa cài:
/// không còn gì chờ (máy chủ khởi động được), `up` không tạo lại bảng, phần "nghỉ" không chạy ở đó.
#[tokio::test]
async fn go_han_module_nghi_bang_migrate_down() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module_turned_off(LegacyV2).build().await.unwrap();
        let old = Modules::new(vec![Box::new(Legacy)]).unwrap().migrator().unwrap();
        old.up(app.database()).await.unwrap();
        let migrator = app.modules().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        migrator.down(app.database(), "legacy", 1000).await.unwrap();

        let tables = |app: &TestApp| {
            let database = app.database().clone();
            async move {
                autoxide_testkit::schema_snapshot(&database)
                    .await
                    .unwrap()
                    .table_names()
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            }
        };
        let left = tables(&app).await;
        assert!(!left.contains(&"legacy_notes".to_owned()));
        // Bảng lịch sử còn, rỗng: chính trạng thái mà định nghĩa "đã cài" phải coi là chưa cài.
        assert!(left.contains(&"legacy_migrations".to_owned()), "{left:?}");
        let pending = migrator.pending(app.database()).await.unwrap();
        assert!(pending.iter().all(|state| state.module != "legacy"), "{pending:?}");
        migrator.up(app.database()).await.unwrap();
        assert!(
            !tables(&app).await.contains(&"legacy_notes".to_owned()),
            "up does not recreate it"
        );
        let (dormant, _) = app.modules().dormant_everywhere().await.unwrap();
        assert!(dormant.is_empty(), "{dormant:?}");
    })
    .await
    .unwrap();
}

/// Hook trước khi xoá khách của module tắt (`DormantContext::before_tenant_erased`): chạy khi database của khách
/// có bảng của module, lỗi thì dừng TRƯỚC khi xoá gì (khách vẫn `suspended`, xoá lại chạy lại hook); database chưa
/// từng có bảng của module thì không gọi.
#[tokio::test]
async fn xoa_khach_chay_hook_cua_module_nghi_truoc() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        // Chưa cài `legacy`: hook (đọc bảng của nó) không được gọi, xoá khách xong bình thường.
        let b = app.tenant("b").await.unwrap();
        let (status, body) = suspend_and_erase(&app, b.id().as_uuid(), "b").await;
        assert_eq!(status, 200, "{body}");

        install_legacy(&app).await;
        let a = app.tenant("a").await.unwrap();
        add_note(&a, BLOCKER).await;
        add_note(&a, Uuid::now_v7()).await;
        let id = a.id().as_uuid();
        let (status, body) = suspend_and_erase(&app, id, "a").await;
        assert_eq!(status, 503, "{body}");
        assert_eq!(body["code"], "legacy.outside_copy", "{body}");
        assert_eq!(count(app.database(), a.id(), None).await, 2, "nothing is deleted");

        // Thứ ở ngoài đã dọn: xoá lại chạy lại hook rồi xoá hết.
        let delete = Query::delete()
            .from_table(Alias::new("legacy_notes"))
            .and_where(Expr::col(Alias::new("user_id")).eq(BLOCKER))
            .to_owned();
        app.database().write().execute(&delete).await.unwrap();
        let (status, body) = erase(&app, id, "a").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(count(app.database(), a.id(), None).await, 0);
    })
    .await
    .unwrap();
}

/// Một lượt gieo lại nhận lease của khách giữa lúc xoá hẳn: lần xoá kiểm lại, chưa xoá dòng nào (409
/// `tenant_erase_provisioning`, khách vẫn `suspended`); lease trả thì xoá được.
#[tokio::test]
async fn xoa_han_kiem_lai_lease_truoc_khi_xoa_dong() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        install_legacy(&app).await;
        let a = app.tenant("a").await.unwrap();
        add_note(&a, LEASER).await;
        let id = a.id().as_uuid();
        let (status, body) = suspend_and_erase(&app, id, "a").await;
        assert_eq!(
            (status, body["code"].as_str()),
            (409, Some("tenant_erase_provisioning")),
            "{body}"
        );
        let admin = app.api::<autoxide_kernel::unstable::tenancy::TenantAdmin>().unwrap();
        assert_eq!(admin.get("a").await.unwrap().status, "suspended");
        assert_eq!(notes(&a, LEASER).await, 1);

        let note = Query::delete()
            .from_table(Alias::new("legacy_notes"))
            .and_where(Expr::col(Alias::new("user_id")).eq(LEASER))
            .to_owned();
        a.database().write().execute(&note).await.unwrap();
        let update = Query::update()
            .table(Alias::new("kernel_tenants"))
            .value(Alias::new("lease_holder"), Option::<Uuid>::None)
            .value(Alias::new("lease_until"), Option::<i64>::None)
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        app.database().write().execute(&update).await.unwrap();
        let (status, body) = erase(&app, id, "a").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(admin.get("a").await.unwrap().status, "deleted");
    })
    .await
    .unwrap();
}

/// Khách chưa dựng xong bị bỏ dở để xoá hẳn (`abandoned`) mà lần xoá dừng giữa chừng (hook báo lỗi): không mở lại
/// được bằng `PATCH`, không dựng lại được — chỉ còn đường xoá tiếp.
#[tokio::test]
async fn khach_bo_do_xoa_dung_giua_chung_khong_mo_lai_duoc() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        install_legacy(&app).await;
        let b = app.tenant("b").await.unwrap();
        add_note(&b, BLOCKER).await;
        let id = b.id().as_uuid();
        use autoxide_kernel::unstable::db::SqlQueries as _;
        // Lượt dựng dừng từ lâu (dấu cũ hơn lease).
        let old = autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_mins(11);
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE kernel_tenants SET status = 'provisioning', updated_at = :at WHERE slug = 'b'")
            .bind("at", old)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let (status, body) = erase(&app, id, "b").await;
        assert_eq!((status, body["code"].as_str()), (503, Some("legacy.outside_copy")), "{body}");
        let admin = app.api::<autoxide_kernel::unstable::tenancy::TenantAdmin>().unwrap();
        assert_eq!(admin.get("b").await.unwrap().status, "abandoned");

        for change in [json!({"status": "active"}), json!({"status": "suspended"})] {
            let answer = app
                .patch(&format!("/api/v1/kernel/tenants/{id}"))
                .token("platform")
                .json(change.clone())
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), 409, "{change}: {}", answer.json());
            assert_eq!(answer.json()["code"], "tenant_status_final", "{change}");
        }
        let refused = admin.provision(Actor::system(), "b").await.unwrap_err();
        assert_eq!(refused.code(), "tenant_status_final");
        assert_eq!(admin.get("b").await.unwrap().status, "abandoned");

        // Thứ ở ngoài đã dọn: xoá tiếp được.
        let delete = Query::delete()
            .from_table(Alias::new("legacy_notes"))
            .and_where(Expr::col(Alias::new("user_id")).eq(BLOCKER))
            .to_owned();
        app.database().write().execute(&delete).await.unwrap();
        let (status, body) = erase(&app, id, "b").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(admin.get("b").await.unwrap().status, "deleted");
    })
    .await
    .unwrap();
}

/// Bảng của module tắt có dòng mà lịch sử migration không ghi gì (bảng lịch sử bị xoá tay): `dormant_installed`
/// báo lỗi nêu tên bảng thay vì coi module "chưa cài" — `copy` / `backup` không bỏ lại dữ liệu mà không nói.
#[tokio::test]
async fn bang_module_tat_co_dong_ma_khong_co_lich_su_thi_bao_loi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        assert!(app.modules().dormant_installed(app.database()).await.unwrap().is_empty());
        install_legacy(&app).await;
        assert_eq!(app.modules().dormant_installed(app.database()).await.unwrap(), ["legacy"]);
        let a = app.tenant("a").await.unwrap();
        add_note(&a, Uuid::now_v7()).await;
        let forget = Query::delete().from_table(Alias::new("legacy_migrations")).to_owned();
        app.database().write().execute(&forget).await.unwrap();
        let error = app.modules().dormant_installed(app.database()).await.unwrap_err();
        assert!(error.to_string().contains("legacy_notes"), "{error}");
    })
    .await
    .unwrap();
}
