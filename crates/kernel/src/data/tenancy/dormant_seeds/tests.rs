// Gieo bù dữ liệu khởi đầu cho khách tạo lúc module tắt (bước 70 P9). Chạy trên cả SQLite và Postgres.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_testkit::TestDatabase;
use sea_orm::EntityTrait;
use uuid::Uuid;

use super::{mark, row, run};
use crate::config::{Config, ConfigReader, ConfigSource};
use crate::database::Database;
use crate::error::Error;
use crate::migration::{Migrator, ModuleMigrations};
use crate::tenancy::TenantId;
use crate::tenancy::admin::{Seeds, TenantRow, plane};
use crate::tenancy::{
    DatabaseRegistry, MAIN_PLACEMENT, TenancyConfig, TenancyMode, TenantContext, TenantSeed,
};
use crate::time::Timestamp;

const LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

// Bộ gieo đếm số lần gieo mỗi khách; `slow` làm mỗi lượt chậm (để hai lượt chạy chồng nhau); `fail` báo lỗi.
#[derive(Default)]
struct Counting {
    calls: Mutex<HashMap<Uuid, u32>>,
    slow: AtomicBool,
    fail: AtomicBool,
}

impl Counting {
    fn calls(&self, tenant: Uuid) -> u32 {
        self.calls.lock().unwrap().get(&tenant).copied().unwrap_or(0)
    }
}

#[async_trait::async_trait]
impl TenantSeed for Counting {
    async fn seed(&self, tenant: &TenantContext) -> Result<(), Error> {
        if self.slow.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::internal("seed failed"));
        }
        *self.calls.lock().unwrap().entry(tenant.id().as_uuid()).or_default() += 1;
        Ok(())
    }
}

async fn registry(test: &TestDatabase) -> DatabaseRegistry {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    // Sổ khách là bảng control-plane của kernel (trong app thật do `Modules` đăng ký từ manifest của `kernel`).
    crate::db::register_control_plane(["kernel_tenants"]);
    Migrator::new(vec![ModuleMigrations::new("kernel", crate::ops::builtin::migrations())])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    let tenancy = TenancyConfig { mode: TenancyMode::Multi, ..TenancyConfig::default() };
    crate::host::tenancy::registry(database, config.database, tenancy)
}

// Tiến trình có `seedy` đang bật (bộ gieo `seed`), `plain` bật mà không có bộ gieo, `off` đang tắt.
fn seeds(seed: &Arc<Counting>) -> Seeds {
    let seeds = Seeds::default();
    let named: Arc<dyn TenantSeed> = seed.clone();
    seeds.fill(vec![("seedy", named)], Vec::new(), vec!["seedy", "plain"], vec!["off"]);
    seeds
}

