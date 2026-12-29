//! Scheduled backups: the `kernel.backup` job of the `kernel` module creates a backup for
//! EVERY database this server runs the job for (the main database and each placement's own database), through
//! the same path as `autoxide backup` ([`write_backup_of`]), writes it to the shared file store under
//! `kernel/backups/<database>/<id>/`, then keeps only the newest `AUTOXIDE_BACKUP_KEEP` good backups per
//! database.
//!
//! The ledger of backup runs is the control-plane table `kernel_backups` (main database). The `active_key`
//! column holds the database name while a run is in progress and `NULL` when done; a unique index on it
//! prevents two concurrent runs for one database even with many workers (multiple `NULL`s are allowed on both
//! SQLite and Postgres). A `running` run whose `heartbeat_at` is older than `STALE_AFTER` (the process
//! died) is marked `failed` before a new run is opened.

use crate::time::Timestamp;
use jiff::SignedDuration;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Order, Query};
use sea_orm::{ConnectionTrait, SqlErr};
use uuid::Uuid;

use super::{BACKUP_PREFIX, BackupOf, BackupSink, StorageSink, UnownedTables, write_backup_of};
use crate::database::Database;
use crate::error::Error;
use crate::job::{JobContext, JobHandler};
use crate::storage::Storage;
use crate::stream::ByteStream;
use crate::tenancy::DatabaseRegistry;

/// Job kind (and schedule name).
pub const BACKUP_JOB: &str = "kernel.backup";
/// Maximum run time of one run (any database).
pub const BACKUP_TIMEOUT: Duration = Duration::from_secs(6 * 3600);
/// A `running` run with no heartbeat for this long: the process has died.
pub(crate) const STALE_AFTER: SignedDuration = SignedDuration::from_mins(15);
/// Interval between `heartbeat_at` updates while running.
const HEARTBEAT_EVERY: Duration = Duration::from_secs(60);
/// Maximum length of the stored error (like a job's `last_error`).
const MAX_ERROR_LENGTH: usize = 2000;
const TABLE: &str = "kernel_backups";

mod config;

pub use config::BackupConfig;
// Tên các biến cấu hình chỉ đi ra ngoài qua `host::backup` (binary).
#[cfg(feature = "host")]
pub use config::{FIRST_DELAY_MINUTES, INCLUDE_FILES, INTERVAL_HOURS, KEEP, SPEED_PERCENT};

/// Result of one run for one database.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BackupOutcome {
    Succeeded {
        id: Uuid,
        size_bytes: u64,
    },
    Failed {
        id: Uuid,
        error: String,
    },
    /// Another run is already in progress for this database.
    AlreadyRunning,
}

/// Scheduled backups of all databases.
pub struct ScheduledBackups {
    registry: DatabaseRegistry,
    /// Names of all modules and migrators, available once every module has started.
    setup: crate::tenancy::setup::TenantSetup,
    config: BackupConfig,
    /// Before this moment the job puts itself off (first run after the process started).
    not_before: Instant,
}

impl std::fmt::Debug for ScheduledBackups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduledBackups").field("config", &self.config).finish_non_exhaustive()
    }
}

impl ScheduledBackups {
    pub(crate) fn new(
        registry: DatabaseRegistry,
        setup: crate::tenancy::setup::TenantSetup,
        config: BackupConfig,
    ) -> Self {
        // Đo từ lúc kernel dựng (≈ lúc tiến trình khởi động): lần backup đầu không chen vào lúc máy chủ vừa lên.
        let not_before = Instant::now() + config.first_wait(random_u16());
        ScheduledBackups { registry, setup, config, not_before }
    }

    /// The run time limit of the `kernel.backup` job: [`BACKUP_TIMEOUT`] stretched by the rests of the pace, so a
    /// backup that copied in time at full speed still finishes when it rests between batches.
    pub fn timeout(&self) -> Duration {
        BACKUP_TIMEOUT * 100 / u32::from(self.config.slowest_pace().as_percent())
    }

