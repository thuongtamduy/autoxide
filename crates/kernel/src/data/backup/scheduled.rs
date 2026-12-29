//! Scheduled backups: the `kernel.backup` job of the `kernel` module creates a backup of the database through
//! the same path as `autoxide backup` ([`write_backup_with`]), writes it to the file store under
//! `kernel/backups/main/<id>/`, then keeps only the newest `AUTOXIDE_BACKUP_KEEP` good backups.
//!
//! The ledger of backup runs is the control-plane table `kernel_backups`. The `active_key`
//! column holds the database name ([`MAIN`]) while a run is in progress and `NULL` when done; a unique index on it
//! prevents two concurrent runs even with many workers (multiple `NULL`s are allowed on both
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

use super::{
    BACKUP_PREFIX, BackupOptions, BackupSink, StorageSink, UnownedTables, write_backup_with,
};
use crate::database::Database;
use crate::error::Error;
use crate::job::backlog::MAIN;
use crate::job::{JobContext, JobHandler};
use crate::storage::Storage;
use crate::stream::ByteStream;
use crate::tenancy::DatabaseRegistry;

/// Job kind (and schedule name).
pub const BACKUP_JOB: &str = "kernel.backup";
/// Maximum run time of one run.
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

/// Result of one run.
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
    /// Another run is already in progress.
    AlreadyRunning,
}

/// Scheduled backups.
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

    /// One round: backs the database up, with a row in the ledger. A failure before the copy starts (no file store,
    /// module not started, the ledger cannot be written) is an `Err`.
    pub async fn run(&self) -> Result<BackupOutcome, Error> {
        let storage = self.registry.shared_storage().ok_or_else(|| {
            Error::internal(
                "scheduled backups need a file storage (module `files`): install it, or set \
                 AUTOXIDE_BACKUP_INTERVAL_HOURS=0",
            )
        })?;
        // Cả module tắt (chế độ "nghỉ"): bản sao chỉ nhận migration đã áp ở nguồn, nên bảng của module tắt đi theo
        // nếu database đã có bảng đó, và không sinh ra nếu chưa từng chạy nó — như `autoxide backup`.
        let (modules, _) = self.setup.tenant_tables()?;
        let migrator = self.setup.backup_migrator()?;
        self.back_up(self.registry.control(), &modules, migrator, storage).await
    }

    async fn back_up(
        &self,
        control: &Database,
        modules: &[&'static str],
        migrator: &crate::migration::Migrator,
        storage: Arc<dyn Storage>,
    ) -> Result<BackupOutcome, Error> {
        let Some(id) = open(control).await? else {
            tracing::warn!("a backup of this database is already running");
            return Ok(BackupOutcome::AlreadyRunning);
        };
        let prefix = prefix_of(id);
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
        let options = BackupOptions::default()
            .with_unowned(UnownedTables::LeaveOut)
            .with_pace(self.config.pace_for(control.backend()));
        let work = write_backup_with(control, migrator, modules, files, &sink, &scratch, options);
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
                record_metrics(true, elapsed, Some((bytes, finished, left_out.len())));
                tracing::info!(backup_id = %id, size_bytes = bytes, "backup done");
                if let Err(error) = self.prune(control, storage.as_ref()).await {
                    tracing::warn!(%error, "could not delete old backups");
                }
                Ok(BackupOutcome::Succeeded { id, size_bytes: bytes })
            }
            Err(error) => {
                let message = describe(&error);
                fail(control, id, &message).await?;
                record_metrics(false, elapsed, None);
                tracing::error!(backup_id = %id, error = %message, "backup failed");
                // Phần đã ghi của bản hỏng: dọn luôn, không để nằm lại chiếm chỗ.
                remove_files(storage.as_ref(), &prefix).await;
                Ok(BackupOutcome::Failed { id, error: message })
            }
        }
    }

    /// Keeps only the newest `keep` `succeeded` backups; deletes the files and rows of older
    /// ones, plus every `failed` run older than the oldest retained one. Always keeps the newest good
    /// backup.
    async fn prune(&self, control: &Database, storage: &dyn Storage) -> Result<(), Error> {
        // Bản đang ghim (lần nâng cấp dựa vào nó làm đường lui) không bị xoá tới khi hết hạn.
        let select = Query::select()
            .columns([Alias::new("id"), Alias::new("status"), Alias::new("storage_prefix")])
            .from(Alias::new(TABLE))
            .and_where(Expr::col(Alias::new("database_key")).eq(MAIN))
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

// Số ngẫu nhiên cho jitter; không lấy được thì không jitter (vẫn chờ đủ độ trễ).
fn random_u16() -> u16 {
    let mut bytes = [0u8; 2];
    match getrandom::fill(&mut bytes) {
        Ok(()) => u16::from_le_bytes(bytes),
        Err(_) => 0,
    }
}

/// Storage prefix of one backup.
pub fn prefix_of(id: Uuid) -> String {
    format!("{BACKUP_PREFIX}{MAIN}/{id}/")
}

/// Opens a `running` run; `None` when another run is in progress. A dead run (heartbeat too old)
/// is marked `failed` first.
async fn open(control: &Database) -> Result<Option<Uuid>, Error> {
    let now = Timestamp::now();
    let stale = Query::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), "failed")
        .value(Alias::new("active_key"), Option::<String>::None)
        .value(Alias::new("finished_at"), now)
        .value(Alias::new("error"), "the process making this backup stopped before it finished")
        .and_where(Expr::col(Alias::new("active_key")).eq(MAIN))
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
            MAIN.into(),
            "running".into(),
            MAIN.into(),
            prefix_of(id).into(),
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
fn record_metrics(succeeded: bool, seconds: f64, success: Option<(u64, Timestamp, usize)>) {
    let outcome = if succeeded { "succeeded" } else { "failed" };
    metrics::counter!("backup_runs_total", "outcome" => outcome).increment(1);
    let label = [("database", MAIN)];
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
        // Bản backup hỏng: job vẫn xong (lượt sau thử lại theo lịch); lỗi nằm ở sổ, log, số đo.
        // Không thử lại ngay: một lỗi kéo dài (đầy đĩa) sẽ lặp lại mỗi lần thử.
        self.0.run().await.map(drop)
    }
}

