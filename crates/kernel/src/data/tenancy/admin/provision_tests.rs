// Lease của lượt dựng khách (`tenancy::lease`): lượt gieo lâu vẫn làm mới lease (xoá hẳn không coi là đã dừng), một lần
// sửa tên chen giữa không làm hỏng lượt dựng, một lúc chỉ một lượt gieo một khách (dựng lần đầu hay gieo lại), lease trả
// khi xong hay lỗi, và khách bị bỏ dở giữa lúc gieo thì lượt dựng dừng ngay.
// Chạy trên cả SQLite và Postgres. Đồng bộ bằng `Notify` và chờ điều kiện, không dựa vào máy chạy nhanh hay chậm.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use autoxide_testkit::TestDatabase;
use tokio::sync::{Notify, Semaphore};
use uuid::Uuid;

use super::{Seeds, TenantAdmin, TenantRow, plane};
use crate::config::{Config, ConfigReader, ConfigSource};
use crate::database::Database;
use crate::db::Queries as _;
use crate::error::Error;
use crate::event::{Actor, Outbox};
use crate::migration::{Migrator, ModuleMigrations};
use crate::tenancy::{
    DatabaseRegistry, MAIN_PLACEMENT, TenancyConfig, TenancyMode, TenantContext, TenantSeed,
    TenantStatus,
};
use crate::time::Timestamp;

// Bộ gieo chậm: báo `started` rồi chờ tới khi test `release` (mỗi lượt gieo lấy một permit; permit cấp trước khi lượt
// gieo kịp chờ vẫn không mất).
// `in_transaction`: thay vào đó giữ một transaction ghi mở trong khoảng đó (trên SQLite giữ kết nối ghi duy nhất).
struct Slow {
    started: Notify,
    runs: AtomicUsize,
    release: Semaphore,
    in_transaction: Option<Duration>,
}

impl Slow {
    fn new() -> Self {
        Slow {
            started: Notify::new(),
            runs: AtomicUsize::new(0),
            release: Semaphore::new(0),
            in_transaction: None,
        }
    }
}

#[async_trait::async_trait]
impl TenantSeed for Slow {
    async fn seed(&self, tenant: &TenantContext) -> Result<(), Error> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.started.notify_one();
        if let Some(takes) = self.in_transaction {
            let tx = tenant.db().begin_write().await?;
            tokio::time::sleep(takes).await;
            tx.commit().await?;
        } else {
            self.release
                .acquire()
                .await
                .map_err(|_| Error::internal("seed released twice"))?
                .forget();
        }
        Ok(())
    }
}

async fn registry(test: &TestDatabase) -> DatabaseRegistry {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    crate::db::register_control_plane(["kernel_tenants", "kernel_placements"]);
    Migrator::new(vec![ModuleMigrations::new("kernel", crate::ops::builtin::migrations())])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    let tenancy = TenancyConfig { mode: TenancyMode::Multi, ..TenancyConfig::default() };
    crate::host::tenancy::registry(database, config.database, tenancy)
}

async fn admin(test: &TestDatabase, seed: &Arc<Slow>) -> (Arc<TenantAdmin>, DatabaseRegistry) {
    let registry = registry(test).await;
    let seeds = Seeds::default();
    let named: Arc<dyn TenantSeed> = seed.clone();
    seeds.fill(vec![("slow", named)], vec!["slow"], vec![]);
    let admin = TenantAdmin::new(registry.clone(), seeds, Outbox::of_kernel())
        .with_provision_renew(Duration::from_millis(100));
    (Arc::new(admin), registry)
}