    /// How long the job still puts itself off after this process started; `None`: it may run now.
    fn first_wait_left(&self) -> Option<Duration> {
        self.not_before.checked_duration_since(Instant::now()).filter(|left| !left.is_zero())
    }

    /// One round: backs up every database, one ledger row per database. Returns the result by database name.
    /// A general failure (no file store, module not started) is an `Err`.
    pub async fn run(&self) -> Result<Vec<(String, BackupOutcome)>, Error> {
        let storage = self.registry.shared_storage().ok_or_else(|| {
            Error::internal(
                "scheduled backups need a file storage (module `files`): install it, or set \
                 AUTOXIDE_BACKUP_INTERVAL_HOURS=0",
            )
        })?;
        // Cả module tắt (chế độ "nghỉ"): bản sao chỉ nhận migration đã áp ở nguồn, nên bảng của module tắt đi theo
        // ở database đã có bảng đó, và không sinh ra ở database chưa từng chạy nó — như `autoxide backup`.
        let (modules, _) = self.setup.tenant_tables()?;
        let migrator = self.setup.backup_migrator()?;
        let control = self.registry.control().clone();
        let attempts = last_attempts(&control).await?;
        let databases = oldest_first(self.registry.databases().await?, &attempts);
        let mut outcomes = Vec::new();
        let mut first_error = None;
        for (_, name, database) in databases {
            // Một database hỏng (sổ không ghi được…) không chặn các database sau trong cùng vòng; lỗi đầu tiên vẫn trả
            // về cuối vòng để job báo hỏng.
            match self
                .back_up(&control, &name, &database, &modules, migrator, storage.clone())
                .await
            {
                Ok(outcome) => outcomes.push((name, outcome)),
                Err(error) => {
                    tracing::error!(database = %name, %error, "backup of this database could not run");
                    first_error.get_or_insert(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(outcomes),
        }
    }

    async fn back_up(
        &self,
        control: &Database,
        name: &str,
        database: &Database,
        modules: &[&'static str],
        migrator: &crate::migration::Migrator,
        storage: Arc<dyn Storage>,
    ) -> Result<BackupOutcome, Error> {
        let Some(id) = open(control, name).await? else {
            tracing::warn!(database = name, "a backup of this database is already running");
            return Ok(BackupOutcome::AlreadyRunning);
        };
        let prefix = prefix_of(name, id);
        let started = Instant::now();
        let sink = CountingSink {
            inner: StorageSink::new(storage.clone(), prefix.clone()),
            bytes: AtomicU64::new(0),
        };
        // Tên thư mục tạm không đoán được từ `id` (id lộ ra qua API): một UUID mới; `write_backup` tạo nó mới
        // (0700) và từ chối nếu đã có sẵn.
        let scratch = std::env::temp_dir().join(format!("autoxide-backup-{}", Uuid::now_v7()));
        let files = self.config.include_files.then(|| storage.clone());
        // Bảng không thuộc module nào: job theo lịch không có người để hỏi, và dừng thì mất cả bản backup của mọi
        // dữ liệu khác. Nên vẫn backup phần còn lại, ghi bảng bị bỏ vào `backup.json` và log cảnh báo (lệnh
        // `autoxide backup` thì mặc định từ chối).
        // Chép có nghỉ giữa các lô (`AUTOXIDE_BACKUP_SPEED_PERCENT`): vẫn trong một snapshot nên bản backup nhất quán như
        // khi chép liền; chỉ nhường CPU và database cho request.
        let of = BackupOf::default()
            .with_unowned(UnownedTables::LeaveOut)
            .with_pace(self.config.pace_for(database.backend()));
        let work = write_backup_of(database, migrator, modules, files, &sink, &scratch, of);
        // Nhịp `heartbeat_at` chạy song song: lượt còn sống thì không bị coi là chết.
        let result = tokio::select! {
            result = work => result,
            () = heartbeat(control, id) => Err(Error::internal("the heartbeat stopped")),
        };
        let elapsed = started.elapsed().as_secs_f64();
        let bytes = sink.bytes.load(Ordering::Relaxed);
        match result {
            Ok(manifest) => {
                let finished = Timestamp::now();
                // Bảng bị bỏ (không module nào sở hữu): ghi vào sổ để `autoxide doctor` và `GET /kernel/ops/backlog` nói ra,
                // không chỉ nằm trong log và `backup.json`.
                let left_out: Vec<&str> =
                    manifest.left_out.iter().map(|table| table.table.as_str()).collect();
                if !left_out.is_empty() {
                    tracing::warn!(
                        database = name,
                        backup_id = %id,
                        tables = %left_out.join(","),
                        "scheduled backup left out tables that belong to no module"
                    );
                }
                let update = Query::update()
                    .table(Alias::new(TABLE))
                    .value(Alias::new("status"), "succeeded")
                    .value(Alias::new("active_key"), Option::<String>::None)
                    .value(Alias::new("finished_at"), finished)
                    .value(Alias::new("size_bytes"), i64::try_from(bytes).unwrap_or(i64::MAX))
                    .value(Alias::new("rows"), i64::try_from(manifest.rows()).unwrap_or(i64::MAX))
                    .value(Alias::new("files"), i64::try_from(manifest.files).unwrap_or(i64::MAX))
                    .value(
                        Alias::new("tables"),
                        i32::try_from(manifest.tables.len()).unwrap_or(i32::MAX),
                    )
                    .value(
                        Alias::new("left_out"),
                        (!left_out.is_empty()).then(|| left_out.join(",")),
                    )
                    .and_where(Expr::col(Alias::new("id")).eq(id))
                    .to_owned();
                control.write().execute(&update).await?;
                record_metrics(name, true, elapsed, Some((bytes, finished, left_out.len())));
                tracing::info!(database = name, backup_id = %id, size_bytes = bytes, "backup done");
                if let Err(error) = self.prune(control, name, storage.as_ref()).await {
                    tracing::warn!(database = name, %error, "could not delete old backups");
                }
                Ok(BackupOutcome::Succeeded { id, size_bytes: bytes })
            }
            Err(error) => {
                let message = describe(&error);
                fail(control, id, &message).await?;
                record_metrics(name, false, elapsed, None);
                tracing::error!(database = name, backup_id = %id, error = %message, "backup failed");
                // Phần đã ghi của bản hỏng: dọn luôn, không để nằm lại chiếm chỗ.
                remove_files(storage.as_ref(), &prefix).await;
                Ok(BackupOutcome::Failed { id, error: message })
            }
        }
    }

    /// Keeps only the newest `keep` `succeeded` backups of `name`; deletes the files and rows of older
    /// ones, plus every `failed` run older than the oldest retained one. Always keeps the newest good
    /// backup.
    async fn prune(
        &self,
        control: &Database,
        name: &str,
        storage: &dyn Storage,
    ) -> Result<(), Error> {
        // Bản đang ghim (lần nâng cấp dựa vào nó làm đường lui) không bị xoá tới khi hết hạn.
        let select = Query::select()
            .columns([Alias::new("id"), Alias::new("status"), Alias::new("storage_prefix")])
            .from(Alias::new(TABLE))
            .and_where(Expr::col(Alias::new("database_key")).eq(name))
            .and_where(Expr::col(Alias::new("active_key")).is_null())
            .cond_where(
                sea_orm::sea_query::Cond::any()
                    .add(Expr::col(Alias::new("pinned_until")).is_null())
                    .add(Expr::col(Alias::new("pinned_until")).lt(Timestamp::now())),
            )
            .order_by(Alias::new("started_at"), Order::Desc)
            .order_by(Alias::new("id"), Order::Desc)
            .to_owned();
        // Database chính: danh sách này quyết định xoá. Bản sao đọc trễ có thể chưa thấy `pinned_until` vừa đặt (lần
        // nâng cấp dựa vào bản đó làm đường lui) — bản đang ghim bị xoá.
        let rows = control.fresh_connection().query_all(&select).await?;
        let mut kept = 0u64;
        for row in rows {
            let id: Uuid = row.try_get("", "id")?;
            let status: String = row.try_get("", "status")?;
            let prefix: String = row.try_get("", "storage_prefix")?;
            if status == "succeeded" && kept < self.config.keep {
                kept += 1;
                continue;
            }
            // Bản `failed` mới hơn bản tốt được giữ thì để lại cho người vận hành xem lỗi.
            if status != "succeeded" && kept < self.config.keep {
                continue;
            }
            // Xoá dòng trước, kèm điều kiện "không đang ghim" kiểm lại ngay lúc xoá: một lần nâng cấp có thể vừa ghim
            // bản này sau khi danh sách trên được đọc. Chỉ xoá file khi dòng thật sự bị xoá.
            let now = Timestamp::now();
            let delete = Query::delete()
                .from_table(Alias::new(TABLE))
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .cond_where(
                    sea_orm::sea_query::Cond::any()
                        .add(Expr::col(Alias::new("pinned_until")).is_null())
                        .add(Expr::col(Alias::new("pinned_until")).lt(now)),
                )
                .to_owned();
            if control.write().execute(&delete).await?.rows_affected() > 0 {
                remove_files(storage, &prefix).await;
            }
        }
        Ok(())
    }
}

// Database chưa từng thử trước, rồi database thử lâu nhất trước (theo lần bắt đầu gần nhất, thành hay hỏng): vòng bị cắt
// giữa chừng (hết `BACKUP_TIMEOUT`, máy chủ tắt) thì vòng sau bắt đầu từ những database bị bỏ lỡ — thứ tự cố định từng để
// database cuối danh sách không bao giờ được sao lưu; còn xếp theo bản TỐT cũ nhất thì một database luôn hỏng chiếm đầu
// mọi vòng. Cùng mốc thì giữ thứ tự của sổ.
fn oldest_first<P>(
    mut databases: Vec<(P, String, Database)>,
    attempts: &[(String, Timestamp)],
) -> Vec<(P, String, Database)> {
    let started = |name: &str| attempts.iter().find(|(known, _)| known == name).map(|(_, at)| *at);
    databases.sort_by_key(|(_, name, _)| started(name));
    databases
}

// Lần bắt đầu gần nhất của mỗi database trong sổ (mọi trạng thái), trên database chính.
async fn last_attempts(control: &Database) -> Result<Vec<(String, Timestamp)>, Error> {
    let select = Query::select()
        .column(Alias::new("database_key"))
        .expr_as(
            sea_orm::sea_query::Func::max(Expr::col(Alias::new("started_at"))),
            Alias::new("started_at"),
        )
        .from(Alias::new(TABLE))
        .group_by_col(Alias::new("database_key"))
        .to_owned();
    let mut attempts = Vec::new();
    for row in control.fresh_connection().query_all(&select).await? {
        attempts.push((row.try_get("", "database_key")?, row.try_get("", "started_at")?));
    }
    Ok(attempts)
}

// Số ngẫu nhiên cho jitter; không lấy được thì không jitter (vẫn chờ đủ độ trễ).
fn random_u16() -> u16 {
    let mut bytes = [0u8; 2];
    match getrandom::fill(&mut bytes) {
        Ok(()) => u16::from_le_bytes(bytes),
        Err(_) => 0,
    }
}

/// Storage prefix of one backup.
pub fn prefix_of(database: &str, id: Uuid) -> String {
    format!("{BACKUP_PREFIX}{database}/{id}/")
}

/// Opens a `running` run for `name`; `None` when another run is in progress. A dead run (heartbeat too old)
/// is marked `failed` first.
async fn open(control: &Database, name: &str) -> Result<Option<Uuid>, Error> {
    let now = Timestamp::now();
    let stale = Query::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), "failed")
        .value(Alias::new("active_key"), Option::<String>::None)
        .value(Alias::new("finished_at"), now)
        .value(Alias::new("error"), "the process making this backup stopped before it finished")
        .and_where(Expr::col(Alias::new("active_key")).eq(name))
        .and_where(Expr::col(Alias::new("heartbeat_at")).lt(now - STALE_AFTER))
        .to_owned();
    if control.write().execute(&stale).await?.rows_affected() > 0 {
        metrics::counter!("backup_runs_total", "outcome" => "failed").increment(1);
    }
    let id = Uuid::now_v7();
    let insert = Query::insert()
        .into_table(Alias::new(TABLE))
        .columns(
            [
                "id",
                "database_key",
                "status",
                "active_key",
                "storage_prefix",
                "started_at",
                "heartbeat_at",
                "autoxide_version",
            ]
            .map(Alias::new),
        )
        .values_panic([
            id.into(),
            name.into(),
            "running".into(),
            name.into(),
            prefix_of(name, id).into(),
            now.into(),
            now.into(),
            env!("CARGO_PKG_VERSION").into(),
        ])
        .to_owned();
    match control.write().execute(&insert).await {
        Ok(_) => Ok(Some(id)),
        Err(error) if matches!(error.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) => {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

/// Updates `heartbeat_at` every [`HEARTBEAT_EVERY`]; returns only when the row is no longer `running` (someone
/// marked it failed), in which case this run must stop.
async fn heartbeat(control: &Database, id: Uuid) {
    loop {
        tokio::time::sleep(HEARTBEAT_EVERY).await;
        let update = Query::update()
            .table(Alias::new(TABLE))
            .value(Alias::new("heartbeat_at"), Timestamp::now())
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .and_where(Expr::col(Alias::new("status")).eq("running"))
            .to_owned();
        match control.write().execute(&update).await {
            Ok(result) if result.rows_affected() == 0 => return,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(backup_id = %id, %error, "cannot update a backup heartbeat")
            }
        }
    }
}

async fn fail(control: &Database, id: Uuid, message: &str) -> Result<(), Error> {
    let message: String = message.chars().take(MAX_ERROR_LENGTH).collect();
    let update = Query::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), "failed")
        .value(Alias::new("active_key"), Option::<String>::None)
        .value(Alias::new("finished_at"), Timestamp::now())
        .value(Alias::new("error"), message)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    control.write().execute(&update).await?;
    Ok(())
}

/// Deletes every file under `prefix`; failures are only logged (the next cleanup retries).
async fn remove_files(storage: &dyn Storage, prefix: &str) {
    let keys = match storage.keys_with_prefix(prefix).await {
        Ok(keys) => keys,
        Err(error) => {
            tracing::warn!(prefix, %error, "cannot list the files of a backup");
            return;
        }
    };
    for key in keys {
        if let Err(error) = storage.delete(&key).await {
            tracing::warn!(key, %error, "cannot delete a backup file");
        }
    }
}

#[allow(clippy::cast_precision_loss)] // Gauge là f64; số byte và giây không tới 2^53.
fn record_metrics(
    database: &str,
    succeeded: bool,
    seconds: f64,
    success: Option<(u64, Timestamp, usize)>,
) {
    let outcome = if succeeded { "succeeded" } else { "failed" };
    metrics::counter!("backup_runs_total", "outcome" => outcome).increment(1);
    let label = [("database", database.to_owned())];
    metrics::histogram!("backup_duration_seconds", &label).record(seconds);
    if let Some((bytes, at, left_out)) = success {
        metrics::gauge!("backup_size_bytes", &label).set(bytes as f64);
        // Số bảng có dữ liệu mà bản backup mới nhất bỏ lại (không module nào sở hữu); 0 là bản đủ.
        metrics::gauge!("backup_left_out_tables", &label).set(left_out as f64);
        metrics::gauge!("backup_last_success_timestamp_seconds", &label)
            .set(at.as_unix_seconds() as f64);
    }
}

fn describe(error: &Error) -> String {
    match std::error::Error::source(error) {
        Some(source) => format!("{}: {source}", error.message()),
        None => error.message(),
    }
}

/// Wraps a [`BackupSink`] to count the bytes written (backup size).
struct CountingSink<S> {
    inner: S,
    bytes: AtomicU64,
}

#[async_trait::async_trait]
impl<S: BackupSink> BackupSink for CountingSink<S> {
    async fn put(&self, relative: &str, content: ByteStream) -> Result<u64, Error> {
        let written = self.inner.put(relative, content).await?;
        self.bytes.fetch_add(written, Ordering::Relaxed);
        Ok(written)
    }
}

// Lúc job được xếp vào hàng đợi (`created_at` của `kernel_jobs`); không còn dòng thì `None`.
async fn queued_at(database: &Database, id: Uuid) -> Result<Option<Timestamp>, Error> {
    let select = Query::select()
        .column(Alias::new("created_at"))
        .from(Alias::new(crate::job::table_name(crate::builtin::NAME)))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    match database.fresh_connection().query_one(&select).await? {
        Some(row) => Ok(Some(row.try_get("", "created_at")?)),
        None => Ok(None),
    }
}

// Còn hoãn bao lâu: phần chờ còn lại của tiến trình này, nhưng không quá `longest` tính từ lúc job được xếp. `None`:
// chạy ngay.
fn put_off_for(
    left: Duration,
    queued: Option<Timestamp>,
    now: Timestamp,
    longest: Duration,
) -> Option<Duration> {
    let left = match queued {
        Some(queued) => {
            let longest = SignedDuration::try_from(longest).unwrap_or(SignedDuration::MAX);
            let until = Duration::try_from(queued + longest - now).unwrap_or(Duration::ZERO);
            left.min(until)
        }
        None => left,
    };
    (!left.is_zero()).then_some(left)
}

/// Runner of the `kernel.backup` job.
pub(crate) struct BackupRunner(pub Arc<ScheduledBackups>);

#[async_trait::async_trait]
impl JobHandler for BackupRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Tiến trình vừa khởi động (`AUTOXIDE_BACKUP_FIRST_DELAY_MINUTES`): hoãn job tới hết khoảng chờ, không tính lượt.
        // Job của khung giờ này vẫn còn trong hàng đợi nên vẫn chạy trong chu kỳ đầu (khoảng chờ ≤ nửa chu kỳ).
        if let Some(left) = self.0.first_wait_left() {
            // Tính cả từ lúc job được xếp: tiến trình khởi động lại liên tục (crash-loop, deploy dồn dập) thì mỗi tiến
            // trình mới lại muốn chờ — job đã chờ đủ khoảng chờ dài nhất thì chạy, không hoãn mãi.
            let queued = queued_at(&job.database, job.id).await?;
            let longest = self.0.config.first_wait(u16::MAX);
            if let Some(left) = put_off_for(left, queued, Timestamp::now(), longest) {
                tracing::info!(
                    seconds = left.as_secs(),
                    "first scheduled backup after start put off"
                );
                return Err(crate::job::defer::Deferred::by(left).into());
            }
        }
        let outcomes = self.0.run().await?;
        // Một database hỏng: job vẫn xong (lượt sau thử lại theo lịch); lỗi nằm ở sổ, log, số đo.
        // Không thử lại ngay: một lỗi kéo dài (đầy đĩa) sẽ lặp lại mỗi lần thử.
        let failed: Vec<&str> = outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, BackupOutcome::Failed { .. }))
            .map(|(name, _)| name.as_str())
            .collect();
        if !failed.is_empty() {
            tracing::error!(databases = failed.join(","), "scheduled backup failed");
        }
        Ok(())
    }
}

