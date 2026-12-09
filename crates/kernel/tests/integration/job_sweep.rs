//! G20: job của cả database quét mọi khách bằng `JobContext::sweep_all_tenants`, chỉ với lý do chính module của job
//! khai trong `Manifest::cross_tenant`. Chạy qua worker thật (worker dựng sổ lý do từ manifest), trên SQLite và
//! Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::{TestDatabase, all_tenants, register_tenant_tables};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

/// Lý do module `sweeps` khai.
const DECLARED: CrossTenant =
    CrossTenant::new("sweeps.expire", "Expire old items of every tenant.");
/// Lý do module `sweeps` KHÔNG khai (đúng tiền tố, chỉ là chưa khai).
const UNDECLARED: CrossTenant = CrossTenant::new("sweeps.other", "Not declared.");
/// Lý do module `reports` khai: job của `sweeps` không được mượn.
const FOREIGN: CrossTenant = CrossTenant::new("reports.sweep", "Another module's reason.");

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_sweep_item", scope = tenant)]
struct Item {
    id: Uuid,
    tenant_id: TenantKey,
}

/// Job quét với lý do `reason`; mỗi lần chạy ghi số dòng thấy được, hay lỗi.
struct Sweeper {
    reason: CrossTenant,
    seen: Arc<Mutex<Vec<Result<i64, String>>>>,
}

#[async_trait::async_trait]
impl JobHandler for Sweeper {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let outcome = match job.sweep_all_tenants(&self.reason) {
            Ok(sweep) => Ok(sweep.read().find::<Item>().count().await?),
            Err(error) => Err(error.to_string()),
        };
        self.seen.lock().unwrap().push(outcome);
        Ok(())
    }
}

#[derive(Serialize)]
struct Declared {}

impl Job for Declared {
    const KIND: &'static str = "sweeps.declared";
}

#[derive(Serialize)]
struct Undeclared {}

impl Job for Undeclared {
    const KIND: &'static str = "sweeps.undeclared";
}

#[derive(Serialize)]
struct Foreign {}

impl Job for Foreign {
    const KIND: &'static str = "sweeps.foreign";
}

struct Sweeps {
    seen: Arc<Mutex<Vec<Result<i64, String>>>>,
}

impl Module for Sweeps {
    fn manifest(&self) -> Manifest {
        Manifest::new("sweeps", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_jobs",
                    |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            "sweeps",
                            &[autoxide_kernel::migration::HelperTable::Jobs],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "sweeps",
                            &[autoxide_kernel::migration::HelperTable::Jobs],
                        );
                    },
                )]
            })
            .cross_tenant([DECLARED])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        for (kind, reason) in
            [(Declared::KIND, DECLARED), (Undeclared::KIND, UNDECLARED), (Foreign::KIND, FOREIGN)]
        {
            let sweeper = Sweeper { reason, seen: self.seen.clone() };
            context.job(JobRegistration::new(kind, Arc::new(sweeper)))?;
        }
        Ok(())
    }
}

/// Module khác, khai lý do của riêng nó (`FOREIGN`).
struct Reports;

impl Module for Reports {
    fn manifest(&self) -> Manifest {
        Manifest::new("reports", "").cross_tenant([FOREIGN])
    }
}

type Seen = Arc<Mutex<Vec<Result<i64, String>>>>;

/// Database đã migrate, module `sweeps` đã chạy, và một dòng của mỗi khách A, B.
async fn setup(test: &TestDatabase) -> (Database, Modules, Seen) {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    let seen = Seen::default();
    let mut modules =
        Modules::new(vec![Box::new(Sweeps { seen: seen.clone() }), Box::new(Reports)]).unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    register_tenant_tables(&["kernel_t_sweep_item"]);
    let write = all_tenants(&database).begin_write().await.unwrap();
    write
        .sql("CREATE TABLE kernel_t_sweep_item (id uuid PRIMARY KEY, tenant_id uuid NOT NULL)")
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
    for tenant in [tenant(&database, 0xA), tenant(&database, 0xB)] {
        let write = tenant.db().begin_write().await.unwrap();
        write
            .insert(Item { id: Uuid::now_v7(), tenant_id: TenantKey::new(tenant.id()) })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
    }
    (database, modules, seen)
}

