//! `traceparent` đi từ request sang job và event (bước 71 G7): việc xếp job / ghi event trong một span đang theo
//! dõi lưu trace của span đó; lần chạy job, lượt giao event nối span con vào cùng trace. Module chưa có cột
//! `traceparent` vẫn chạy như cũ, chỉ không nối trace. Chạy trên database gate đang chọn (SQLite hay Postgres).

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::migration::{HelperTable, helper_tables};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::tenancy::migration::adopt;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::SdkTracerProvider;
use serde::Serialize;
use tracing::Instrument as _;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;
use tracing_subscriber::layer::SubscriberExt as _;

/// Trace id của "request" trong các bài test.
const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

/// Bật theo dõi span cho thread này như binary làm khi có collector (không gửi đi đâu): bộ đọc / ghi
/// `traceparent` theo chuẩn W3C và lớp nối span `tracing` với OpenTelemetry. Test chạy trên runtime một thread,
/// nên mọi task worker / dispatcher sinh ra cũng thấy bộ ghi này.
///
/// Qua `thread_subscriber` (không `set_default` trần): chạy chung với test khác, `tracing` có thể nhớ "không ai nghe"
/// cho span của job / event (hỏi thread của test khác) và span đó tắt luôn ở đây — test đỏ ngẫu nhiên.
fn traced() -> tracing::subscriber::DefaultGuard {
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    let provider = SdkTracerProvider::builder().build();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
    autoxide_testkit::thread_subscriber(subscriber)
}

/// Span của một request đến mang `traceparent` của bên gọi.
fn request_span() -> tracing::Span {
    // Đọc như lớp HTTP của kernel đọc request đến: bằng bộ đọc toàn tiến trình.
    let carrier: HashMap<String, String> =
        [("traceparent".to_owned(), format!("00-{TRACE_ID}-00f067aa0ba902b7-01"))].into();
    let remote =
        opentelemetry::global::get_text_map_propagator(|propagator| propagator.extract(&carrier));
    let span = tracing::info_span!("request");
    span.set_parent(remote).unwrap();
    span
}

/// `traceparent` của span đang chạy (cái một lời gọi ra ngoài sẽ mang).
fn current_traceparent() -> String {
    let mut carrier: HashMap<String, String> = HashMap::new();
    let context = tracing::Span::current().context();
    opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.inject_context(&context, &mut carrier);
    });
    carrier.remove("traceparent").unwrap()
}

#[derive(Serialize)]
struct Ping;

impl Job for Ping {
    const KIND: &'static str = "traced.ping";
}

impl Event for Ping {
    const NAME: &'static str = "traced.pinged";
}

#[derive(Serialize)]
struct PlainPing;

impl Job for PlainPing {
    const KIND: &'static str = "plain.ping";
}

impl Event for PlainPing {
    const NAME: &'static str = "plain.pinged";
}

/// Ghi `traceparent` của span đang chạy ở mỗi lần chạy job / nhận event.
#[derive(Default)]
struct Seen(Mutex<Vec<String>>);

#[async_trait::async_trait]
impl JobHandler for Seen {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        self.0.lock().unwrap().push(current_traceparent());
        Ok(())
    }
}

#[async_trait::async_trait]
impl EventHandler for Seen {
    async fn handle(&self, _event: &Delivered) -> Result<(), Error> {
        self.0.lock().unwrap().push(current_traceparent());
        Ok(())
    }
}

/// Một module có bảng job và bảng event; `with_trace` thì có thêm cột `traceparent`.
struct Emitter {
    name: &'static str,
    with_trace: bool,
    jobs: Arc<Seen>,
    events: Arc<Seen>,
    outbox: Arc<Mutex<Option<Outbox>>>,
}

impl Module for Emitter {
    fn manifest(&self) -> Manifest {
        let (name, with_trace) = (self.name, self.with_trace);
        Manifest::new(name, "")
            .migrations(move || {
                if with_trace {
                    // Chuỗi của module mới: có sẵn bước thêm `traceparent` cho cả hai bảng.
                    return helper_tables(name, &[HelperTable::Events, HelperTable::Jobs]);
                }
                // Module cũ, chưa thêm `telemetry::trace_context_migration`.
                vec![
                    autoxide_kernel::event::outbox_migration("m0001_events", name),
                    autoxide_kernel::event::outbox_actor_migration("m0002_actor", name),
                    adopt("m0003_tenancy", vec![autoxide_kernel::event::tenant_table(name)]),
                    autoxide_kernel::event::outbox_access_migration("m0004_access", name),
                    autoxide_kernel::job::jobs_migration("m0005_jobs", name),
                    adopt("m0006_tenancy", vec![autoxide_kernel::job::tenant_table(name)]),
                ]
            })
            .events({
                let name = if self.with_trace { Ping::NAME } else { PlainPing::NAME };
                vec![EventInfo::new(name, "A ping.")]
            })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.outbox.lock().unwrap() = Some(context.kernel::<autoxide_kernel::event::Outbox>()?);
        for subscription in {
            let name = if self.with_trace { Ping::NAME } else { PlainPing::NAME };
            vec![Subscription::new(name, self.events.clone())]
        } {
            context.subscribe(subscription)?;
        }
        for job in {
            let kind = if self.with_trace { "traced.ping" } else { "plain.ping" };
            vec![JobRegistration::new(kind, self.jobs.clone())]
        } {
            context.job(job)?;
        }
        Ok(())
    }
}