/// A good scheduled backup: what `autoxide upgrade --backup recent` relies on.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GoodBackup {
    pub id: Uuid,
    /// `main` or the placement name.
    pub database: String,
    pub finished_at: Timestamp,
    /// Where it is in the file storage (`kernel/backups/<database>/<id>/`).
    pub storage_prefix: String,
}

/// Newest good backup of every database, newest first. Reads only columns every release since the ledger
/// exists has (an upgrade calls it before migrating).
pub async fn newest_good(control: &Database) -> Result<Vec<GoodBackup>, Error> {
    let select = Query::select()
        .columns(["id", "database_key", "finished_at", "storage_prefix"].map(Alias::new))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("status")).eq("succeeded"))
        .order_by(Alias::new("finished_at"), Order::Desc)
        .to_owned();
    let mut newest: Vec<GoodBackup> = Vec::new();
    // Database chính: lần nâng cấp ghim đúng bản mới nhất, kể cả khi bản sao đọc chưa thấy nó.
    for row in control.fresh_connection().query_all(&select).await? {
        let database: String = row.try_get("", "database_key")?;
        if newest.iter().any(|known| known.database == database) {
            continue;
        }
        newest.push(GoodBackup {
            id: row.try_get("", "id")?,
            database,
            finished_at: row.try_get("", "finished_at")?,
            storage_prefix: row.try_get("", "storage_prefix")?,
        });
    }
    Ok(newest)
}

