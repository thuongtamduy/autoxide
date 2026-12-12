//! Health checks: two endpoints for operations systems (Docker, Kubernetes, load
//! balancers) to ask about the process's condition.
//!
//! - `/health/live` - whether the process is alive. Touches nothing else: if
//!   it can answer, it is alive. On failure the operations system RESTARTS the process.
//! - `/health/ready` - whether it can serve requests: the database must answer. On failure
//!   the operations system STOPS SENDING requests to it (but does not restart it).
//!
//! On shutdown there is a "drain" period (`AUTOXIDE_HTTP_DRAIN_SECONDS`, [`Draining`]): the process keeps
//! serving normally but `/health/ready` returns 503, so the load balancer has time to stop sending new
//! requests before the process stops accepting connections - a deploy drops no requests.
//!
//! The two endpoints are outside `/api/v1` because they are not part of the business contract and
//! do not change with the API version.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::extract::State;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::database::Database;
use crate::error::Error;
use crate::response::{Data, Problem};

/// The checker is called continuously, every few seconds: one query must not hang longer than this.
const READY_TIMEOUT: Duration = Duration::from_secs(2);
/// The result of the database query is reused for this long: a public endpoint, not rate limited, and
/// each query takes SQLite's single write connection - a caller hammering it must not slow down
/// real writes.
const READY_CACHE: Duration = Duration::from_secs(1);

/// The "process is shutting down" flag: set once, never cleared. Copies share one flag (`Arc`), so
/// where the stop signal is received sets the flag and the health check route sees it immediately.
#[derive(Debug, Clone, Default)]
pub struct Draining(Arc<AtomicBool>);

impl Draining {
    /// Starts draining: from now on `/health/ready` returns 503 `shutting_down`.
    pub fn start(&self) {
        // `Relaxed` đủ: cờ đứng một mình, không kèm dữ liệu nào khác phải thấy cùng lúc.
        self.0.store(true, Ordering::Relaxed);
    }

    /// Whether draining has started.
    pub fn is_draining(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// The database, with its most recent query (time of query, whether it answered).
#[derive(Clone)]
struct Readiness {
    database: Database,
    draining: Draining,
    // Mutex của tokio: giữ qua `.await` của lần hỏi, nên nhiều request cùng lúc chỉ hỏi database
    // một lần, các request kia chờ rồi dùng lại kết quả.
    last: Arc<tokio::sync::Mutex<Option<Checked>>>,
}

/// One database query: the time of the query, and the error (if any).
type Checked = (Instant, Result<(), String>);

/// Health of the service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct Health {
    /// Always `ok`; a service that is not healthy answers with an error instead.
    #[schema(example = "ok")]
    pub status: String,
}

impl Health {
    fn ok() -> Data<Health> {
        Data { data: Health { status: "ok".to_owned() } }
    }
}

/// The two health check routes, mounted at the root (outside `/api/v1`). `draining` is the flag set by
/// whatever runs the server on receiving the stop signal; tests and commands that do not serve HTTP pass
/// `Draining::default()`.
pub fn health_routes(database: Database, draining: Draining) -> super::Routes {
    let readiness = Readiness { database, draining, last: Arc::default() };
    super::Routes::from_router(
        OpenApiRouter::new().routes(routes!(live)).routes(routes!(ready)).with_state(readiness),
    )
}

/// Liveness probe: is the process running?
///
/// Never touches the database. Restart the process when this fails.
#[utoipa::path(
    get,
    path = "/health/live",
    extensions(("x-public" = json!(true))),
    tag = "health",
    operation_id = "health_live",
    responses((status = 200, description = "The process is running.", body = Data<Health>))
)]
async fn live() -> Data<Health> {
    Health::ok()
}

/// How often the read replica is asked (see [`watch_read_replica`]).
const REPLICA_INTERVAL: Duration = Duration::from_secs(5);