fn tenant(database: &Database, n: u128) -> TenantContext {
    TenantContext::new(
        TenantId::from_uuid(Uuid::from_u128(n)),
        format!("t{n}"),
        format!("Tenant {n}"),
        TenantStatus::Active,
        MAIN_PLACEMENT,
        database.clone(),
    )
}

/// Xếp một job của cả database.
async fn enqueue_database<J: Job>(database: &Database, job: &J) {
    let write = all_tenants(database).begin_write().await.unwrap();
    JobQueue::new("sweeps").enqueue_database(&write, job, EnqueueOptions::default()).await.unwrap();
    write.commit().await.unwrap();
}

/// Chạy hết job đang chờ, trả điều các job thấy.
async fn run(modules: &Modules, seen: &Seen) -> Vec<Result<i64, String>> {
    let worker = modules.worker(4).unwrap();
    assert_eq!(worker.run_once().await.unwrap(), 1);
    std::mem::take(&mut *seen.lock().unwrap())
}

#[tokio::test]
async fn job_khai_ly_do_quet_duoc_moi_khach() {
    TestDatabase::run(async |test| {
        let (database, modules, seen) = setup(test).await;
        enqueue_database(&database, &Declared {}).await;
        assert_eq!(run(&modules, &seen).await, [Ok(2)], "thấy dòng của cả khách A và B");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_dung_ly_do_khong_khai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (database, modules, seen) = setup(test).await;
        for job in [Undeclared::KIND, Foreign::KIND] {
            match job {
                Undeclared::KIND => enqueue_database(&database, &Undeclared {}).await,
                _ => enqueue_database(&database, &Foreign {}).await,
            }
            let outcome = run(&modules, &seen).await;
            let [Err(message)] = outcome.as_slice() else { panic!("{job}: {outcome:?}") };
            assert!(message.contains("does not declare"), "{job}: {message}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_cua_mot_khach_khong_quet_duoc_moi_khach() {
    TestDatabase::run(async |test| {
        let (database, modules, seen) = setup(test).await;
        // Khách mặc định: worker tìm khách của job trong sổ khách.
        let tenant = TenantContext::default_on(database.clone());
        let write = tenant.db().begin_write().await.unwrap();
        JobQueue::new("sweeps")
            .enqueue(&write, &tenant, &Declared {}, EnqueueOptions::default())
            .await
            .unwrap();
        write.commit().await.unwrap();
        let outcome = run(&modules, &seen).await;
        let [Err(message)] = outcome.as_slice() else { panic!("{outcome:?}") };
        assert!(message.contains("of one tenant cannot sweep"), "{message}");
    })
    .await
    .unwrap();
}

/// Ngữ cảnh job dựng cho test không nhận lý do nào cho tới khi nạp manifest của chính module (`declared_by`), như
/// worker: test của module quên khai lý do thì đỏ, như lúc chạy thật.
#[tokio::test]
async fn ngu_canh_test_chi_nhan_ly_do_cua_manifest_cung_module() {
    TestDatabase::run(async |test| {
        let (database, _modules, seen) = setup(test).await;
        let job = || JobContext::for_database(database.clone(), Declared::KIND, Value::Null, 1);
        assert!(job().sweep_all_tenants(&DECLARED).is_err(), "chưa nạp manifest");
        let own = Sweeps { seen }.manifest();
        let declared = job().declared_by(&own);
        let sweep = declared.sweep_all_tenants(&DECLARED).unwrap();
        assert_eq!(sweep.read().find::<Item>().count().await.unwrap(), 2);
        assert!(job().declared_by(&own).sweep_all_tenants(&UNDECLARED).is_err());
        let other = Reports.manifest();
        assert!(
            job().declared_by(&other).sweep_all_tenants(&FOREIGN).is_err(),
            "manifest của module khác"
        );
        let one = JobContext::for_tenant(tenant(&database, 0xA), Declared::KIND, Value::Null, 1);
        assert!(one.declared_by(&own).sweep_all_tenants(&DECLARED).is_err(), "job của một khách");
    })
    .await
    .unwrap();
}
