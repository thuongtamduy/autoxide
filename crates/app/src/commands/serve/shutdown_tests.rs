//! Tắt máy chủ đầu-cuối qua `run_server`: lệnh có `Idempotency-Key` mà client đã ngắt vẫn chạy tiếp trong task tách
//! ra; máy chủ chờ nó chạy xong (đọc được database) và lưu kết quả rồi mới đóng database.

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_kernel::unstable::idempotency::{Begin, IdempotencyStore, StoredResponse};
use autoxide_kernel::unstable::tenancy::TenantHint;
use autoxide_testkit::{MemoryIdempotencyStore, TestDatabase};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::Notify;

use super::{prepare, run_server};
use crate::settings;

// Handler báo đã bắt đầu, rồi chờ test cho chạy tiếp.
static STARTED: Notify = Notify::const_new();
static RELEASE: Notify = Notify::const_new();

/// Wait until the test lets the command go on, then count the request log rows of the tenant.
#[autoxide_kernel::http::endpoint(
    post,
    path = "/",
    signed_in,
    responses((status = 200, description = "Number of rows.", body = Data<i64>))
)]
async fn slow(tenant: TenantContext, _principal: Principal) -> Result<Data<i64>, Error> {
    STARTED.notify_one();
    RELEASE.notified().await;
    // Database còn mở: câu đọc chạy được (đóng rồi thì lỗi, kết quả lưu là 500).
    let rows = tenant
        .db()
        .read()
        .sql("SELECT COUNT(*) FROM kernel_request_log WHERE tenant_id = :tenant")
        .all::<(i64,)>()
        .await?;
    Ok(Data { data: rows.first().map_or(0, |row| row.0) })
}

/// Nơi lưu idempotency trong bộ nhớ, ghi lại mã trạng thái của mỗi kết quả lưu.
#[derive(Default)]
struct Recorder {
    inner: MemoryIdempotencyStore,
    completed: Mutex<Vec<u16>>,
}

#[async_trait::async_trait]
impl IdempotencyStore for Recorder {
    async fn begin(
        &self,
        tenant: &TenantContext,
        scope: &str,
        key: &str,
        fingerprint: &str,
        locked_until: Timestamp,
    ) -> Result<Begin, Error> {
        self.inner.begin(tenant, scope, key, fingerprint, locked_until).await
    }

    async fn complete(
        &self,
        tenant: &TenantContext,
        id: uuid::Uuid,
        response: StoredResponse,
    ) -> Result<bool, Error> {
        self.completed.lock().unwrap().push(response.status);
        self.inner.complete(tenant, id, response).await
    }

    async fn abandon(&self, tenant: &TenantContext, id: uuid::Uuid) -> Result<bool, Error> {
        self.inner.abandon(tenant, id).await
    }
}

/// Mọi token là cùng một người dùng không có quyền gì (route chỉ cần đăng nhập).
struct AnyToken;

#[async_trait::async_trait]
impl Authenticator for AnyToken {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        _: &TenantHint,
    ) -> Result<Principal, Error> {
        match authorization {
            Some(value) if value.starts_with("Bearer ") => {
                Ok(Principal::new(uuid::Uuid::from_u128(1), Vec::<String>::new()))
            }
            _ => Err(Error::unauthenticated("auth.invalid_token", "The token is not valid.")),
        }
    }
}

struct Slow(Arc<Recorder>);

impl Module for Slow {
    fn manifest(&self) -> Manifest {
        Manifest::new("slow", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn IdempotencyStore>(self.0.clone())?;
        context.provide::<dyn Authenticator>(Arc::new(AnyToken))?;
        context.routes(autoxide_kernel::routes![slow])
    }
}

#[tokio::test]
async fn tat_may_cho_lenh_tach_ra_luu_xong_roi_moi_dong_database() {
    TestDatabase::run(async |database| {
        let recorder = Arc::new(Recorder::default());
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", database.url()),
            ("AUTOXIDE_HTTP_ADDRESS", "127.0.0.1:0"),
        ]);
        let settings =
            settings::read_with(&source, vec![Box::new(Slow(recorder.clone()))]).unwrap();
        autoxide_testkit::prepare_from_template(
            &settings.config.database,
            &settings.modules.migrator().unwrap(),
        )
        .await;
        let db = Database::connect(&settings.config.database).await.unwrap();
        settings.modules.migrator().unwrap().up(&db).await.unwrap();
        db.close().await.unwrap();

        let (runtime, listeners) = prepare(settings).await.unwrap();
        let address = listeners.api.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let mut server = tokio::spawn(run_server(runtime, listeners, async {
            let _ = stopped.await;
        }));

        // Gửi lệnh ghi có `Idempotency-Key`, chờ handler bắt đầu, rồi ngắt kết nối giữa chừng.
        let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
        let request = "POST /api/v1/slow HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer t\r\n\
                       Idempotency-Key: k-1\r\nContent-Length: 0\r\n\r\n";
        client.write_all(request.as_bytes()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), STARTED.notified()).await.unwrap();
        drop(client);

