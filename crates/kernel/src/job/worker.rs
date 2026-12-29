//! Worker: claims jobs from modules' `<module>_jobs` tables, runs them, records results; puts
//! the periodic schedule's jobs into the queue; cleans up long-finished jobs.
//!
//! Multiple databases: each round goes through every assigned database
//! (`DatabaseRegistry::databases`, filtered by `AUTOXIDE_WORKER_PLACEMENTS`); a placement whose own database
//! fails is skipped for a while and the others go on. Schedules run once per
//! database, with [`NO_TENANT`], or once per tenant (`job/each_tenant.rs`). **Fair round sharing**: within one
//! database x module, tenants that have due jobs split the free slots evenly (at least one per tenant, the starting
//! point rotating between rounds); leftover slots go to the earliest-due jobs of any tenant.

use crate::time::Timestamp;
use futures_util::FutureExt as _;
use jiff::SignedDuration;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use uuid::Uuid;

use super::claim::pending;
use super::execute::{JobEnv, run_job};
use super::queue::{self};
use super::running::Running;
use super::{
    ClaimRequest, ClaimedJob, JobHandler, JobRecord, JobStatus, Schedule, claim_for, table_name,
};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::{DatabaseRegistry, NO_TENANT, PlacementId, TenantId};

/// Default maximum number of runs of a job.
pub const DEFAULT_MAX_ATTEMPTS: i32 = 10;
/// A worker holds a job for at most this long; a job running longer is considered hung.
pub(super) const LEASE: Duration = Duration::from_secs(300);
/// With no jobs, poll again after this long.
const IDLE_POLL: Duration = Duration::from_secs(1);
/// Clean up finished jobs this often.
const CLEANUP_EVERY: Duration = Duration::from_secs(3600);
/// Maximum number of tenants considered in one slot-sharing round of a database x module; tenants beyond this
/// wait for the next round (the starting point rotates).
const MAX_TENANTS_PER_ROUND: u64 = 256;

/// Whether a turned-off module is installed on a database, and when that was checked.
type Installed = (bool, Instant);

mod due;
mod upkeep;

use due::due_tenants;

/// A database assigned to the worker: placement and connection.
type Placement = crate::tenancy::WorkPlacement;

