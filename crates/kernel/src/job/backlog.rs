//! Backlog measurements: pending jobs, the age of the longest-waiting due job, jobs in the
//! dead-letter queue, undelivered events and the age of the oldest event, database connections in use / idle
//! — per module. Cumulative counters (`jobs_failed_total`…) do not show that a queue is STUCK;
//! these gauges do.
//!
//! Two parts kept separate so they can be tested on both databases without touching the process's metrics
//! recorder: [`backlog`] only reads the database and returns a [`BacklogSnapshot`]; [`publish`] only sets
//! gauges. [`BacklogMonitor`] runs both periodically in the process that runs jobs (role `worker` / `all`).
//!
//! Labels: `database` (always [`MAIN`]), `module` (registered modules: a small fixed set), `pool`, `state`. NO per-tenant
//! label: per-tenant lookup goes through logs, traces and the CLI (the code rule on metric labels).

use crate::time::Timestamp;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Func, Order, Query};
use std::time::Duration;

use crate::config::DatabaseBackend;

use crate::database::Database;
use crate::error::Error;
use crate::tenancy::DatabaseRegistry;

/// The name of the installation's database in the `database` label, the backlog and the backups.
pub(crate) const MAIN: &str = "main";

/// The backlog of the database.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BacklogSnapshot {
    /// The database's name: `main`.
    pub database: String,
    pub modules: Vec<ModuleBacklog>,
    pub pools: Vec<PoolUsage>,
}

/// The backlog of one module. A module without a job table (or event table) has the
/// corresponding numbers as 0.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModuleBacklog {
    pub module: &'static str,
    /// Jobs not yet done and not in the dead-letter queue (including scheduled jobs not yet due).
    pub jobs_pending: u64,
    /// Age (seconds) of the longest-waiting DUE job: `now - run_at`; 0 when there is none. A job scheduled
    /// for the future does not count - it is not waiting on anyone yet.
    pub jobs_oldest_pending_seconds: u64,
    /// Jobs in the dead-letter queue (`failed_at` has a value).
    pub jobs_dead: u64,
    /// Events not yet delivered and not permanently failed, plus per-subscriber retries of this module's events
    /// still waiting.
    pub events_pending: u64,
    /// Age (seconds) of the oldest undelivered event (`now - occurred_at`) or waiting retry (`now - created_at`);
    /// 0 when there is none.
    pub events_oldest_pending_seconds: u64,
    /// Permanently failed events (`failed_at` has a value), plus per-subscriber retries of this module's events
    /// in the dead-letter queue.
    pub events_dead: u64,
}

/// The connections of one pool.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PoolUsage {
    /// `read` hay `write`.
    pub pool: &'static str,
    pub in_use: u32,
    pub idle: u32,
    pub max: u32,
}