/// Keeps the backups `ids` until `until` whatever `AUTOXIDE_BACKUP_KEEP` says (an upgrade relies on them as
/// its way back).
pub async fn pin(control: &Database, ids: &[Uuid], until: Timestamp) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let update = Query::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("pinned_until"), until)
        .and_where(Expr::col(Alias::new("id")).is_in(ids.iter().copied()))
        .to_owned();
    control.write().execute(&update).await?;
    Ok(())
}

/// The newest good scheduled backup of one database.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LatestBackup {
    /// Database name (`main` or a placement).
    pub database: String,
    pub finished_at: Timestamp,
    /// Tables that hold rows but belong to no module, left out of that backup (empty: nothing was left out).
    pub left_out: Vec<String>,
}

/// Newest good backup on every database, oldest first, for `autoxide doctor` and the ops backlog.
pub async fn latest_successes(control: &Database) -> Result<Vec<LatestBackup>, Error> {
    let select = Query::select()
        .columns(["database_key", "finished_at", "left_out"].map(Alias::new))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("status")).eq("succeeded"))
        .order_by(Alias::new("finished_at"), Order::Desc)
        .to_owned();
    let mut newest: Vec<LatestBackup> = Vec::new();
    for row in control.read().query_all(&select).await? {
        let database: String = row.try_get("", "database_key")?;
        if newest.iter().any(|known| known.database == database) {
            continue;
        }
        let left_out: Option<String> = row.try_get("", "left_out")?;
        newest.push(LatestBackup {
            database,
            finished_at: row.try_get("", "finished_at")?,
            left_out: left_out
                .map(|tables| tables.split(',').map(str::to_owned).collect())
                .unwrap_or_default(),
        });
    }
    newest.sort_by_key(|latest| latest.finished_at);
    Ok(newest)
}