async fn provisioning(registry: &DatabaseRegistry) -> Uuid {
    let id = Uuid::now_v7();
    let at = Timestamp::now();
    let tx = plane(registry.control()).begin_write().await.unwrap();
    tx.insert(TenantRow {
        id,
        slug: "late".to_owned(),
        name: "Late".to_owned(),
        status: TenantStatus::Provisioning.as_str().to_owned(),
        parent_id: None,
        placement_id: MAIN_PLACEMENT.as_uuid(),
        created_at: at,
        updated_at: at,
        read_only: false,
        path: crate::tenancy::admin::tenant_path(None, id),
    })
    .exec()
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn stamp(registry: &DatabaseRegistry, id: Uuid) -> (String, Timestamp) {
    let row = plane(registry.control())
        .read_latest()
        .find::<TenantRow>()
        .filter(TenantRow::ID.eq(id))
        .one()
        .await
        .unwrap()
        .unwrap();
    (row.status, row.updated_at)
}

// Event `kernel.tenant_created` về khách `id` ở database điều khiển: khách ghi nhận của từng event.
async fn created_events(registry: &DatabaseRegistry, id: Uuid) -> Vec<Uuid> {
    use sea_orm::ConnectionTrait as _;
    use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
    let select = Query::select()
        .column(Alias::new("tenant_id"))
        .from(Alias::new("kernel_events"))
        .and_where(Expr::col(Alias::new("name")).eq("kernel.tenant_created"))
        .and_where(Expr::col(Alias::new("subject")).eq(format!("kernel.tenant:{id}")))
        .to_owned();
    let rows = registry.control().write().query_all(&select).await.unwrap();
    rows.iter().map(|row| row.try_get::<Uuid>("", "tenant_id").unwrap()).collect()
}

// Một lượt tách / gộp dở nhận khách `target` (chỉ dòng của lượt, đủ để lượt dựng thấy).
async fn unfinished_relocation_into(registry: &DatabaseRegistry, target: Uuid) -> Uuid {
    use sea_orm::ConnectionTrait as _;
    use sea_orm::sea_query::{Alias, Query};
    let id = Uuid::now_v7();
    let at = Timestamp::now();
    let insert = Query::insert()
        .into_table(Alias::new("kernel_relocations"))
        .columns(
            [
                "id",
                "kind",
                "state",
                "source_tenant_id",
                "target_tenant_id",
                "options",
                "tables",
                "created_at",
                "updated_at",
            ]
            .map(Alias::new),
        )
        .values_panic([
            id.into(),
            "split".into(),
            "copied".into(),
            Uuid::now_v7().into(),
            target.into(),
            "{}".into(),
            "[]".into(),
            at.into(),
            at.into(),
        ])
        .to_owned();
    registry.control().write().execute(&insert).await.unwrap();
    id
}

// Chờ `work` có trần (lỗi hồi quy làm test đỏ thay vì treo).
async fn within<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(60), work).await.unwrap()
}

// Lease của khách `id`: người giữ và hạn (mili giây theo đồng hồ database).
async fn lease_of(registry: &DatabaseRegistry, id: Uuid) -> (Option<Uuid>, Option<i64>) {
    use sea_orm::ConnectionTrait as _;
    use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
    let select = Query::select()
        .columns([Alias::new("lease_holder"), Alias::new("lease_until")])
        .from(Alias::new("kernel_tenants"))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    let row = registry.control().write().query_one(&select).await.unwrap().unwrap();
    (row.try_get("", "lease_holder").unwrap(), row.try_get("", "lease_until").unwrap())
}