/// Starts a background task that asks the read replica (when there is one) every few seconds and records the answer:
/// gauge `database_read_replica_up` (1 or 0), and one log line when it changes. Runs until `draining` starts.
///
/// Outside the request path on purpose: `/health/ready` never waits for the replica, so a replica that hangs (answers
/// nothing, not even an error) cannot make the probes time out and take every instance out of rotation. Does nothing
/// without a replica or outside a Tokio runtime.
pub fn watch_read_replica(database: Database, draining: Draining) {
    if !database.has_read_replica() {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    runtime.spawn(async move {
        let mut was_up = true;
        let mut ticks = tokio::time::interval(REPLICA_INTERVAL);
        // Một lần hỏi chậm không được kéo theo một loạt lần hỏi dồn lại.
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        while !draining.is_draining() {
            ticks.tick().await;
            if let Some(up) = observe_replica(&database, READY_TIMEOUT, &mut was_up).await {
                metrics::gauge!("database_read_replica_up").set(if up { 1.0 } else { 0.0 });
            }
        }
    });
}

/// One question to the replica (public for tests only): `None` without a replica, else whether it answered within `timeout`. Logs when the
/// answer differs from `was_up` (and updates it).
pub async fn observe_replica(
    database: &Database,
    timeout: Duration,
    was_up: &mut bool,
) -> Option<bool> {
    let answer = tokio::time::timeout(timeout, database.ping_read_replica())
        .await
        .unwrap_or_else(|_| Some(Err(Error::internal("read replica ping timed out"))))?;
    let up = answer.is_ok();
    if std::mem::replace(was_up, up) != up {
        match answer {
            Ok(()) => tracing::info!("the read replica answers again"),
            Err(error) => tracing::warn!(
                error = %error,
                "the read replica does not answer: reads on it fail until it is back; readiness only follows the main database"
            ),
        }
    }
    Some(up)
}

/// Readiness probe: can the service handle requests?
///
/// Checks that the main database answers (a separate read replica is not part of it; see the metric `database_read_replica_up`). Stop sending traffic when this fails. While the process
/// is shutting down (`AUTOXIDE_HTTP_DRAIN_SECONDS`), it fails even though requests are still
/// handled, so load balancers move traffic away before the server stops accepting connections.
#[utoipa::path(
    get,
    path = "/health/ready",
    extensions(("x-public" = json!(true))),
    tag = "health",
    operation_id = "health_ready",
    responses(
        (status = 200, description = "Ready to handle requests.", body = Data<Health>),
        (status = 503, description = "Not ready: code `not_ready` when the database does not answer, `shutting_down` while the process is shutting down.", body = Problem),
    )
)]
async fn ready(State(readiness): State<Readiness>) -> Result<Data<Health>, Error> {
    // Đang tắt thì trả lời ngay, không hỏi database: kết quả không đổi được nữa.
    if readiness.draining.is_draining() {
        return Err(Error::unavailable(
            "shutting_down",
            "The service is shutting down: send requests to another instance.",
        ));
    }
    let mut last = readiness.last.lock().await;
    let fresh = last.as_ref().filter(|(at, _)| at.elapsed() < READY_CACHE).map(|(_, ok)| ok);
    let outcome = match fresh {
        Some(outcome) => outcome.clone(),
        None => {
            let outcome = match tokio::time::timeout(READY_TIMEOUT, readiness.database.ping()).await
            {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(error.to_string()),
                Err(_) => Err("database ping timed out".to_owned()),
            };
            *last = Some((Instant::now(), outcome.clone()));
            outcome
        }
    };
    drop(last);
    match outcome {
        Ok(()) => Ok(Health::ok()),
        // Nguyên nhân gốc gắn vào lỗi để vào log; client chỉ thấy câu chung.
        Err(cause) => Err(Error::unavailable(
            "not_ready",
            "The service cannot handle requests right now: the database is not answering.",
        )
        .with_source(cause)),
    }
}