/// The `kernel.backup_age` check step of `autoxide doctor`.
pub(crate) struct BackupAge {
    pub registry: DatabaseRegistry,
    pub config: BackupConfig,
}

#[async_trait::async_trait]
impl crate::doctor::Probe for BackupAge {
    async fn probe(&self) -> crate::doctor::Finding {
        use crate::doctor::Finding;
        if self.config.interval_hours == 0 {
            return Finding::warning(
                "Scheduled backups are off (AUTOXIDE_BACKUP_INTERVAL_HOURS=0): nothing backs the \
                 data up automatically.",
            )
            .with_hint(format!(
                "Set AUTOXIDE_BACKUP_INTERVAL_HOURS (24 is daily), or run `{program} backup` from \
                 your own scheduler and keep the copies away from this server.",
                program = crate::program::name(),
            ));
        }
        if self.registry.shared_storage().is_none() {
            return Finding::warning(
                "Scheduled backups have nowhere to go: no file storage is configured (module \
                 `files`).",
            )
            .with_hint(format!(
                "Install the `files` module with a directory or S3 bucket, or run `{program} \
                 backup` from your own scheduler and keep the copies away from this server.",
                program = crate::program::name(),
            ));
        }
        let latest = match latest_successes(self.registry.control()).await {
            Ok(latest) => latest,
            Err(error) => return Finding::failed(format!("cannot read kernel_backups: {error}")),
        };
        let databases = match self.registry.databases().await {
            Ok(databases) => databases,
            Err(error) => return Finding::failed(format!("cannot list the databases: {error}")),
        };
        let limit = SignedDuration::from_hours(
            i64::try_from(self.config.interval_hours.saturating_mul(2)).unwrap_or(i64::MAX),
        );
        let now = Timestamp::now();
        let mut old = Vec::new();
        let mut partial = Vec::new();
        for (_, name, _) in &databases {
            let found = latest.iter().find(|known| known.database == *name);
            match found {
                Some(known) if now - known.finished_at <= limit => {}
                Some(known) => old.push(format!(
                    "{name} (last {})",
                    known.finished_at.format("%Y-%m-%d %H:%M UTC")
                )),
                None => old.push(format!("{name} (none yet)")),
            }
            if let Some(known) = found.filter(|known| !known.left_out.is_empty()) {
                partial.push(format!("{name} ({})", known.left_out.join(", ")));
            }
        }
        if old.is_empty() && partial.is_empty() {
            return Finding::ok(format!(
                "Every database has a scheduled backup from the last {} hours.",
                self.config.interval_hours * 2
            ));
        }
        // Cả hai vấn đề cùng lúc thì báo cả hai: bảng bị bỏ ở một database không che việc database khác không có bản nào.
        let mut problems = Vec::new();
        let mut hints = Vec::new();
        if !old.is_empty() {
            problems.push(format!(
                "No scheduled backup in the last {} hours for: {}.",
                self.config.interval_hours * 2,
                old.join(", ")
            ));
            hints.push(String::from(
                "Check that a process with AUTOXIDE_PROCESS_ROLE=all or worker runs, and read the `error` of the \
                 newest row of `kernel_backups` (or the log line `backup failed`); a new installation gets its first \
                 backup within AUTOXIDE_BACKUP_INTERVAL_HOURS.",
            ));
        }
        if !partial.is_empty() {
            problems.push(format!(
                "The newest scheduled backup left out tables that hold rows but belong to no module: {}.",
                partial.join("; ")
            ));
            hints.push(format!(
                "Their data is NOT in the backup. Turn on (or add back to the binary) the module that owns them, or \
                 drop them if the data is not needed; `{program} backup` lists them too.", program = crate::program::name(),
            ));
        }
        Finding::warning(problems.join(" ")).with_hint(hints.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vòng sau bắt đầu từ database chưa từng thử, rồi lần thử cũ nhất — không theo thứ tự cố định của sổ.
    #[test]
    fn vong_sao_luu_bat_dau_tu_database_bi_bo_lo_lau_nhat() {
        let database = |name: &str| ((), name.to_owned(), Database::detached());
        let tried = |name: &str, hours: i64| {
            (name.to_owned(), Timestamp::now() - SignedDuration::from_hours(hours))
        };
        let databases = vec![database("main"), database("eu"), database("new"), database("us")];
        let attempts = [tried("main", 1), tried("eu", 30), tried("us", 5)];
        let order: Vec<String> =
            oldest_first(databases, &attempts).into_iter().map(|(_, name, _)| name).collect();
        assert_eq!(order, ["new", "eu", "us", "main"]);
    }

    // Hoãn theo tiến trình, nhưng không quá khoảng chờ dài nhất tính từ lúc job được xếp (chống khởi động lại liên tục).
    #[test]
    fn khong_hoan_qua_khoang_cho_dai_nhat_tu_luc_xep_job() {
        let now = Timestamp::now();
        let minutes = |n: u64| Duration::from_secs(n * 60);
        let ago = |n: i64| Some(now - SignedDuration::from_mins(n));
        assert_eq!(put_off_for(minutes(10), ago(0), now, minutes(12)), Some(minutes(10)));
        assert_eq!(put_off_for(minutes(10), ago(5), now, minutes(12)), Some(minutes(7)));
        assert_eq!(put_off_for(minutes(10), ago(60), now, minutes(12)), None);
        assert_eq!(put_off_for(minutes(10), None, now, minutes(12)), Some(minutes(10)));
    }
}