// Chờ tới khi hạn lease của khách `id` muộn hơn `after` (lượt dựng đã làm mới lease ít nhất một lần).
async fn renewed_after(registry: &DatabaseRegistry, id: Uuid, after: i64) -> i64 {
    within(async {
        loop {
            if let (Some(_), Some(until)) = lease_of(registry, id).await
                && until > after
            {
                return until;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
}

// Đồng hồ database (cả hai nhánh của `DatabaseClock`) là mili giây kể từ 1970 theo UTC: gần giờ của máy chạy test.
#[tokio::test]
async fn dong_ho_database_la_mili_giay_utc() {
    use crate::data::tenancy::lease::DatabaseClock as _;
    use sea_orm::ConnectionTrait as _;
    use sea_orm::sea_query::{Alias, Query};
    TestDatabase::run(async |test| {
        let registry = registry(test).await;
        let connection = registry.control().write();
        let clock = connection.get_database_backend().now_millis().unwrap();
        let select = Query::select().expr_as(clock, Alias::new("now")).to_owned();
        let row = connection.query_one(&select).await.unwrap().unwrap();
        let database: i64 = row.try_get("", "now").unwrap();
        let local = Timestamp::now().as_unix_millis();
        assert!((database - local).abs() < 5_000, "{database} vs {local}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn luot_gieo_lau_van_lam_moi_lease() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        let run = tokio::spawn({
            let admin = admin.clone();
            async move { admin.provision(Actor::system(), &id.to_string()).await }
        });
        within(seed.started.notified()).await;
        // Đổi tên khách giữa lúc dựng: lần sửa tên không bị từ chối, và lượt dựng không coi đó là lượt dựng khác.
        let rename = crate::tenancy::TenantChanges {
            name: Some("Renamed".to_owned()),
            ..Default::default()
        };
        admin.update(Actor::system(), id, rename, None).await.unwrap();
        let (_, version) = stamp(&registry, id).await;
        let (_, Some(first)) = lease_of(&registry, id).await else { panic!("lease not held") };
        renewed_after(&registry, id, first).await;
        assert_eq!(stamp(&registry, id).await, ("provisioning".to_owned(), version));
        // Làm mới lease không đổi phiên bản của khách: `If-Match` của phiên bản sau lần sửa tên vẫn khớp.
        let again =
            crate::tenancy::TenantChanges { name: Some("Again".to_owned()), ..Default::default() };
        admin.update(Actor::system(), id, again, Some(version)).await.unwrap();
        seed.release.add_permits(1);
        let tenant = within(run).await.unwrap().unwrap();
        assert_eq!(tenant.status, "active");
        assert_eq!(tenant.name, "Again");
        assert_eq!(lease_of(&registry, id).await, (None, None), "released on activation");
    })
    .await
    .unwrap();
}

// Vài lượt dựng cùng một khách bắt đầu cùng lúc (khách đang dựng, hay đã `active` — gieo lại): đúng một lượt nhận lease
// và gieo, các lượt khác bị từ chối `tenant_provisioning_busy` mà không gieo gì; lượt nhận lease xong thì trả lease.
#[tokio::test]
async fn luot_dung_dong_thoi_chi_mot_luot_gieo() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        for round in ["provisioning", "active"] {
            assert_eq!(stamp(&registry, id).await.0, round);
            let runs = seed.runs.load(Ordering::SeqCst);
            let go = Arc::new(tokio::sync::Barrier::new(4));
            let tasks: Vec<_> = (0..4)
                .map(|_| {
                    let (admin, go) = (admin.clone(), go.clone());
                    tokio::spawn(async move {
                        go.wait().await;
                        admin.provision(Actor::system(), &id.to_string()).await
                    })
                })
                .collect();
            within(seed.started.notified()).await;
            // Lượt thua trả lời ngay, không chờ lượt thắng (đang gieo, chưa được cho xong).
            within(async {
                while tasks.iter().filter(|task| task.is_finished()).count() < 3 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            let (done, mut pending): (Vec<_>, Vec<_>) =
                tasks.into_iter().partition(|task| task.is_finished());
            for task in done {
                let refused = task.await.unwrap().unwrap_err();
                assert_eq!(refused.code(), "tenant_provisioning_busy", "{refused}");
            }
            assert_eq!(pending.len(), 1);
            seed.release.add_permits(1);
            let winner = within(pending.remove(0)).await.unwrap().unwrap();
            assert_eq!(winner.status, "active");
            assert_eq!(seed.runs.load(Ordering::SeqCst), runs + 1, "only the winner seeds");
            assert_eq!(lease_of(&registry, id).await, (None, None), "released when done");
        }
        // Chỉ lượt đổi được `provisioning` → `active` ghi event.
        assert_eq!(created_events(&registry, id).await, [crate::tenancy::DEFAULT_TENANT.as_uuid()]);
    })
    .await
    .unwrap();
}

// Lease đã sang người khác giữa lúc gieo (hết hạn rồi bị nhận — ở đây ghi thẳng người giữ khác): lần làm mới thấy không
// còn là của mình, lượt dựng dừng `tenant_provisioning_lost`, không kích hoạt khách, không trả lease của người kia.
#[tokio::test]
async fn lease_sang_nguoi_khac_thi_luot_dung_dung() {
    TestDatabase::run(async |test| {
        use sea_orm::ConnectionTrait as _;
        use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        let run = tokio::spawn({
            let admin = admin.clone();
            async move { admin.provision(Actor::system(), &id.to_string()).await }
        });
        within(seed.started.notified()).await;
        let other = Uuid::now_v7();
        let update = Query::update()
            .table(Alias::new("kernel_tenants"))
            .value(Alias::new("lease_holder"), other)
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        registry.control().write().execute(&update).await.unwrap();
        let refused = within(run).await.unwrap().unwrap_err();
        assert_eq!(refused.code(), "tenant_provisioning_lost");
        assert_eq!(stamp(&registry, id).await.0, "provisioning");
        assert_eq!(lease_of(&registry, id).await.0, Some(other));
        assert!(created_events(&registry, id).await.is_empty());
    })
    .await
    .unwrap();
}

// Khách bị bỏ dở (xoá hẳn đổi trạng thái) giữa lúc gieo: lần làm mới lease thất bại, lượt dựng dừng ngay (không gieo
// tiếp tới hết) và không kích hoạt khách.
#[tokio::test]
async fn khach_bi_bo_do_giua_luc_gieo_thi_luot_dung_dung_ngay() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        let run = tokio::spawn({
            let admin = admin.clone();
            async move { admin.provision(Actor::system(), &id.to_string()).await }
        });
        within(seed.started.notified()).await;
        let tx = plane(registry.control()).begin_write().await.unwrap();
        tx.update::<TenantRow>()
            .set(TenantRow::STATUS, TenantStatus::Abandoned.as_str().to_owned())
            .filter(TenantRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let refused = tokio::time::timeout(Duration::from_secs(5), run).await.unwrap().unwrap();
        assert_eq!(refused.unwrap_err().code(), "tenant_status_final");
        assert_eq!(stamp(&registry, id).await.0, "abandoned");
        assert_eq!(lease_of(&registry, id).await, (None, None), "released on refusal");
    })
    .await
    .unwrap();
}

