// Lease của lượt dựng khách: lượt gieo lâu vẫn làm mới dấu `updated_at` (xoá hẳn không coi là đã dừng), một lần sửa tên
// hay một lượt dựng khác chen giữa không làm hỏng lượt dựng, và khách bị bỏ dở giữa lúc gieo thì lượt dựng dừng ngay.
// Chạy trên cả SQLite và Postgres. Đồng bộ bằng `Notify` và chờ điều kiện, không dựa vào máy chạy nhanh hay chậm.

use std::sync::Arc;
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
    release: Semaphore,
    in_transaction: Option<Duration>,
}

impl Slow {
    fn new() -> Self {
        Slow { started: Notify::new(), release: Semaphore::new(0), in_transaction: None }
    }
}

#[async_trait::async_trait]
impl TenantSeed for Slow {
    async fn seed(&self, tenant: &TenantContext) -> Result<(), Error> {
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

// Chờ tới khi dấu `updated_at` của khách `id` mới hơn `after` (lượt dựng đã làm mới lease ít nhất một lần).
async fn renewed_after(
    registry: &DatabaseRegistry,
    id: Uuid,
    after: Timestamp,
) -> (String, Timestamp) {
    within(async {
        loop {
            let (status, at) = stamp(registry, id).await;
            if at > after {
                return (status, at);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
}

#[tokio::test]
async fn luot_gieo_lau_van_lam_moi_dau() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        let run = tokio::spawn({
            let admin = admin.clone();
            async move { admin.provision(Actor::system(), &id.to_string()).await }
        });
        within(seed.started.notified()).await;
        // Đổi tên khách giữa lúc dựng (cũng đổi `updated_at`, có thể đua với lần làm mới dấu): lần sửa tên không bị
        // từ chối, và lượt dựng không coi đó là lượt dựng khác chen vào.
        let rename = crate::tenancy::TenantChanges {
            name: Some("Renamed".to_owned()),
            ..Default::default()
        };
        admin.update(Actor::system(), id, rename, None).await.unwrap();
        let (_, first) = stamp(&registry, id).await;
        let (status, _) = renewed_after(&registry, id, first).await;
        assert_eq!(status, "provisioning");
        // Kèm `If-Match` của dấu cũ: phiên bản đã đổi (lease vừa làm mới) thì từ chối.
        let stale =
            crate::tenancy::TenantChanges { name: Some("Stale".to_owned()), ..Default::default() };
        let refused = admin.update(Actor::system(), id, stale, Some(first)).await.unwrap_err();
        assert_eq!(refused.code(), "precondition_failed");
        seed.release.add_permits(1);
        let tenant = within(run).await.unwrap().unwrap();
        assert_eq!(tenant.status, "active");
        assert_eq!(tenant.name, "Renamed");
    })
    .await
    .unwrap();
}

// Hai lượt dựng cùng một khách chạy chồng nhau (lượt sau bắt đầu khi lượt trước còn gieo và đang làm mới dấu): cả hai
// xong, khách `active`.
#[tokio::test]
async fn hai_luot_dung_chong_nhau_deu_xong() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow::new());
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        let spawn = || {
            let admin = admin.clone();
            tokio::spawn(async move { admin.provision(Actor::system(), &id.to_string()).await })
        };
        let first = spawn();
        within(seed.started.notified()).await;
        let (_, at) = stamp(&registry, id).await;
        renewed_after(&registry, id, at).await;
        let second = spawn();
        within(seed.started.notified()).await;
        let (_, at) = stamp(&registry, id).await;
        renewed_after(&registry, id, at).await;
        seed.release.add_permits(2);
        assert_eq!(within(first).await.unwrap().unwrap().status, "active");
        assert_eq!(within(second).await.unwrap().unwrap().status, "active");
        assert_eq!(stamp(&registry, id).await.0, "active");
        // Chỉ lượt đổi được `provisioning` → `active` ghi event, cùng transaction đó.
        assert_eq!(created_events(&registry, id).await, [crate::tenancy::DEFAULT_TENANT.as_uuid()]);
    })
    .await
    .unwrap();
}
// Khách bị bỏ dở (xoá hẳn đổi trạng thái) giữa lúc gieo: lần làm mới dấu thất bại, lượt dựng dừng ngay (không gieo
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
    })
    .await
    .unwrap();
}

// Bộ gieo giữ transaction ghi lâu hơn vài kỳ làm mới dấu: lần làm mới chờ kết nối ghi trong khi việc gieo vẫn chạy tiếp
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
// kiểm trong transaction ghi (làm mới dấu, kích hoạt) thấy lượt đó, lượt dựng dừng, không kích hoạt, không ghi event.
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
        // Gieo xong ngay: lần kiểm trước khi kích hoạt (hay lần làm mới dấu chạy trước) phải thấy lượt tách.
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