/// Reads the backlog of `database`: the job tables of `job_modules`, the event tables of
/// `event_modules`, and the two pools. Uses only the READ connection (SQLite has only one write connection).
pub async fn backlog(
    database: &Database,
    job_modules: &[&'static str],
    event_modules: &[&'static str],
    now: Timestamp,
) -> Result<BacklogSnapshot, Error> {
    let mut names: Vec<&'static str> = job_modules.iter().chain(event_modules).copied().collect();
    names.sort_unstable();
    names.dedup();
    let mut modules = Vec::with_capacity(names.len());
    for module in names {
        let mut found = ModuleBacklog { module, ..ModuleBacklog::default() };
        if job_modules.contains(&module) {
            let table = super::table_name(module);
            let open = Condition::all()
                .add(Expr::col(Alias::new("completed_at")).is_null())
                .add(Expr::col(Alias::new("failed_at")).is_null());
            found.jobs_pending = count(database, &table, open.clone()).await?;
            let due = open.add(Expr::col(Alias::new("run_at")).lte(now));
            found.jobs_oldest_pending_seconds =
                oldest(database, &table, "run_at", due, now).await?;
            found.jobs_dead =
                count(database, &table, Expr::col(Alias::new("failed_at")).is_not_null().into())
                    .await?;
        }
        if event_modules.contains(&module) {
            let table = crate::event::table_name(module);
            let open = Condition::all()
                .add(Expr::col(Alias::new("delivered_at")).is_null())
                .add(Expr::col(Alias::new("failed_at")).is_null());
            found.events_pending = count(database, &table, open.clone()).await?;
            found.events_oldest_pending_seconds =
                oldest(database, &table, "occurred_at", open, now).await?;
            found.events_dead =
                count(database, &table, Expr::col(Alias::new("failed_at")).is_not_null().into())
                    .await?;
            // Bên nhận còn phải nhận lại: mỗi dòng thử lại là một lần giao còn chờ,
            // hay đã vào dead-letter, của event do module này phát.
            let retries = crate::event::deliveries::TABLE;
            let open = crate::event::deliveries::open_condition(module);
            let waiting = open.clone().add(Expr::col(Alias::new("failed_at")).is_null());
            found.events_pending += count(database, retries, waiting.clone()).await?;
            let oldest_retry = oldest(database, retries, "created_at", waiting, now).await?;
            found.events_oldest_pending_seconds =
                std::cmp::max(found.events_oldest_pending_seconds, oldest_retry);
            found.events_dead += count(
                database,
                retries,
                open.add(Expr::col(Alias::new("failed_at")).is_not_null()),
            )
            .await?;
        }
        modules.push(found);
    }
    Ok(BacklogSnapshot { database: MAIN.to_owned(), modules, pools: pools(database) })
}

/// Number of rows of `table` satisfying `condition`.
async fn count(database: &Database, table: &str, condition: Condition) -> Result<u64, Error> {
    let select = Query::select()
        .expr_as(Func::count(Expr::col(Alias::new("id"))), Alias::new("n"))
        .from(Alias::new(table))
        .cond_where(condition)
        .to_owned();
    let row = database.read().query_one(&select).await?;
    let n: i64 = match row {
        Some(row) => row.try_get("", "n")?,
        None => 0,
    };
    Ok(u64::try_from(n).unwrap_or(0))
}

/// Age (seconds, up to `now`) of the row with the smallest `column` among the rows satisfying `condition`; 0
/// when there are no rows. Takes the first row in order instead of `MIN(...)`: the return type of an aggregate
/// over a time column differs between SQLite (text) and Postgres, whereas reading a column is like
/// everywhere else.
async fn oldest(
    database: &Database,
    table: &str,
    column: &str,
    condition: Condition,
    now: Timestamp,
) -> Result<u64, Error> {
    let select = Query::select()
        .column(Alias::new(column))
        .from(Alias::new(table))
        .cond_where(condition)
        .order_by(Alias::new(column), Order::Asc)
        .limit(1)
        .to_owned();
    let Some(row) = database.read().query_one(&select).await? else {
        return Ok(0);
    };
    let at: Timestamp = row.try_get("", column)?;
    Ok(u64::try_from((now - at).as_secs()).unwrap_or(0))
}

/// The connections of the two pools. Read straight from sqlx's pool (no database query).
fn pools(database: &Database) -> Vec<PoolUsage> {
    [("read", database.read()), ("write", database.write())]
        .into_iter()
        .map(|(pool, connection)| {
            let (size, idle, max) = match database.backend() {
                DatabaseBackend::Sqlite => {
                    let p = connection.get_sqlite_connection_pool();
                    (p.size(), p.num_idle(), p.options().get_max_connections())
                }
                DatabaseBackend::Postgres => {
                    let p = connection.get_postgres_connection_pool();
                    (p.size(), p.num_idle(), p.options().get_max_connections())
                }
            };
            let idle = std::cmp::min(u32::try_from(idle).unwrap_or(u32::MAX), size);
            PoolUsage { pool, in_use: size - idle, idle, max }
        })
        .collect()
}

/// Sets the gauges from `snapshot`.
#[allow(clippy::cast_precision_loss)] // Gauge là f64; số đếm không bao giờ tới 2^53.
pub(crate) fn publish(snapshot: &BacklogSnapshot) {
    let BacklogSnapshot { database, modules, pools } = snapshot;
    for found in modules {
        let labels = [("database", database.to_owned()), ("module", found.module.to_owned())];
        metrics::gauge!("jobs_pending", &labels).set(found.jobs_pending as f64);
        metrics::gauge!("jobs_oldest_pending_seconds", &labels)
            .set(found.jobs_oldest_pending_seconds as f64);
        metrics::gauge!("jobs_dead", &labels).set(found.jobs_dead as f64);
        metrics::gauge!("events_pending", &labels).set(found.events_pending as f64);
        metrics::gauge!("events_oldest_pending_seconds", &labels)
            .set(found.events_oldest_pending_seconds as f64);
        metrics::gauge!("events_dead", &labels).set(found.events_dead as f64);
    }
    for pool in pools {
        let base = [("database", database.to_owned()), ("pool", pool.pool.to_owned())];
        for (state, value) in [("in_use", pool.in_use), ("idle", pool.idle)] {
            let labels = [base[0].clone(), base[1].clone(), ("state", state.to_owned())];
            metrics::gauge!("database_connections", &labels).set(f64::from(value));
        }
        metrics::gauge!("database_connections_max", &base).set(f64::from(pool.max));
    }
}

/// Periodically updates the backlog gauges. Built with
/// `Modules::backlog_monitor`; runs in a process with role `worker` or `all`.
pub struct BacklogMonitor {
    databases: DatabaseRegistry,
    job_modules: Vec<&'static str>,
    event_modules: Vec<&'static str>,
    every: Duration,
}

impl BacklogMonitor {
    pub(crate) fn new(
        databases: DatabaseRegistry,
        job_modules: Vec<&'static str>,
        event_modules: Vec<&'static str>,
    ) -> Self {
        BacklogMonitor { databases, job_modules, event_modules, every: Duration::from_secs(30) }
    }

    /// Update interval (`AUTOXIDE_METRICS_BACKLOG_SECONDS`).
    pub fn every(mut self, every: Duration) -> Self {
        self.every = every.max(Duration::from_secs(1));
        self
    }

    /// One round: reads the backlog.
    pub async fn collect(&self) -> Result<BacklogSnapshot, Error> {
        let database = self.databases.control();
        backlog(database, &self.job_modules, &self.event_modules, Timestamp::now()).await
    }

    /// Runs until `shutdown` completes: each interval one [`collect`](Self::collect) round and then
    /// `publish`.
    pub async fn run(self, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        let mut ticks = tokio::time::interval(self.every);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = &mut shutdown => return,
                _ = ticks.tick() => {}
            }
            match self.collect().await {
                Ok(snapshot) => publish(&snapshot),
                Err(error) => tracing::warn!(%error, "could not read the queue backlog"),
            }
        }
    }
}

