//! Job queue: background work, stored in the database (no Redis needed).
//!
//! 1. A module creates the `<module>_jobs` table in its migration
//!    ([`helper_tables`](crate::migration::helper_tables) with `HelperTable::Jobs`).
//! 2. A module puts a job on the queue with [`JobQueue::enqueue`] - inside the transaction of the data
//!    change if there is one, so the job exists only when the change is saved.
//! 3. A module declares the runner for each job kind (`StartContext::job`) and the periodic schedules
//!    (`Manifest::schedules`): one job for the whole database or one per tenant ([`Schedule::for_each_tenant`]), every so
//!    often or daily at a local time ([`Schedule::daily`]).
//! 4. The kernel's [`Worker`] claims jobs (the `Claim` trait: Postgres uses `FOR UPDATE SKIP LOCKED`,
//!    SQLite uses a single `UPDATE … RETURNING` statement), runs them and records the result. On
//!    failure it retries with backoff; beyond the allowed number of attempts the job stays with `failed_at`
//!    set (dead-letter queue), to be viewed and re-run with `autoxide jobs`.
//!
//! Multiple tenants: each job carries its tenant (`tenant_id`; a job of the whole database
//! carries [`NO_TENANT`](crate::tenancy::NO_TENANT)); the worker walks every assigned database and shares
//! turns fairly among tenants that have due jobs - one tenant cannot take over the whole queue.
//!
//! Runs **at least once**: if a process dies mid-run, the job is run again when its hold expires. Runners
//! must tolerate being run again.

// Số đo hàng đợi (`backlog`), `runs`, `Worker`: hạng thử nghiệm (`crate::unstable::job`); lấy job bằng tay
// (`claim`): hạng nội bộ (`crate::host::job`).
pub(crate) mod backlog;
pub(crate) mod backlog_api;
pub(crate) mod backoff;
pub(crate) mod catch_up;
pub(crate) mod claim;
pub(crate) mod dead_letter;
pub(crate) mod defer;
pub(crate) mod each_tenant;
mod execute;
pub(crate) mod migration;
pub(crate) mod queue;
mod running;
pub(crate) mod runs;
mod schedule;
pub(crate) mod worker;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::database::Database;
use crate::error::Error;
use crate::tenancy::TenantContext;
use crate::tenancy::directory::DeclaredReasons;

pub(crate) use claim::ClaimedJob;
pub(crate) use claim::{ClaimRequest, claim_for};
pub(crate) use queue::JobRecord;
pub use queue::{EnqueueOptions, JobQueue, JobStatus};
pub use schedule::Schedule;
pub(crate) use worker::{DEFAULT_MAX_ATTEMPTS, Worker};

/// The content of a job: a type convertible to JSON, tied to a job kind.
///
/// ```
/// use autoxide_kernel::job::Job;
/// use serde::Serialize;
///
/// #[derive(Serialize)]
/// struct SendWelcome {
///     user_id: String,
/// }
///
/// impl Job for SendWelcome {
///     const KIND: &'static str = "mail.send_welcome";
/// }
/// ```
pub trait Job: Serialize {
    /// `<module>.<action>`: the module that owns the job and its runner.
    const KIND: &'static str;
}

/// A job being run. Built by the worker; tests build it with `JobContext::for_tenant` / `JobContext::for_database`
/// (feature `testing`, the test kit only).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct JobContext {
    pub id: Uuid,
    pub kind: String,
    pub payload: Value,
    /// Which run this is (starting from 1).
    pub attempt: i32,
    /// The job's tenant; `None`: a job of the whole database (cleanup schedules,
    /// [`JobQueue::enqueue_database`]). A schedule [`for_each_tenant`](Schedule::for_each_tenant) gives each tenant its
    /// own job.
    pub tenant: Option<TenantContext>,
    /// The database holding the job (the tenant's, or the database a schedule job is sweeping).
    pub database: Database,
    // Module của job và lý do xuyên khách nó khai (`Manifest::cross_tenant`), kiểm ở `sweep_all_tenants`. Worker điền
    // từ sổ dựng lúc khởi động; ngữ cảnh test dựng tay không nhận lý do nào cho tới khi nạp manifest (`declared_by`).
    sweeps: Sweeps,
    // Job từng chạy hỏng rồi được người vận hành cho chạy lại: `attempt` đếm lại từ 1 nhưng lỗi cũ vẫn ở dòng job.
    ran_before: bool,
    // Bên chạy xin nhả khoá chống trùng (`release_unique_key`). `Arc`: worker giữ một bản để đọc sau khi bên chạy xong.
    releases_key: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// The module of a job and the cross-tenant reasons it declares: what [`JobContext::sweep_all_tenants`] checks.
#[derive(Debug, Clone)]
pub(crate) struct Sweeps {
    module: &'static str,
    reasons: DeclaredReasons,
}