// Bộ gieo giữ transaction ghi lâu hơn vài kỳ làm mới lease: lần làm mới chờ kết nối ghi trong khi việc gieo vẫn chạy tiếp
// (không kẹt trên kết nối ghi duy nhất của SQLite), lượt dựng xong bình thường.
#[tokio::test]
async fn lam_moi_dau_khong_ket_khi_gieo_giu_transaction() {
    TestDatabase::run(async |test| {
        let seed =
            Arc::new(Slow { in_transaction: Some(Duration::from_millis(600)), ..Slow::new() });
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        let provisioned = tokio::time::timeout(
            Duration::from_secs(20),
            admin.provision(Actor::system(), &id.to_string()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(provisioned.status, "active");
    })
    .await
    .unwrap();
}

// Gieo lại khách đã `active` (`autoxide tenant provision`): khách bị tạm khoá giữa lúc gieo (chuẩn bị xoá hẳn) thì lần
// kiểm định kỳ dừng việc gieo, không ghi tiếp vào khách sắp xoá.
#[tokio::test]
async fn gieo_lai_khach_active_bi_tam_khoa_thi_dung() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        seed.release.add_permits(1);
        let tenant = within(admin.provision(Actor::system(), &id.to_string())).await.unwrap();
        assert_eq!(tenant.status, "active");
        within(seed.started.notified()).await;
        let run = tokio::spawn({
            let admin = admin.clone();
            async move { admin.provision(Actor::system(), &id.to_string()).await }
        });
        within(seed.started.notified()).await;
        // Để vài kỳ kiểm (100ms) thấy khách còn `active` trước: lần kiểm sau đó vẫn phải thấy lần tạm khoá. Code đúng
        // thì kết quả không phụ thuộc khoảng chờ này.
        tokio::time::sleep(Duration::from_millis(350)).await;
        let suspend = crate::tenancy::TenantChanges {
            status: Some("suspended".to_owned()),
            ..Default::default()
        };
        admin.update(Actor::system(), id, suspend, None).await.unwrap();
        let refused = within(run).await.unwrap().unwrap_err();
        assert_eq!(refused.code(), "tenant_status_locked");
        assert_eq!(stamp(&registry, id).await.0, "suspended");
        assert_eq!(lease_of(&registry, id).await, (None, None), "released on refusal");
    })
    .await
    .unwrap();
}

// `kernel.tenant_created` ghi cùng transaction kích hoạt, ở outbox của khách nền tảng (database điều khiển): đúng một
// event khi khách thành `active`, không event nào khi lượt dựng bị từ chối, gieo lại khách đã `active` không ghi thêm.
#[tokio::test]
async fn event_tao_khach_ghi_mot_lan_cung_lan_kich_hoat() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        seed.release.add_permits(2);
        let tenant = within(admin.provision(Actor::system(), &id.to_string())).await.unwrap();
        assert_eq!(tenant.status, "active");
        let platform = crate::tenancy::DEFAULT_TENANT.as_uuid();
        assert_eq!(created_events(&registry, id).await, [platform]);
        within(admin.provision(Actor::system(), &id.to_string())).await.unwrap();
        assert_eq!(created_events(&registry, id).await, [platform], "a rerun records nothing");
    })
    .await
    .unwrap();
}