        // Bắt đầu tắt: máy chủ ngừng nhận kết nối nhưng còn chờ lệnh đang chạy, chưa đóng database.
        stop.send(()).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut server).await.is_err(),
            "máy chủ không được dừng khi lệnh tách ra còn chạy"
        );
        assert!(recorder.completed.lock().unwrap().is_empty());

        RELEASE.notify_one();
        let outcome = tokio::time::timeout(Duration::from_secs(10), server).await.unwrap();
        assert_eq!(outcome.unwrap(), Ok(()));
        // Lệnh chạy xong trên database còn mở và kết quả được lưu trước khi đóng.
        assert_eq!(*recorder.completed.lock().unwrap(), vec![200]);
    })
    .await
    .unwrap();
}

mod job_treo {
    //! Tắt máy khi một job nền còn chạy quá `AUTOXIDE_HTTP_SHUTDOWN_SECONDS` (rà core K4): máy chủ không chờ job mãi
    //! (job hẹn giờ tới vài giờ, orchestrator SIGKILL trước khi database đóng và log được đẩy đi) — hết hạn thì dừng
    //! việc nền, đóng database, trả về. Job bị dừng giữa chừng hết lease ngay (worker khác chạy lại nó luôn, không
    //! chờ 5 phút); lần chạy dở vẫn tính như khi máy chết, nên job bị cắt mọi lần vẫn vào dead-letter queue.

    use std::sync::Arc;
    use std::time::Duration;

    use autoxide_kernel::database::Database;
    use autoxide_kernel::error::Error;
    use autoxide_kernel::job::{
        EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
    };
    use autoxide_kernel::module::{Manifest, Module, StartContext};
    use autoxide_kernel::tenancy::TenantContext;
    use autoxide_kernel::unstable::config::ConfigSource;
    use autoxide_kernel::unstable::db::SqlQueries as _;
    use autoxide_testkit::TestDatabase;
    use tokio::sync::Notify;

    use super::super::{prepare, run_server};
    use crate::settings;

    #[derive(serde::Serialize)]
    struct Stuck;

    impl Job for Stuck {
        const KIND: &'static str = "stuck.run";
    }

    struct Forever(Arc<Notify>);

    #[async_trait::async_trait]
    impl JobHandler for Forever {
        async fn run(&self, _: &JobContext) -> Result<(), Error> {
            self.0.notify_one();
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Ok(())
        }
    }

    struct StuckModule(Arc<Notify>);

    impl Module for StuckModule {
        fn manifest(&self) -> Manifest {
            Manifest::new("stuck", "").migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_jobs",
                    |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            "stuck",
                            &[autoxide_kernel::migration::HelperTable::Jobs],
                        );
                    },
                    |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            "stuck",
                            &[autoxide_kernel::migration::HelperTable::Jobs],
                        );
                    },
                )]
            })
        }

        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            context.job(JobRegistration::new("stuck.run", Arc::new(Forever(self.0.clone()))))
        }
    }

    #[tokio::test]
    async fn tat_may_khong_cho_job_treo_qua_han() {
        TestDatabase::run(async |database| {
            let started = Arc::new(Notify::new());
            let source = ConfigSource::from_pairs([
                ("DATABASE_URL", database.url()),
                ("AUTOXIDE_HTTP_ADDRESS", "127.0.0.1:0"),
                ("AUTOXIDE_HTTP_SHUTDOWN_SECONDS", "1"),
            ]);
            let settings =
                settings::read_with(&source, vec![Box::new(StuckModule(started.clone()))]).unwrap();
            autoxide_testkit::prepare_from_template(
                &settings.config.database,
                &settings.modules.migrator().unwrap(),
            )
            .await;
            let config = settings.config.database.clone();
            let db = Database::connect(&config).await.unwrap();
            settings.modules.migrator().unwrap().up(&db).await.unwrap();
            let tenant = TenantContext::default_on(db.clone());
            let write = tenant.db().begin_write().await.unwrap();
            JobQueue::new("stuck")
                .enqueue(&write, &tenant, &Stuck, EnqueueOptions::default())
                .await
                .unwrap();
            write.commit().await.unwrap();
            db.close().await.unwrap();

            let (runtime, listeners) = prepare(settings).await.unwrap();
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            let server = tokio::spawn(run_server(runtime, listeners, async {
                let _ = stopped.await;
            }));
            tokio::time::timeout(Duration::from_secs(30), started.notified())
                .await
                .expect("the job starts");
            stop.send(()).unwrap();
            let outcome = tokio::time::timeout(Duration::from_secs(15), server)
                .await
                .expect("the server stops without waiting for the stuck job");
            assert_eq!(outcome.unwrap(), Ok(()));

            // Job bị dừng đã hết lease (tới hạn chạy lại ngay); lần chạy dở vẫn tính.
            let db = Database::connect(&config).await.unwrap();
            let rows = TenantContext::default_on(db.clone())
                .db()
                .read_latest()
                .sql(
                    "SELECT attempts FROM stuck_jobs WHERE tenant_id = :tenant \
                     AND claimed_until <= :now AND completed_at IS NULL AND failed_at IS NULL",
                )
                .bind("now", autoxide_kernel::time::Timestamp::now())
                .all::<(i32,)>()
                .await
                .unwrap();
            assert_eq!(rows, [(1,)]);
            db.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