impl Sweeps {
    /// The sweeps of module `module`, which declares `reasons`.
    pub(crate) fn declared(
        module: &'static str,
        reasons: impl IntoIterator<Item = crate::tenancy::CrossTenant>,
    ) -> Self {
        Sweeps { module, reasons: DeclaredReasons::of(reasons) }
    }

    /// The sweeps of the module that owns job kind `kind`, from `book` (module → declared reasons). A module missing
    /// from the book declares nothing: every reason is refused.
    pub(crate) fn of_kind(kind: &'static str, book: &HashMap<&'static str, Sweeps>) -> Self {
        let module = module_of(kind).unwrap_or_default();
        book.get(module)
            .cloned()
            .unwrap_or_else(|| Sweeps { module, reasons: DeclaredReasons::of([]) })
    }

    // Ngữ cảnh test dựng tay: chưa nạp manifest thì không nhận lý do nào, như module không khai gì — test của module
    // phải nạp chính manifest của nó (`JobContext::declared_by`), nên quên khai lý do thì test cũng đỏ như lúc chạy thật.
    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    fn none(kind: &'static str) -> Self {
        Sweeps { module: module_of(kind).unwrap_or_default(), reasons: DeclaredReasons::of([]) }
    }
}

impl JobContext {
    /// The context the worker hands to a runner of `job`, whose payload is `payload`.
    pub(crate) fn claimed(
        job: &claim::ClaimedJob,
        payload: Value,
        tenant: Option<TenantContext>,
        database: Database,
        sweeps: Sweeps,
    ) -> Self {
        JobContext {
            id: job.id,
            kind: job.kind.clone(),
            payload,
            attempt: job.attempts,
            tenant,
            database,
            sweeps,
            ran_before: job.last_error.is_some(),
            releases_key: std::sync::Arc::default(),
        }
    }

    /// Run number `attempt` (from 1) of a job of kind `kind` for `tenant`, with `payload`, under a
    /// new id. No cross-tenant reason is accepted until [`declared_by`](Self::declared_by) loads the module's
    /// manifest. For tests only (feature `testing`).
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn for_tenant(
        tenant: TenantContext,
        kind: &'static str,
        payload: Value,
        attempt: i32,
    ) -> Self {
        let database = tenant.database().clone();
        JobContext {
            id: Uuid::now_v7(),
            kind: kind.to_owned(),
            payload,
            attempt,
            tenant: Some(tenant),
            database,
            sweeps: Sweeps::none(kind),
            ran_before: false,
            releases_key: std::sync::Arc::default(),
        }
    }

    /// Run number `attempt` (from 1) of a job of the whole `database` (no tenant), of kind `kind`
    /// with `payload`, under a new id. No cross-tenant reason is accepted until [`declared_by`](Self::declared_by)
    /// loads the module's manifest. For tests only (feature `testing`).
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn for_database(
        database: Database,
        kind: &'static str,
        payload: Value,
        attempt: i32,
    ) -> Self {
        JobContext {
            id: Uuid::now_v7(),
            kind: kind.to_owned(),
            payload,
            attempt,
            tenant: None,
            database,
            sweeps: Sweeps::none(kind),
            ran_before: false,
            releases_key: std::sync::Arc::default(),
        }
    }

    /// Accepts the cross-tenant reasons `manifest` declares (`Manifest::cross_tenant`), as the worker does for a job
    /// of that module: a test passes the manifest of the module under test, so a reason the module forgot to declare
    /// fails the test as it would fail in production. A manifest of another module than the one owning the job kind,
    /// or one whose reasons the kernel would refuse at startup, accepts nothing. For tests only (feature `testing`).
    #[autoxide_macros::unstable_pub(feature = "testing")]
    #[must_use]
    pub fn declared_by(mut self, manifest: &crate::module::Manifest) -> Self {
        let module = self.sweeps.module;
        // Lý do hỏng (sai tiền tố, trùng, thiếu câu) thì app không khởi động được: test cũng không nhận lý do nào.
        let valid =
            crate::tenancy::directory::reason_problems(module, &manifest.cross_tenant).is_empty();
        self.sweeps = if manifest.name == module && valid {
            Sweeps::declared(module, manifest.cross_tenant.iter().copied())
        } else {
            Sweeps { module, reasons: DeclaredReasons::of([]) }
        };
        self
    }