/// The program's worker.
pub struct Worker {
    databases: DatabaseRegistry,
    /// Modules that have a job table.
    modules: Vec<&'static str>,
    /// Turned-off modules whose retention jobs still run (dormant mode, `DormantContext::retention_job`), with
    /// those job kinds: their job table exists only on databases where the module once ran, so they are looked at
    /// only there, and only jobs of those kinds are claimed (other queued jobs wait for the module to be on).
    /// An error on their tables never stops the round for the enabled modules.
    dormant: Vec<(&'static str, Vec<&'static str>)>,
    /// Whether a turned-off module is installed on a database, and when that was checked: `true` is kept, `false`
    /// is checked again after [`CLEANUP_EVERY`] (a move can bring the module's tables to a database).
    installed: Mutex<HashMap<(PlacementId, &'static str), Installed>>,
    handlers: Arc<HashMap<&'static str, Arc<dyn JobHandler>>>,
    /// The cross-tenant reasons each module declares (`Manifest::cross_tenant`), checked by
    /// `JobContext::sweep_all_tenants`; a module missing here declares none.
    sweeps: Arc<HashMap<&'static str, super::Sweeps>>,
    /// The job kind's own maximum run time (`JobRegistration::timeout`).
    timeouts: Arc<HashMap<&'static str, Duration>>,
    /// How long a claimed job is held ([`LEASE`]; tests set it shorter).
    lease: Duration,
    schedules: Arc<[Schedule]>,
    /// Worker name recorded in `claimed_by`: tells processes apart.
    id: String,
    /// Number of jobs running at once.
    concurrency: u64,
    /// The most recent time slot for which a job was enqueued, per (database, schedule name): avoids trying
    /// to insert every second.
    last_slots: Mutex<HashMap<(PlacementId, &'static str), i64>>,
    last_cleanup: Mutex<Option<Instant>>,
    /// When jobs whose last attempt never recorded a result were last moved to the dead-letter queue.
    last_stranded: Mutex<Option<Instant>>,
    /// Jobs of tenants being provisioned that were put back, with how many times (the wait grows).
    bounces: Arc<super::execute::Bounces>,
    /// Modules' sync change streams: expired rows are cleaned up in the same pass as job cleanup.
    sync: Vec<crate::sync::SyncLog>,
    /// How long ended record shares are kept (the sync retention period), for offline sync to tell devices.
    share_keep: jiff::SignedDuration,
    /// Starting point that rotates between tenants; increments each slot-sharing round.
    turn: AtomicUsize,
    /// Per-tenant entitlements: jobs of a module that the tenant's plan lacks are postponed.
    gate: Gate,
}

/// Condition for running jobs per the tenant's plan.
#[derive(Clone, Default)]
pub(crate) struct Gate {
    pub entitlements: crate::entitlement::EntitlementsHandle,
    /// Postpone a blocked job by this much (the attempt is not counted).
    pub delay: Option<SignedDuration>,
    /// Job kinds that run while the tenant's plan is read-only (`JobRegistration::allowed_while_read_only`).
    pub while_read_only: Arc<HashSet<&'static str>>,
    /// Job kinds no plan holds back (`JobRegistration::allowed_outside_plan`).
    pub outside_plan: Arc<HashSet<&'static str>>,
    /// Turned-off modules: no plan includes them, and only their retention jobs are claimed, which no plan holds back.
    pub dormant: Arc<HashSet<&'static str>>,
}

impl Gate {
    /// Whether a job of kind `kind` of module `module` for tenant `tenant` is blocked by the plan: the module is not
    /// enabled for the tenant, or the tenant is read-only because of its subscription and the kind is not marked to run
    /// then. A kind marked to run outside the plan is never blocked, nor is a module that is `always_enabled`, or turned off (its retention jobs).
    pub(super) async fn blocks(
        &self,
        module: &str,
        kind: &str,
        tenant: TenantId,
    ) -> Result<bool, Error> {
        if !self.entitlements.is_enforced()
            || self.entitlements.catalog().is_always_enabled(module)
            || self.dormant.contains(module)
            || self.outside_plan.contains(kind)
        {
            return Ok(false);
        }
        let snapshot = self.entitlements.snapshot(tenant).await?;
        Ok(!snapshot.has_module(module)
            || (snapshot.access == crate::entitlement::TenantAccess::ReadOnly
                && !self.while_read_only.contains(kind)))
    }
}

impl Worker {
    pub(crate) fn new(
        databases: DatabaseRegistry,
        modules: Vec<&'static str>,
        handlers: HashMap<&'static str, Arc<dyn JobHandler>>,
        schedules: Vec<Schedule>,
        concurrency: u64,
    ) -> Self {
        Worker {
            databases,
            modules,
            dormant: Vec::new(),
            installed: Mutex::new(HashMap::new()),
            handlers: Arc::new(handlers),
            sweeps: Arc::new(HashMap::new()),
            timeouts: Arc::new(HashMap::new()),
            lease: LEASE,
            schedules: schedules.into(),
            id: format!("worker-{}", Uuid::now_v7()),
            concurrency: std::cmp::max(concurrency, 1),
            last_slots: Mutex::new(HashMap::new()),
            last_cleanup: Mutex::new(None),
            last_stranded: Mutex::new(None),
            bounces: Arc::default(),
            sync: Vec::new(),
            share_keep: jiff::SignedDuration::from_hours(24 * 30),
            turn: AtomicUsize::new(0),
            gate: Gate::default(),
        }
    }

    /// The sync change streams that need cleaning, and the sync retention period `keep` (ended record shares are
    /// kept that long).
    pub(crate) fn with_sync(
        mut self,
        sync: Vec<crate::sync::SyncLog>,
        keep: jiff::SignedDuration,
    ) -> Self {
        self.sync = sync;
        self.share_keep = keep;
        self
    }

    /// Turned-off modules whose retention jobs run (dormant mode).
    pub(crate) fn with_dormant(mut self, dormant: Vec<(&'static str, Vec<&'static str>)>) -> Self {
        self.dormant = dormant;
        self
    }

    /// The turned-off modules installed on `database` (placement `placement`): their job table exists there.
    async fn dormant_on(
        &self,
        placement: PlacementId,
        database: &Database,
    ) -> Result<Vec<&'static str>, Error> {
        let mut modules = Vec::new();
        for (module, _) in &self.dormant {
            let known = {
                let cache = self.installed.lock().map_err(|_| Error::internal("installed lock"))?;
                cache.get(&(placement, *module)).copied()
            };
            let installed = match known {
                Some((true, _)) => true,
                Some((false, at)) if at.elapsed() < CLEANUP_EVERY => false,
                _ => {
                    let history = format!("{module}_migrations");
                    let installed =
                        crate::migration::module_installed(database.read(), &history).await?;
                    self.installed
                        .lock()
                        .map_err(|_| Error::internal("installed lock"))?
                        .insert((placement, *module), (installed, Instant::now()));
                    installed
                }
            };
            if installed {
                modules.push(*module);
            }
        }
        Ok(modules)
    }

    /// An error on the tables of turned-off module `module` (its tables were removed meanwhile, e.g. by
    /// `migrate down`): logged, and installation is checked again next round, without stopping the round.
    fn forget(&self, placement: PlacementId, module: &'static str, error: &Error) {
        tracing::warn!(module, error = %error, "retention job of a turned-off module skipped this round");
        if let Ok(mut cache) = self.installed.lock() {
            cache.remove(&(placement, module));
        }
    }

    /// The job kinds a turned-off module runs; `None` for an enabled module (every kind).
    fn kinds_of(&self, module: &str) -> Option<&[&'static str]> {
        self.dormant.iter().find(|(known, _)| *known == module).map(|(_, kinds)| kinds.as_slice())
    }

    /// The cross-tenant reasons of each module, by module name.
    pub(crate) fn with_sweeps(mut self, sweeps: HashMap<&'static str, super::Sweeps>) -> Self {
        self.sweeps = Arc::new(sweeps);
        self
    }

    pub(crate) fn with_timeouts(mut self, timeouts: HashMap<&'static str, Duration>) -> Self {
        self.timeouts = Arc::new(timeouts);
        self
    }

    /// How long a claimed job is held (default 5 minutes). Only for testing lease renewal with a short lease;
    /// the program does not change it.
    #[doc(hidden)]
    pub fn lease(mut self, lease: Duration) -> Self {
        self.lease = lease.max(Duration::from_secs(1));
        self
    }

    /// Postpones jobs that the tenant's plan holds back, per `gate`. Called by `Modules::worker`.
    pub(crate) fn with_gate(mut self, gate: Gate) -> Self {
        self.gate = gate;
        self
    }

    /// Postpones plan-blocked jobs by `delay` (default one hour, `AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS`).
    pub fn blocked_delay(mut self, delay: Duration) -> Self {
        self.gate.delay = SignedDuration::try_from(delay).ok();
        self
    }

    /// One round: puts due schedule jobs into the queue, then runs at most `concurrency` jobs of each module
    /// on each database and waits for them to finish. Returns the number of jobs run. For tests and tools;
    /// the program uses [`run`](Self::run), which does not wait per round.
    pub async fn run_once(&self) -> Result<usize, Error> {
        let databases = self.databases.work_databases().await?;
        self.enqueue_schedules(&databases).await?;
        self.cleanup(&databases).await?;
        self.dead_letter(&databases).await?;
        let mut running = JoinSet::new();
        let mut ran = 0;
        for target in &databases {
            let (placement, _, database) = target;
            // Khối `async` mượn `running` và `ran`: lỗi của placement này dừng khối, không dừng cả lượt.
            let work = async {
                for module in &self.modules {
                    let (claimed_at, jobs) = self.claim(database, module, self.concurrency).await?;
                    for job in jobs {
                        ran += 1;
                        let task =
                            self.job_task(*placement, database, module, job, claimed_at, None);
                        running.spawn(crate::time::carry(task));
                    }
                }
                for module in self.dormant_on(*placement, database).await? {
                    match self.claim(database, module, self.concurrency).await {
                        Ok((claimed_at, jobs)) => {
                            for job in jobs {
                                ran += 1;
                                let task = self
                                    .job_task(*placement, database, module, job, claimed_at, None);
                                running.spawn(crate::time::carry(task));
                            }
                        }
                        Err(error) => self.forget(*placement, module, &error),
                    }
                }
                Ok(())
            };
            self.databases.isolate(target, work).await?;
        }
        while let Some(result) = running.join_next().await {
            log_task(result);
        }
        Ok(ran)
    }

    /// Runs until `shutdown` completes, then waits for running jobs to finish — until `cut_off` completes: then
    /// stops them and ends their leases, so another worker runs them again at once instead of after the lease (the
    /// stopped run counts, like a run of a process that died). On a database error it logs and retries.
    ///
    /// Each module runs at most `concurrency` jobs at once (summed over all databases), independently of each
    /// other: one slow job (a call to a slow partner API, a webhook to a slow server) holds only its own slot - another
    /// module's job (password reset mail) is still accepted as soon as a slot is free.
    pub async fn run(self, shutdown: impl Future<Output = ()>, cut_off: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        let slots: HashMap<&'static str, Arc<Semaphore>> = self
            .modules
            .iter()
            .chain(self.dormant.iter().map(|(module, _)| module))
            .map(|module| {
                let permits = usize::try_from(self.concurrency).unwrap_or(usize::MAX);
                (*module, Arc::new(Semaphore::new(permits)))
            })
            .collect();
        let mut running = Running::default();
        loop {
            let claimed = match self.claim_free(&slots, &mut running).await {
                Ok(claimed) => claimed,
                Err(error) => {
                    tracing::error!(error = %error, "job worker failed; retrying");
                    0
                }
            };
            if claimed > 0 {
                // Còn job: nhận tiếp ngay, nhưng vẫn xét lệnh dừng giữa hai lượt — tồn đọng lớn không được giữ
                // tiến trình sống tới khi làm hết. Job chưa nhận nằm lại.
                if (&mut shutdown).now_or_never().is_some() {
                    break;
                }
                continue;
            }
            // Không có gì mới: chờ một job xong (có chỗ), hết giờ chờ, hay lệnh dừng.
            tokio::select! {
                () = &mut shutdown => break,
                Some(()) = running.next() => {}
                () = tokio::time::sleep(IDLE_POLL) => {}
            }
        }
        tokio::pin!(cut_off);
        loop {
            tokio::select! {
                next = running.next() => {
                    if next.is_none() {
                        break;
                    }
                }
                () = &mut cut_off => {
                    running.cut_off(&self.id).await;
                    break;
                }
            }
        }
    }

    /// One iteration of [`run`](Self::run): schedules, cleanup, then claims for each module exactly the
    /// number of free slots. Returns the number of jobs just accepted.
    async fn claim_free(
        &self,
        slots: &HashMap<&'static str, Arc<Semaphore>>,
        running: &mut Running,
    ) -> Result<usize, Error> {
        running.reap();
        let databases = self.databases.work_databases().await?;
        self.enqueue_schedules(&databases).await?;
        self.cleanup(&databases).await?;
        self.dead_letter(&databases).await?;
        let mut claimed = 0;
        // Chỉ module còn chỗ trống mới cần hỏi; mọi module đầy chỗ thì lượt này không hỏi database.
        let has_room = |module: &&'static str| {
            slots.get(module).is_some_and(|slots| slots.available_permits() > 0)
        };
        let open: Vec<&'static str> = self.modules.iter().copied().filter(has_room).collect();
        let tables: Vec<String> = open.iter().map(|module| table_name(module)).collect();
        for target in &databases {
            let (placement, _, database) = target;
            let work = async {
                // Một câu hỏi bảng nào có job tới hạn, rồi chỉ nhận ở các bảng đó: lượt rảnh là một câu mỗi database thay
                // vì một câu mỗi module.
                let busy =
                    crate::data::busy::tables_with(database, &tables, &pending(Timestamp::now()))
                        .await?;
                let mut due: Vec<&'static str> = open
                    .iter()
                    .zip(busy)
                    .filter(|(_, busy)| *busy)
                    .map(|(module, _)| *module)
                    .collect();
                // Module tắt: một câu riêng, chỉ job dọn theo hạn của nó; lỗi ở bảng của nó không dừng lượt.
                let dormant: Vec<&'static str> = self
                    .dormant_on(*placement, database)
                    .await?
                    .into_iter()
                    .filter(has_room)
                    .collect();
                if !dormant.is_empty() {
                    let dormant_tables: Vec<String> =
                        dormant.iter().map(|module| table_name(module)).collect();
                    let kinds: Vec<&'static str> =
                        self.dormant.iter().flat_map(|(_, kinds)| kinds.iter().copied()).collect();
                    let condition = super::claim::pending_of(Timestamp::now(), Some(&kinds));
                    match crate::data::busy::tables_with(database, &dormant_tables, &condition)
                        .await
                    {
                        Ok(busy) => due.extend(
                            dormant
                                .iter()
                                .zip(busy)
                                .filter(|(_, busy)| *busy)
                                .map(|(module, _)| *module),
                        ),
                        Err(error) => {
                            for module in dormant {
                                self.forget(*placement, module, &error);
                            }
                        }
                    }
                }
                for module in due {
                    let Some(slots) = slots.get(module) else { continue };
                    let free = u64::try_from(slots.available_permits()).unwrap_or(0);
                    if free == 0 {
                        continue;
                    }
                    let (claimed_at, jobs) = match self.claim(database, module, free).await {
                        Ok(claimed) => claimed,
                        Err(error) if self.kinds_of(module).is_some() => {
                            self.forget(*placement, module, &error);
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    for job in jobs {
                        // Còn chỗ (vừa đếm, và chỉ vòng này lấy chỗ): `try_acquire` không hụt.
                        let Ok(permit) = Arc::clone(slots).try_acquire_owned() else { break };
                        claimed += 1;
                        let (id, kind) = (job.id, job.kind.clone());
                        let task = self.job_task(
                            *placement,
                            database,
                            module,
                            job,
                            claimed_at,
                            Some(permit),
                        );
                        running.spawn(task, database, table_name(module), id, kind);
                    }
                }
                Ok(())
            };
            self.databases.isolate(target, work).await?;
        }
        Ok(claimed)
    }

    /// Claims at most `limit` due jobs of `module` on `database`, shared evenly among tenants. Also returns the moment
    /// taken just before the claim computed `claimed_until`: the jobs are held for at least the lease from it.
    async fn claim(
        &self,
        database: &Database,
        module: &str,
        limit: u64,
    ) -> Result<(Instant, Vec<ClaimedJob>), Error> {
        let claimed_at = Instant::now();
        let now = Timestamp::now();
        let until = now + SignedDuration::try_from(self.lease).map_err(Error::internal)?;
        let table = table_name(module);
        let claim = claim_for(database.backend());
        let kinds = self.kinds_of(module);
        let mut request = ClaimRequest::new(&table, &self.id, now, until, limit);
        if let Some(kinds) = kinds {
            request = request.only_kinds(kinds);
        }
        let tenants = due_tenants(database, &table, now, kinds).await?;
        if tenants.len() <= 1 {
            // Không ai, hay chỉ một khách: không có gì để chia.
            return if tenants.is_empty() {
                Ok((claimed_at, Vec::new()))
            } else {
                Ok((claimed_at, claim.claim(database, &request).await?))
            };
        }
        let count = tenants.len();
        let share = std::cmp::max(limit / u64::try_from(count).unwrap_or(u64::MAX), 1);
        let start = self.turn.fetch_add(1, Ordering::Relaxed) % count;
        let mut claimed = Vec::new();
        for tenant in tenants.iter().cycle().skip(start).take(count) {
            let left = limit.saturating_sub(u64::try_from(claimed.len()).unwrap_or(u64::MAX));
            if left == 0 {
                break;
            }
            let mut request = request.clone().tenant(*tenant);
            request.limit = std::cmp::min(share, left);
            claimed.extend(claim.claim(database, &request).await?);
        }
        // Chỗ còn thừa (khách có ít job hơn phần chia): job tới hạn sớm nhất của bất kỳ ai.
        let left = limit.saturating_sub(u64::try_from(claimed.len()).unwrap_or(u64::MAX));
        if left > 0 {
            let mut request = request;
            request.limit = left;
            claimed.extend(claim.claim(database, &request).await?);
        }
        Ok((claimed_at, claimed))
    }

    /// A task that runs `job` of `module` on `database` (placement `placement`); holds `permit` (the module's
    /// slot) until it finishes.
    fn job_task(
        &self,
        placement: PlacementId,
        database: &Database,
        module: &str,
        job: ClaimedJob,
        claimed_at: Instant,
        permit: Option<OwnedSemaphorePermit>,
    ) -> impl Future<Output = ()> + Send + 'static {
        let database = database.clone();
        let registry = self.databases.clone();
        let handlers = Arc::clone(&self.handlers);
        let sweeps = Arc::clone(&self.sweeps);
        let timeouts = Arc::clone(&self.timeouts);
        let schedules = Arc::clone(&self.schedules);
        let gate = self.gate.clone();
        let lease = self.lease;
        let bounces = Arc::clone(&self.bounces);
        let (table, worker) = (table_name(module), self.id.clone());
        async move {
            let env = JobEnv {
                registry: &registry,
                handlers: &handlers,
                sweeps: &sweeps,
                timeouts: &timeouts,
                schedules: &schedules,
                gate: &gate,
                lease,
                bounces: &bounces,
                claimed_at,
            };
            let run = run_job(placement, &database, &env, &table, &worker, job);
            if let Err(error) = run.await {
                tracing::error!(error = %error, "cannot record a job result");
            }
            drop(permit);
        }
    }

    /// Jobs with status `status` of module `module` across every database (for the `autoxide jobs` command),
    /// newest first.
    pub async fn list(
        &self,
        module: &str,
        status: JobStatus,
        limit: u64,
    ) -> Result<Vec<JobRecord>, Error> {
        self.known(module)?;
        let mut all = Vec::new();
        for (placement, _, database) in self.databases.databases().await? {
            if !self.has_table(placement, &database, module).await? {
                continue;
            }
            all.extend(queue::list(database.read(), module, status, limit).await?);
        }
        all.sort_by_key(|record| std::cmp::Reverse(record.id));
        all.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(all)
    }

    /// Puts the permanently failed job `id` of module `module` back into the queue, wherever it is. Same path as
    /// the REST / MCP retry: the job's tracking row goes back to `queued` and event `kernel.job_retried` is
    /// recorded (actor: the system), in the job's own tenant.
    pub async fn retry(&self, module: &str, id: Uuid) -> Result<(), Error> {
        self.known(module)?;
        for (placement, _, database) in self.databases.databases().await? {
            if !self.has_table(placement, &database, module).await? {
                continue;
            }
            // tenant-scope: lệnh vận hành `autoxide jobs retry` tìm job theo id trên mọi khách của mọi database, rồi
            // chạy lại trong đúng khách của job (lệnh ghi bên dưới lọc theo khách đó).
            let table = super::table_name(module);
            let mut select = Query::select()
                .columns([Alias::new("tenant_id"), Alias::new("kind")])
                .from(Alias::new(&table))
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .and_where(Expr::col(Alias::new("failed_at")).is_not_null())
                .to_owned();
            let hides = super::migration::has_hidden(&database, &table).await?;
            if hides {
                select.column(Alias::new(super::migration::HIDDEN));
            }
            let Some(row) = database.write().query_one(&select).await? else {
                continue;
            };
            let tenant_id = TenantId::from_uuid(row.try_get("", "tenant_id")?);
            let kind: String = row.try_get("", "kind")?;
            // Job ẩn khỏi nhân sự của khách: không ghi event `kernel.job_retried` vào outbox của khách (audit, webhook,
            // luồng event của khách sẽ lộ có job đó) — chỉ log vận hành.
            let hidden =
                hides && row.try_get::<Option<bool>>("", super::migration::HIDDEN)? == Some(true);
            // Job của cả database (dời khách, tách / gộp…) không thuộc khách nào: không có outbox của khách để ghi event.
            if tenant_id == NO_TENANT {
                if !super::queue::retry(database.write(), module, id, Some(NO_TENANT)).await? {
                    continue;
                }
                tracing::info!(module, job_id = %id, "failed job queued again");
                return Ok(());
            }
            let tenant = self.databases.tenant(tenant_id).await?;
            let transaction = tenant.db().begin_write().await?;
            if !super::runs::requeue(&transaction, &tenant, module, id).await? {
                // Có người chạy lại cùng lúc: job không còn hỏng.
                transaction.rollback().await?;
                continue;
            }
            if !hidden {
                super::runs::JobRuns::new(crate::event::Outbox::of_kernel())
                    .record_retried(
                        &transaction,
                        &tenant,
                        crate::event::Actor::system(),
                        id,
                        module.to_owned(),
                        kind,
                    )
                    .await?;
            }
            transaction.commit().await?;
            tracing::info!(module, job_id = %id, hidden, "failed job queued again");
            return Ok(());
        }
        Err(Error::not_found(
            "job_not_found",
            "Module `{module}` has no failed job with id `{id}`. List failed jobs with \
             `{program} jobs failed`.",
        )
        .with_param("module", module)
        .with_param("id", id))
    }

    /// Modules that have a job table.
    pub fn modules(&self) -> &[&'static str] {
        &self.modules
    }

    /// The job table of `module` exists on `database`: always for an enabled module, only where it is installed
    /// for a turned-off one.
    async fn has_table(
        &self,
        placement: PlacementId,
        database: &Database,
        module: &str,
    ) -> Result<bool, Error> {
        if self.kinds_of(module).is_none() {
            return Ok(true);
        }
        Ok(self.dormant_on(placement, database).await?.contains(&module))
    }

    /// Whether `module` has a job queue here: an enabled module with jobs, or a turned-off module with retention
    /// jobs (`autoxide jobs failed <module>` must show a failing retention clean-up).
    fn known(&self, module: &str) -> Result<(), Error> {
        if self.modules.contains(&module) || self.kinds_of(module).is_some() {
            return Ok(());
        }
        Err(Error::not_found(
            "job_module_not_found",
            "Module `{module}` has no job queue. Modules with one: {modules}.",
        )
        .with_param("module", module)
        .with_param("modules", self.modules.join(", ")))
    }
}

/// Logs a job task that ended abnormally (should not happen: `run_job` catches panics itself).
fn log_task(result: Result<(), tokio::task::JoinError>) {
    if let Err(error) = result {
        tracing::error!(error = %error, "a job task ended abnormally");
    }
}