/// A good scheduled backup: what `autoxide upgrade --backup recent` relies on.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GoodBackup {
    pub id: Uuid,
    pub finished_at: Timestamp,
    /// Where it is in the file storage (`kernel/backups/main/<id>/`).
    pub storage_prefix: String,
}

/// The newest good backup, if any. Reads only columns every release since the ledger
/// exists has (an upgrade calls it before migrating).
pub async fn newest_good(control: &Database) -> Result<Option<GoodBackup>, Error> {
    let select = Query::select()
        .columns(["id", "finished_at", "storage_prefix"].map(Alias::new))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("database_key")).eq(MAIN))
        .and_where(Expr::col(Alias::new("status")).eq("succeeded"))
        .order_by(Alias::new("finished_at"), Order::Desc)
        .to_owned();
    // Database chính: lần nâng cấp ghim đúng bản mới nhất, kể cả khi bản sao đọc chưa thấy nó.
    let Some(row) = control.fresh_connection().query_one(&select).await? else { return Ok(None) };
    Ok(Some(GoodBackup {
        id: row.try_get("", "id")?,
        finished_at: row.try_get("", "finished_at")?,
        storage_prefix: row.try_get("", "storage_prefix")?,
    }))
}

/// Keeps the backup `id` until `until` whatever `AUTOXIDE_BACKUP_KEEP` says (an upgrade relies on it as its way
/// back).
pub async fn pin(control: &Database, id: Uuid, until: Timestamp) -> Result<(), Error> {
    let update = Query::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("pinned_until"), until)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    control.write().execute(&update).await?;
    Ok(())
}

/// The newest good scheduled backup.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LatestBackup {
    pub finished_at: Timestamp,
    /// Tables that hold rows but belong to no module, left out of that backup (empty: nothing was left out).
    pub left_out: Vec<String>,
}

/// The newest good backup, for `autoxide doctor` and the ops backlog.
pub async fn latest_success(control: &Database) -> Result<Option<LatestBackup>, Error> {
    let select = Query::select()
        .columns(["finished_at", "left_out"].map(Alias::new))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("database_key")).eq(MAIN))
        .and_where(Expr::col(Alias::new("status")).eq("succeeded"))
        .order_by(Alias::new("finished_at"), Order::Desc)
        .to_owned();
    let Some(row) = control.read().query_one(&select).await? else { return Ok(None) };
    let left_out: Option<String> = row.try_get("", "left_out")?;
    Ok(Some(LatestBackup {
        finished_at: row.try_get("", "finished_at")?,
        left_out: left_out
            .map(|tables| tables.split(',').map(str::to_owned).collect())
            .unwrap_or_default(),
    }))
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
        let latest = match latest_success(self.registry.control()).await {
            Ok(latest) => latest,
            Err(error) => return Finding::failed(format!("cannot read kernel_backups: {error}")),
        };
        let hours = self.config.interval_hours.saturating_mul(2);
        let limit = SignedDuration::from_hours(i64::try_from(hours).unwrap_or(i64::MAX));
        // Cả hai vấn đề cùng lúc thì báo cả hai.
        let mut problems = Vec::new();
        let mut hints = Vec::new();
        if latest.as_ref().is_none_or(|known| Timestamp::now() - known.finished_at > limit) {
            let last = latest.as_ref().map_or_else(
                || "none yet".to_owned(),
                |known| format!("last {}", known.finished_at.format("%Y-%m-%d %H:%M UTC")),
            );
            problems.push(format!("No scheduled backup in the last {hours} hours ({last})."));
            hints.push(String::from(
                "Check that a process with AUTOXIDE_PROCESS_ROLE=all or worker runs, and read the `error` of the \
                 newest row of `kernel_backups` (or the log line `backup failed`); a new installation gets its first \
                 backup within AUTOXIDE_BACKUP_INTERVAL_HOURS.",
            ));
        }
        if let Some(known) = latest.filter(|known| !known.left_out.is_empty()) {
            problems.push(format!(
                "The newest scheduled backup left out tables that hold rows but belong to no module: {}.",
                known.left_out.join(", ")
            ));
            hints.push(format!(
                "Their data is NOT in the backup. Turn on (or add back to the binary) the module that owns them, or \
                 drop them if the data is not needed; `{program} backup` lists them too.",
                program = crate::program::name(),
            ));
        }
        if problems.is_empty() {
            return Finding::ok(format!(
                "There is a scheduled backup from the last {hours} hours."
            ));
        }
        Finding::warning(problems.join(" ")).with_hint(hints.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