// Khách đang dựng trở thành đích của một lượt tách / gộp còn dở giữa lúc gieo (sau lần đọc trạng thái đầu tiên): lần
// kiểm trong transaction ghi (làm mới lease, kích hoạt) thấy lượt đó, lượt dựng dừng, không kích hoạt, không ghi event.
#[tokio::test]
async fn dich_cua_luot_tach_do_khong_bi_kich_hoat() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        let run = tokio::spawn({
            let admin = admin.clone();
            async move { admin.provision(Actor::system(), &id.to_string()).await }
        });
        within(seed.started.notified()).await;
        let relocation = unfinished_relocation_into(&registry, id).await;
        // Gieo xong ngay: lần kiểm trước khi kích hoạt (hay lần làm mới lease chạy trước) phải thấy lượt tách.
        seed.release.add_permits(1);
        let refused = within(run).await.unwrap().unwrap_err();
        assert_eq!(refused.code(), "tenancy.relocation_in_progress");
        assert!(refused.message().contains(&relocation.to_string()), "{refused}");
        assert_eq!(stamp(&registry, id).await.0, "provisioning");
        assert!(created_events(&registry, id).await.is_empty());
        // Gọi lại khi lượt vẫn dở: từ chối trước khi gieo.
        let again = within(admin.provision(Actor::system(), &id.to_string())).await.unwrap_err();
        assert_eq!(again.code(), "tenancy.relocation_in_progress");
        assert_eq!(stamp(&registry, id).await.0, "provisioning");
    })
    .await
    .unwrap();
}

// Ghi thẳng lease của khách `id` (người giữ, hạn theo mili giây).
async fn set_lease(registry: &DatabaseRegistry, id: Uuid, holder: Uuid, until: i64) {
    use sea_orm::ConnectionTrait as _;
    use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
    let update = Query::update()
        .table(Alias::new("kernel_tenants"))
        .value(Alias::new("lease_holder"), holder)
        .value(Alias::new("lease_until"), until)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    registry.control().write().execute(&update).await.unwrap();
}

// Lượt dựng bị huỷ giữa lúc gieo (request quá hạn, job hết giờ: future bị drop): lease được trả ngay, lượt sau chạy
// được liền, không phải chờ lease hết hạn.
#[tokio::test]
async fn luot_dung_bi_huy_giua_chung_tra_lease() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        let run = tokio::spawn({
            let admin = admin.clone();
            async move { admin.provision(Actor::system(), &id.to_string()).await }
        });
        within(seed.started.notified()).await;
        assert!(lease_of(&registry, id).await.0.is_some());
        run.abort();
        assert!(run.await.unwrap_err().is_cancelled());
        within(async {
            while lease_of(&registry, id).await != (None, None) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        seed.release.add_permits(1);
        let tenant = within(admin.provision(Actor::system(), &id.to_string())).await.unwrap();
        assert_eq!(tenant.status, "active");
    })
    .await
    .unwrap();
}

// Lease của lượt khác đã hết hạn theo đồng hồ database (mốc 1970): lượt mới nhận được và dựng xong; lease còn hạn
// (mốc năm 2100) thì không.
#[tokio::test]
async fn lease_het_han_thi_luot_khac_nhan_duoc() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        set_lease(&registry, id, Uuid::now_v7(), 4_102_444_800_000).await;
        let busy = within(admin.provision(Actor::system(), &id.to_string())).await.unwrap_err();
        assert_eq!(busy.code(), "tenant_provisioning_busy");
        assert_eq!(seed.runs.load(Ordering::SeqCst), 0);
        set_lease(&registry, id, Uuid::now_v7(), 0).await;
        seed.release.add_permits(1);
        let tenant = within(admin.provision(Actor::system(), &id.to_string())).await.unwrap();
        assert_eq!(tenant.status, "active");
        assert_eq!(lease_of(&registry, id).await, (None, None));
    })
    .await
    .unwrap();
}