/// Modules that have a job table and an event table, for [`status`] (REST, MCP). `Modules` fills it in after
/// every module has started; empty before that. Cheap to `Clone` (a reference-counted pointer).
#[derive(Clone, Default)]
pub(crate) struct BacklogModules(std::sync::Arc<std::sync::OnceLock<ModuleLists>>);

type ModuleLists = (Vec<&'static str>, Vec<&'static str>);

impl BacklogModules {
    pub(crate) fn fill(&self, jobs: Vec<&'static str>, events: Vec<&'static str>) {
        let _ = self.0.set((jobs, events));
    }

    /// Modules with a job queue; empty before every module started.
    pub(crate) fn job_modules(&self) -> Option<&[&'static str]> {
        self.0.get().map(|(jobs, _)| jobs.as_slice())
    }

    fn get(&self) -> Result<&ModuleLists, Error> {
        self.0.get().ok_or_else(|| Error::internal("the backlog is read before modules started"))
    }
}

/// The backlog, with the latest good backup - for
/// `GET /api/v1/kernel/ops/backlog` and the MCP tool `kernel.ops_backlog`.
pub(crate) async fn status(
    registry: &DatabaseRegistry,
    modules: &BacklogModules,
) -> Result<super::backlog_api::OpsBacklog, Error> {
    let (jobs, events) = modules.get()?;
    let now = Timestamp::now();
    let latest = crate::backup::scheduled::latest_success(registry.control()).await?;
    let snapshot = backlog(registry.control(), jobs, events, now).await?;
    let database = super::backlog_api::DatabaseBacklog::from_snapshot(snapshot, latest.as_ref());
    Ok(super::backlog_api::OpsBacklog { checked_at: now, databases: vec![database] })
}

#[cfg(test)]
mod tests {
    /// Names of every gauge [`publish`] sets. The dashboard tests and the alert rules in `deploy/` compare metric
    /// names against this list (along with the kernel's other metrics).
    const METRICS: &[&str] = &[
        "jobs_pending",
        "jobs_oldest_pending_seconds",
        "jobs_dead",
        "events_pending",
        "events_oldest_pending_seconds",
        "events_dead",
        "database_connections",
        "database_connections_max",
    ];

    use super::*;

    /// Uses a local metrics recorder so as not to touch the process-wide one.
    #[test]
    fn publish_dat_du_moi_so_do() {
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            publish(&BacklogSnapshot {
                database: MAIN.to_owned(),
                modules: vec![ModuleBacklog {
                    module: "notes",
                    jobs_pending: 1,
                    jobs_oldest_pending_seconds: 10,
                    ..ModuleBacklog::default()
                }],
                pools: vec![PoolUsage { pool: "write", in_use: 1, idle: 2, max: 3 }],
            });
        });
        let text = handle.render();
        assert!(text.contains(r#"jobs_pending{database="main",module="notes"} 1"#), "{text}");
        let oldest = r#"jobs_oldest_pending_seconds{database="main",module="notes"} 10"#;
        assert!(text.contains(oldest), "{text}");
        let connections = r#"database_connections_max{database="main",pool="write"} 3"#;
        assert!(text.contains(connections), "{text}");
        for name in METRICS {
            assert!(text.contains(name), "{name} missing: {text}");
        }
    }
}
