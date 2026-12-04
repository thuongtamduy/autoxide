// Gieo bù dữ liệu khởi đầu cho khách tạo lúc module tắt (bước 70 P9). Chạy trên cả SQLite và Postgres.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_testkit::TestDatabase;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use sea_orm::{ConnectionTrait as _, EntityTrait};
use uuid::Uuid;

use super::{SEED_TENANT, SeedTenant, SeedTenantRunner, mark, row, run};
use crate::config::{Config, ConfigReader, ConfigSource};
use crate::database::Database;
use crate::error::Error;
use crate::job::{JobContext, JobHandler, JobQueue};
use crate::migration::{Migrator, ModuleMigrations};
use crate::tenancy::TenantId;
use crate::tenancy::admin::{Seeds, TenantRow, plane};
use crate::tenancy::{
    DatabaseRegistry, MAIN_PLACEMENT, TenancyConfig, TenancyMode, TenantContext, TenantSeed,
};
use crate::time::Timestamp;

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

// Số job `kernel.seed_dormant_tenant` đang nằm trong hàng đợi của khách.
async fn queued_jobs(registry: &DatabaseRegistry, tenant: Uuid) -> i64 {
    let select = Query::select()
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new("kernel_jobs"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
        .and_where(Expr::col(Alias::new("kind")).eq(SEED_TENANT))
        .to_owned();
    let row = registry.control().write().query_one(&select).await.unwrap().unwrap();
    row.try_get("", "n").unwrap()
}

// Chạy job gieo của khách `tenant` cho `module`, như worker.
async fn run_job(
    registry: &DatabaseRegistry,
    seeds: &Seeds,
    tenant: Uuid,
    module: &str,
) -> Result<(), Error> {
    let tenant = registry.tenant(TenantId::from_uuid(tenant)).await?;
    let payload = serde_json::to_value(SeedTenant { module: module.to_owned() }).unwrap();
    let job = JobContext::for_tenant(tenant, SEED_TENANT, payload, 1);
    SeedTenantRunner { registry: registry.clone(), seeds: seeds.clone() }.run(&job).await
}

fn jobs() -> JobQueue {
    JobQueue::new("kernel")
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

        // Lượt quét chỉ xếp job cho khách đang hoạt động; chưa gieo gì, dòng còn nguyên cho tới khi job xong.
        let outcome = run(&registry, &seeds, &jobs()).await.unwrap();
        assert_eq!(outcome.queued, vec![("seedy", fresh)]);
        assert_eq!((seed.calls(fresh), seed.calls(before), seed.calls(gone)), (0, 0, 0));
        assert_eq!(queued_jobs(&registry, fresh).await, 1);
        assert!(left(&registry).await.contains(&("seedy".to_owned(), fresh)));

        run_job(&registry, &seeds, fresh, "seedy").await.unwrap();
        assert_eq!((seed.calls(fresh), seed.calls(before), seed.calls(gone)), (1, 0, 0));
        // `seedy` xong, khách đã xoá bỏ dòng, `plain` bật không có bộ gieo cũng xong; `other` (tiến trình này
        // không biết) ở lại.
        let mut expected = vec![("other".to_owned(), fresh), ("other".to_owned(), gone)];
        expected.sort();
        assert_eq!(left(&registry).await, expected);

        // Chạy lại job (worker chết sau khi gieo, trước khi ghi xong): không gieo thêm.
        run_job(&registry, &seeds, fresh, "seedy").await.unwrap();
        run(&registry, &seeds, &jobs()).await.unwrap();
        assert_eq!(seed.calls(fresh), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_chua_san_sang_giu_dong_va_loi_gieo_chay_lai_job() {
    TestDatabase::run(async |test| {
        let registry = registry(test).await;
        let seed = Arc::new(Counting::default());
        let seeds = seeds(&seed);
        // Đang tạo, tạm khoá (sắp bị xoá?), bảo trì (đang tách / gộp), đang dời: không ghi gì vào khách đó.
        let mut waiting = Vec::new();
        for status in ["provisioning", "suspended", "maintenance", "moving"] {
            waiting.push(provisioned_while_off(&registry, status, status).await);
        }
        let outcome = run(&registry, &seeds, &jobs()).await.unwrap();
        assert!(outcome.queued.is_empty());
        assert_eq!(outcome.waiting, 4);
        for tenant in &waiting {
            assert_eq!((seed.calls(*tenant), queued_jobs(&registry, *tenant).await), (0, 0));
        }

        // Job đã xếp mà khách thôi hoạt động (bị tạm khoá trước khi job chạy): job kết thúc mà không ghi, dòng ở lại.
        set_status(&registry, waiting[0], "active").await;
        run(&registry, &seeds, &jobs()).await.unwrap();
        assert_eq!(queued_jobs(&registry, waiting[0]).await, 1);
        set_status(&registry, waiting[0], "suspended").await;
        run_job(&registry, &seeds, waiting[0], "seedy").await.unwrap();
        assert_eq!(seed.calls(waiting[0]), 0);
        assert!(left(&registry).await.contains(&("seedy".to_owned(), waiting[0])));

        // Bộ gieo lỗi: job báo lỗi (worker chạy lại sau backoff), giữ dòng.
        set_status(&registry, waiting[0], "active").await;
        seed.fail.store(true, Ordering::SeqCst);
        assert!(run_job(&registry, &seeds, waiting[0], "seedy").await.is_err());
        assert_eq!(seed.calls(waiting[0]), 0);
        assert!(left(&registry).await.contains(&("seedy".to_owned(), waiting[0])));

        seed.fail.store(false, Ordering::SeqCst);
        run_job(&registry, &seeds, waiting[0], "seedy").await.unwrap();
        assert_eq!(seed.calls(waiting[0]), 1);
        assert!(!left(&registry).await.contains(&("seedy".to_owned(), waiting[0])));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_luot_quet_dong_thoi_chi_xep_mot_job_moi_khach() {
    TestDatabase::run(async |test| {
        let registry = registry(test).await;
        let seed = Arc::new(Counting::default());
        let mut tenants = Vec::new();
        for index in 0..3 {
            tenants.push(provisioned_while_off(&registry, &format!("t{index}"), "active").await);
        }
        // Hai worker (hai `Seeds` riêng, cùng bộ gieo) quét cùng lúc, rồi quét thêm lượt nữa.
        let (first, second) = (seeds(&seed), seeds(&seed));
        let queue = jobs();
        let (a, b) = tokio::join!(run(&registry, &first, &queue), run(&registry, &second, &queue));
        a.unwrap();
        b.unwrap();
        run(&registry, &first, &jobs()).await.unwrap();
        for tenant in &tenants {
            assert_eq!(queued_jobs(&registry, *tenant).await, 1);
        }
    })
    .await
    .unwrap();
}

// Hai job của cùng khách và module chạy chồng nhau (job cũ hết hạn giữ nhưng chưa dừng): bộ gieo chạy lại được, hai
// lượt đều xong, dòng bị xoá, không lỗi.
#[tokio::test]
async fn hai_job_chay_chong_van_xong_va_xoa_dong() {
    TestDatabase::run(async |test| {
        let registry = registry(test).await;
        let seed = Arc::new(Counting::default());
        seed.slow.store(true, Ordering::SeqCst);
        let seeds = seeds(&seed);
        let tenant = provisioned_while_off(&registry, "overlap", "active").await;
        let (a, b) = tokio::join!(
            run_job(&registry, &seeds, tenant, "seedy"),
            run_job(&registry, &seeds, tenant, "seedy")
        );
        a.unwrap();
        b.unwrap();
        assert!(seed.calls(tenant) >= 1);
        assert!(!left(&registry).await.contains(&("seedy".to_owned(), tenant)));
    })
    .await
    .unwrap();
}

// Job gặp tiến trình không có bộ gieo của module (worker bản cũ): kết thúc không ghi, dòng ở lại; lượt quét trong
// cùng giờ không xếp thêm job (job đang nằm đó), và không đếm là "vừa xếp".
#[tokio::test]
async fn tien_trinh_khong_co_bo_gieo_de_nguyen_dong_va_quet_lai_khong_xep_chong() {
    TestDatabase::run(async |test| {
        let registry = registry(test).await;
        let seed = Arc::new(Counting::default());
        let seeds = seeds(&seed);
        let tenant = provisioned_while_off(&registry, "stale", "active").await;
        let first = run(&registry, &seeds, &jobs()).await.unwrap();
        assert_eq!(first.queued, vec![("seedy", tenant)]);
        let second = run(&registry, &seeds, &jobs()).await.unwrap();
        assert!(second.queued.is_empty(), "{second:?}");
        assert_eq!(queued_jobs(&registry, tenant).await, 1);

        let without = Seeds::default();
        without.fill(Vec::new(), Vec::new(), Vec::new(), vec!["seedy"]);
        run_job(&registry, &without, tenant, "seedy").await.unwrap();
        assert_eq!(seed.calls(tenant), 0);
        assert!(left(&registry).await.contains(&("seedy".to_owned(), tenant)));
        run_job(&registry, &seeds, tenant, "seedy").await.unwrap();
        assert_eq!(seed.calls(tenant), 1);
    })
    .await
    .unwrap();
}