    /// Whether the runner asked to give the unique key up ([`release_unique_key`](Self::release_unique_key)).
    pub(crate) fn key_release(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.releases_key)
    }

    /// Sets the job id.
    pub const fn id(mut self, id: Uuid) -> Self {
        self.id = id;
        self
    }

    /// Gives up this job's [`EnqueueOptions::unique_key`] when this run ends well (`Ok`): the same work may then be queued
    /// again although this job stays (as completed) for a while. For a runner that ends without having done the work, for
    /// good, so the one who asked can put the cause right and ask again. The key goes in the same statement that marks the
    /// job completed, so it is never free while the job may still run; a run that ends in an error, or is cut off, keeps it.
    /// When the work leaves the server (a mail, a call), ask only on the [first run](Self::is_first_run).
    #[autoxide_macros::unstable_pub]
    pub fn release_unique_key(&self) {
        self.releases_key.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether no run of this job started before this one: an earlier run, even one that ended in an error or was cut off,
    /// may have done its work outside the database. A job an operator retries from the dead-letter queue is not on its first
    /// run, although [`attempt`](Self::attempt) starts from 1 again; a run that only asked to wait
    /// (`Deferred`) does not count.
    #[autoxide_macros::unstable_pub]
    pub fn is_first_run(&self) -> bool {
        self.attempt == 1 && !self.ran_before
    }

    /// Handles of `db` that read and write tenant records of **every** tenant on [`database`](Self::database),
    /// without the tenant filter: for a job of the whole database (a cleanup schedule) that sweeps rows of all its
    /// tenants. `reason` is one the job's module (the part of [`kind`](Self::kind) before the first dot) declares in
    /// [`Manifest::cross_tenant`](crate::module::Manifest::cross_tenant). Each use is counted in
    /// `kernel_cross_tenant_access_total{module, kind = "sweep"}` and `kernel_all_tenant_queries{module}`.
    ///
    /// Refused (`internal_error`, nothing is swept) when the job belongs to one tenant — it works on that tenant
    /// through `tenant.db()` — or when the module does not declare `reason`.
    pub fn sweep_all_tenants(
        &self,
        reason: &crate::tenancy::CrossTenant,
    ) -> Result<crate::db::AllTenants<'_>, Error> {
        let module = self.sweeps.module;
        if self.tenant.is_some() {
            return Err(Error::internal(format!(
                "job `{}` of one tenant cannot sweep every tenant (reason `{}`): it works on its tenant through \
                 `tenant.db()`",
                self.kind,
                reason.key()
            )));
        }
        self.sweeps.reasons.admit(module, reason, crate::tenancy::directory::Kind::Sweep)?;
        Ok(crate::db::AllTenants::counted(&self.database, module, reason))
    }
}

/// The runner of one job kind. Returning an error makes the job run again later (backoff); a `Deferred`
/// (`unstable::job::Deferred`) puts the job back until the time it names, without counting the run (a rate limit the
/// job must wait for).
#[async_trait::async_trait]
pub trait JobHandler: Send + Sync {
    async fn run(&self, job: &JobContext) -> Result<(), Error>;

    /// Called when a job of this kind fails for good and goes to the dead-letter queue: its last attempt
    /// returned an error, timed out or panicked, or the worker stopped during it (found by the worker's frequent pass, after the hold ended).
    /// The place to mark the work the job stands for as failed, so nobody waits for it forever. `error` is what
    /// the queue recorded. It runs again when the process stopped before it was over (from a worker, about two minutes
    /// later), so it must be safe to repeat, and to run after someone else took the work on. The job has already failed, so this cannot
    /// fail: log errors (it is not run again for them: keep a slower way to end work left behind, e.g. a cleanup
    /// schedule). It has a minute. A job re-run from the dead-letter
    /// queue (`autoxide jobs retry`) runs [`run`](Self::run) again. Does nothing by default.
    async fn gave_up(&self, job: &JobContext, error: &str) {
        let _ = (job, error);
    }
}

/// The runner for job kind `kind` (`<module>.<action>`).
#[derive(Clone)]
pub struct JobRegistration {
    kind: &'static str,
    handler: Arc<dyn JobHandler>,
    timeout: Option<Duration>,
}

impl JobRegistration {
    pub fn new(kind: &'static str, handler: Arc<dyn JobHandler>) -> Self {
        JobRegistration { kind, handler, timeout: None }
    }

    /// Lets jobs of this kind run for at most `limit` (default: 4 minutes 30 seconds, under the worker's 5
    /// minute hold limit). If longer than the hold limit, the worker renews its hold on the job
    /// periodically while it runs, so other workers do not take it again and run it concurrently; if the
    /// hold is lost (e.g. returned to the queue by `autoxide jobs`) the job is stopped. For long work such
    /// as backup.
    #[must_use]
    pub fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }

    pub(crate) fn time_limit(&self) -> Option<Duration> {
        self.timeout
    }

    pub fn kind(&self) -> &'static str {
        self.kind
    }

    pub(crate) fn handler(&self) -> Arc<dyn JobHandler> {
        Arc::clone(&self.handler)
    }
}

impl std::fmt::Debug for JobRegistration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobRegistration").field("kind", &self.kind).finish_non_exhaustive()
    }
}

/// The job table name of module `module`.
pub(crate) fn table_name(module: &str) -> String {
    format!("{module}_jobs")
}

/// The module that owns job kind `kind` (the part before the first dot).
pub(crate) fn module_of(kind: &str) -> Option<&str> {
    kind.split_once('.').map(|(module, _)| module)
}

/// The error when a module uses a job kind of another module.
pub(crate) fn foreign_kind(module: &str, kind: &str) -> Error {
    Error::internal(format!(
        "module `{module}` cannot use job kind `{kind}`: job kinds of a module start with \
         `{module}.`"
    ))
}