struct Setup {
    module: &'static str,
    database: Database,
    modules: Modules,
    outbox: Outbox,
    jobs: Arc<Seen>,
    events: Arc<Seen>,
}

async fn setup(test: &TestDatabase, name: &'static str, with_trace: bool) -> Setup {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    let (jobs, events) = (Arc::new(Seen::default()), Arc::new(Seen::default()));
    let slot = Arc::new(Mutex::new(None));
    let module = Emitter {
        name,
        with_trace,
        jobs: jobs.clone(),
        events: events.clone(),
        outbox: slot.clone(),
    };
    let mut modules = Modules::new(vec![Box::new(module)]).unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    // Như `serve`: sau migration, kernel đọc schema thật để biết bảng nào có cột `traceparent`.
    modules.check_records(&database).await.unwrap();
    modules.start(&database).unwrap();
    let outbox = slot.lock().unwrap().clone().unwrap();
    Setup { module: name, database, modules, outbox, jobs, events }
}

/// Trong span của request: xếp một job và ghi một event, cùng một transaction.
async fn work_in_request<J: Job + Event>(setup: &Setup, payload: &J) {
    async {
        let tenant = TenantContext::default_on(setup.database.clone());
        let transaction =
            autoxide_testkit::all_tenants(&setup.database).begin_write().await.unwrap();
        let queue = JobQueue::new(setup.module);
        queue.enqueue(&transaction, &tenant, payload, EnqueueOptions::default()).await.unwrap();
        setup.outbox.record(&transaction, &tenant, Actor::system(), None, payload).await.unwrap();
        transaction.commit().await.unwrap();
    }
    .instrument(request_span())
    .await;
}

/// Chạy hết job và event đang chờ, NGOÀI span của request (như worker và dispatcher của tiến trình).
async fn run_background(setup: &Setup) {
    let worker = setup.modules.worker(4).unwrap();
    assert_eq!(worker.run_once().await.unwrap(), 1);
    let dispatcher = setup.modules.dispatcher().unwrap();
    assert_eq!(dispatcher.run_once().await.unwrap(), 1);
}

#[tokio::test]
async fn job_va_event_noi_vao_trace_cua_request() {
    let _traced = traced();
    TestDatabase::run(async |test| {
        let setup = setup(test, "traced", true).await;
        work_in_request(&setup, &Ping).await;

        // Cột có giá trị: trace của request, cha là span của request (không phải của bên gọi).
        let stored = sea_orm::ConnectionTrait::query_one_raw(
            setup.database.read(),
            autoxide_kernel::database::statement(
                setup.database.read().get_database_backend(),
                "SELECT traceparent FROM traced_jobs",
                [],
            ),
        )
        .await
        .unwrap()
        .unwrap()
        .try_get::<Option<String>>("", "traceparent")
        .unwrap()
        .unwrap();
        assert!(stored.starts_with(&format!("00-{TRACE_ID}-")), "{stored}");
        assert!(!stored.contains("00f067aa0ba902b7"), "{stored}");

        run_background(&setup).await;

        // Span của lần chạy job và của lượt giao event nằm trong trace của request.
        for seen in [&setup.jobs, &setup.events] {
            let seen = seen.0.lock().unwrap().clone();
            assert_eq!(seen.len(), 1);
            assert!(seen[0].starts_with(&format!("00-{TRACE_ID}-")), "{seen:?}");
            // Là span con mới, không phải span của request đã lưu.
            assert_ne!(seen[0], stored);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn module_chua_co_cot_traceparent_van_chay() {
    let _traced = traced();
    TestDatabase::run(async |test| {
        let setup = setup(test, "plain", false).await;
        work_in_request(&setup, &PlainPing).await;

        run_background(&setup).await;

        // Job và event vẫn chạy đủ; span của chúng bắt đầu trace mới (không có gì để nối).
        for seen in [&setup.jobs, &setup.events] {
            let seen = seen.0.lock().unwrap().clone();
            assert_eq!(seen.len(), 1);
            assert!(!seen[0].contains(TRACE_ID), "{seen:?}");
        }
    })
    .await
    .unwrap();
}
