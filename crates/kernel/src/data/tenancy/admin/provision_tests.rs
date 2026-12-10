// Lease của lượt dựng khách: lượt gieo lâu vẫn làm mới dấu `updated_at` (xoá hẳn không coi là đã dừng), và khách bị
// bỏ dở giữa lúc gieo thì lượt dựng dừng ngay. Chạy trên cả SQLite và Postgres.

use std::sync::Arc;
use std::time::Duration;

use autoxide_testkit::TestDatabase;
use tokio::sync::Notify;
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

/// Bộ gieo chậm: báo `started` rồi ngủ `takes`.
struct Slow {
    started: Notify,
    takes: Duration,
}

#[async_trait::async_trait]
impl TenantSeed for Slow {
    async fn seed(&self, _tenant: &TenantContext) -> Result<(), Error> {
        self.started.notify_one();
        tokio::time::sleep(self.takes).await;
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

#[tokio::test]
async fn luot_gieo_lau_van_lam_moi_dau() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow { started: Notify::new(), takes: Duration::from_millis(900) });
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        let run = tokio::spawn({
            let admin = admin.clone();
            async move { admin.provision(Actor::system(), &id.to_string()).await }
        });
        seed.started.notified().await;
        let (_, first) = stamp(&registry, id).await;
        tokio::time::sleep(Duration::from_millis(450)).await;
        let (status, later) = stamp(&registry, id).await;
        assert_eq!(status, "provisioning");
        assert!(later > first, "the stamp is renewed while seeding: {first} → {later}");
        let tenant = run.await.unwrap().unwrap();
        assert_eq!(tenant.status, "active");
    })
    .await
    .unwrap();
}

/// Khách bị bỏ dở (xoá hẳn đổi trạng thái) giữa lúc gieo: lần làm mới dấu thất bại, lượt dựng dừng ngay (không gieo
/// tiếp tới hết) và không kích hoạt khách.
#[tokio::test]
async fn khach_bi_bo_do_giua_luc_gieo_thi_luot_dung_dung_ngay() {
    TestDatabase::run(async |test| {
        let seed = Arc::new(Slow { started: Notify::new(), takes: Duration::from_secs(30) });
        let (admin, registry) = admin(test, &seed).await;
        let id = provisioning(&registry).await;
        let run = tokio::spawn({
            let admin = admin.clone();
            async move { admin.provision(Actor::system(), &id.to_string()).await }
        });
        seed.started.notified().await;
        let tx = plane(registry.control()).begin_write().await.unwrap();
        tx.update::<TenantRow>()
            .set(TenantRow::STATUS, TenantStatus::Abandoned.as_str().to_owned())
            .filter(TenantRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let refused = tokio::time::timeout(Duration::from_secs(5), run).await.unwrap().unwrap();
        assert_eq!(refused.unwrap_err().code(), "tenant_status_locked");
        assert_eq!(stamp(&registry, id).await.0, "abandoned");
    })
    .await
    .unwrap();
}