async fn add_tenant(registry: &DatabaseRegistry, slug: &str, status: &str) -> Uuid {
    let id = Uuid::now_v7();
    let at = Timestamp::now();
    let plane = plane(registry.control());
    let tx = plane.begin_write().await.unwrap();
    tx.insert(TenantRow {
        id,
        slug: slug.to_owned(),
        name: slug.to_owned(),
        status: status.to_owned(),
        parent_id: None,
        placement_id: MAIN_PLACEMENT.as_uuid(),
        created_at: at,
        updated_at: at,
        read_only: false,
        data_residency: None,
    })
    .exec()
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn set_status(registry: &DatabaseRegistry, id: Uuid, status: &str) {
    let plane = plane(registry.control());
    let tx = plane.begin_write().await.unwrap();
    tx.update::<TenantRow>()
        .set(TenantRow::STATUS, status.to_owned())
        .filter(TenantRow::ID.eq(id))
        .exec()
        .await
        .unwrap();
    tx.commit().await.unwrap();
    registry.invalidate(crate::tenancy::TenantId::from_uuid(id));
}

async fn rows(registry: &DatabaseRegistry) -> Vec<row::Model> {
    row::Entity::find().all(registry.control().write()).await.unwrap()
}

// Tiến trình có `seedy` tắt tạo khách `slug`: đánh dấu trước khi gieo.
async fn provisioned_while_off(registry: &DatabaseRegistry, slug: &str, status: &str) -> Uuid {
    let id = add_tenant(registry, slug, status).await;
    mark(registry, &["seedy", "plain", "other"], TenantId::from_uuid(id)).await.unwrap();
    id
}

async fn left(registry: &DatabaseRegistry) -> Vec<(String, Uuid)> {
    let mut left: Vec<_> =
        rows(registry).await.into_iter().map(|row| (row.module, row.tenant_id)).collect();
    left.sort();
    left
}

#[tokio::test]
async fn khach_tao_luc_module_tat_duoc_gieo_khi_bat_lai_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let registry = registry(test).await;
        let seed = Arc::new(Counting::default());
        let seeds = seeds(&seed);
        let before = add_tenant(&registry, "before", "active").await;
        let fresh = provisioned_while_off(&registry, "fresh", "active").await;
        let gone = provisioned_while_off(&registry, "gone", "deleted").await;
        // Chạy lại bước tạo khách: không thêm dòng.
        mark(&registry, &["seedy"], TenantId::from_uuid(fresh)).await.unwrap();
        assert_eq!(rows(&registry).await.len(), 6);

        let outcome = run(&registry, &seeds, LIMIT).await.unwrap();
        assert_eq!(outcome.seeded, vec![("seedy", fresh)]);
        assert_eq!((seed.calls(fresh), seed.calls(before), seed.calls(gone)), (1, 0, 0));
        // `seedy` xong, khách đã xoá bỏ dòng, `plain` bật không có bộ gieo cũng xong; `other` (tiến trình này
        // không biết) ở lại.
        let mut expected = vec![("other".to_owned(), fresh), ("other".to_owned(), gone)];
        expected.sort();
        assert_eq!(left(&registry).await, expected);

        // Chạy lại: không gieo thêm.
        run(&registry, &seeds, LIMIT).await.unwrap();
        assert_eq!(seed.calls(fresh), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_chua_san_sang_hay_loi_giu_dong_de_thu_lai() {
    TestDatabase::run(async |test| {
        let registry = registry(test).await;
        let seed = Arc::new(Counting::default());
        let seeds = seeds(&seed);
        // Đang tạo, tạm khoá (sắp bị xoá?), bảo trì (đang tách / gộp), đang dời: không ghi gì vào khách đó.
        let mut waiting = Vec::new();
        for status in ["provisioning", "suspended", "maintenance", "moving"] {
            waiting.push(provisioned_while_off(&registry, status, status).await);
        }
        let outcome = run(&registry, &seeds, LIMIT).await.unwrap();
        assert!(outcome.seeded.is_empty());
        assert_eq!(outcome.waiting, 4);
        for tenant in &waiting {
            assert_eq!(seed.calls(*tenant), 0);
        }
        assert!(rows(&registry).await.iter().all(|row| row.claimed_by.is_none()));

        // Bộ gieo lỗi: báo lỗi, giữ dòng.
        set_status(&registry, waiting[0], "active").await;
        seed.fail.store(true, Ordering::SeqCst);
        assert!(run(&registry, &seeds, LIMIT).await.is_err());
        assert_eq!(seed.calls(waiting[0]), 0);
        assert!(
            rows(&registry)
                .await
                .iter()
                .any(|row| row.tenant_id == waiting[0] && row.module == "seedy")
        );

        seed.fail.store(false, Ordering::SeqCst);
        for tenant in &waiting {
            set_status(&registry, *tenant, "active").await;
        }
        run(&registry, &seeds, LIMIT).await.unwrap();
        for tenant in &waiting {
            assert_eq!(seed.calls(*tenant), 1);
        }
        assert!(rows(&registry).await.iter().all(|row| row.module == "other"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_luot_dong_thoi_khong_gieo_hai_lan() {
    TestDatabase::run(async |test| {
        let registry = registry(test).await;
        let seed = Arc::new(Counting::default());
        seed.slow.store(true, Ordering::SeqCst);
        let mut tenants = Vec::new();
        for index in 0..3 {
            tenants.push(provisioned_while_off(&registry, &format!("t{index}"), "active").await);
        }
        // Hai worker (hai `Seeds` riêng, cùng bộ gieo) chạy cùng lúc.
        let (first, second) = (seeds(&seed), seeds(&seed));
        let (a, b) = tokio::join!(run(&registry, &first, LIMIT), run(&registry, &second, LIMIT));
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.seeded.len() + b.seeded.len(), 3, "{a:?} {b:?}");
        for tenant in &tenants {
            assert_eq!(seed.calls(*tenant), 1);
        }
        assert!(rows(&registry).await.iter().all(|row| row.module == "other"));
    })
    .await
    .unwrap();
}

// Lượt gieo không được dài quá thời hạn của một request (lệnh dời / tách khách bắt đầu ngay sau lần đọc trạng thái
// chỉ chờ chừng đó trước khi chép): quá hạn thì bỏ dở — bộ gieo không ghi gì sau hạn — báo lỗi, giữ dòng (đã trả
// lease) cho lượt sau; lượt sau trong hạn thì gieo đúng một lần.
#[tokio::test]
async fn luot_gieo_qua_thoi_han_request_thi_bo_do_va_giu_dong() {
    TestDatabase::run(async |test| {
        let registry = registry(test).await;
        let seed = Arc::new(Counting::default());
        let seeds = seeds(&seed);
        let tenant = provisioned_while_off(&registry, "slow", "active").await;
        seed.slow.store(true, Ordering::SeqCst);
        let short = std::time::Duration::from_millis(20);
        assert!(run(&registry, &seeds, short).await.is_err());
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(seed.calls(tenant), 0, "nothing written after the limit");
        let kept = rows(&registry).await;
        assert!(
            kept.iter().any(|row| row.tenant_id == tenant && row.claimed_by.is_none()),
            "{kept:?}"
        );

        run(&registry, &seeds, LIMIT).await.unwrap();
        assert_eq!(seed.calls(tenant), 1);
    })
    .await
    .unwrap();
}
