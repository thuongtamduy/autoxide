//! The job `kernel.run_import`: reads the file row by row, checks each row, writes batches, and keeps the progress
//! with each batch so a run started again after a crash goes on where the last batch committed.
//!
//! Every transaction that settles rows first moves the run's progress forward with a guarded update (`status =
//! 'running'` and the progress it started from): a cancel that committed in between, or a second runner, makes it
//! touch no row, and the batch is not written.

use std::collections::BTreeMap;
use std::sync::Arc;

use uuid::Uuid;

use super::groups::{GroupScan, Grouping};
use super::handler::AnyRow;
use super::message::{Failure, StoredMessage};
use super::rows::{ChunkRow, ErrorRow, ImportRunRow};
use super::service::{ImportFinished, ImportService, OPEN, RunImport, importer_not_found, subject};
use super::source::{Format, RowReader, SourceRow};
use super::{CatalogImporter, Erased, ImportBatch, ImportColumn, ImportContext, ImportRow};
use crate::access::PrincipalSnapshot;
use crate::db::{Queries as _, TenantKey, TenantTx};
use crate::error::{Error, FieldError};
use crate::event::Actor;
use crate::job::{JobContext, JobHandler};
use crate::tenancy::TenantContext;
use crate::time::Timestamp;

/// Rows checked and written together. The person is checked again before each batch, so someone whose access is
/// revoked mid-run gets at most one batch more written.
//
// Vì sao 200: đo 100k dòng (bản debug, máy 4 nhân): lô 50 / 100 / 200 / 500 mất Postgres 2,6 / 2,1 / 1,6 / 1,2 giây,
// SQLite 1,8 / 1,3 / 1,1 / 0,9 giây. 200 lấy gần hết lợi của lô lớn mà mỗi lần kiểm lại người nhập (vài câu truy vấn
// của module auth) chỉ còn 1/4 so với lô 50, và người bị thu hồi quyền ghi thêm được nhiều nhất 200 dòng. Lý do:
// `docs/DECISIONS.md`, mục Nhập dữ liệu hàng loạt.
pub(crate) const BATCH_ROWS: usize = 200;

/// How long a run the tenant's plan blocks waits before it checks again.
const PLAN_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

/// The longest column name and error code kept (the columns are `VARCHAR(128)`; Postgres refuses longer).
const MAX_NAME: usize = 128;

/// `text` cut to `MAX_NAME` characters.
fn short(text: &str) -> String {
    text.chars().take(MAX_NAME).collect()
}

/// The runner of `kernel.run_import`.
pub(crate) struct ImportRunner(pub(crate) Arc<ImportService>);

/// One problem of one row, to keep in `kernel_import_errors`.
#[derive(Debug, Clone)]
pub(super) struct RowError {
    column: Option<String>,
    code: String,
    sentence: StoredMessage,
}

impl RowError {
    /// The problems `error` reports about a row: one per field, or one for the whole row.
    pub(super) fn from_error(error: &Error) -> Result<Vec<RowError>, Error> {
        if error.fields().is_empty() {
            return Ok(vec![RowError {
                column: None,
                code: error.code().to_owned(),
                sentence: StoredMessage::of(error)?,
            }]);
        }
        Self::from_fields(error.fields())
    }

    fn from_fields(fields: &[FieldError]) -> Result<Vec<RowError>, Error> {
        fields
            .iter()
            .map(|field| {
                Ok(RowError {
                    column: Some(field.field.clone()),
                    code: field.code.clone(),
                    sentence: StoredMessage::of_field(field)?,
                })
            })
            .collect()
    }
}

/// A row of the batch after checking.
pub(super) enum Outcome {
    Valid(AnyRow),
    Invalid(Vec<RowError>),
}

pub(super) struct Entry {
    pub(super) number: u64,
    /// The number of the first row of its group; its own number when the importer does not group rows.
    pub(super) group: u64,
    pub(super) outcome: Outcome,
}

impl Entry {
    pub(super) fn valid(&self) -> Option<&AnyRow> {
        match &self.outcome {
            Outcome::Valid(row) => Some(row),
            Outcome::Invalid(_) => None,
        }
    }
}

/// Why a run stopped before its end.
enum Stop {
    /// The run was cancelled, or another runner moved it: leave it as it is.
    Gone,
    /// The whole run fails (the file cannot be read, a required column is missing…).
    Fail(Failure),
    /// A passing problem (database, server): the job runs again and goes on after the last committed batch.
    Retry(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Stop::Retry(error)
    }
}

/// The whole run fails with `error`: its code and sentence are what the person reads.
fn failed(error: &Error) -> Stop {
    Failure::of(error).map_or_else(Stop::Retry, Stop::Fail)
}

/// An error about the file itself (its content): the whole run fails, retrying cannot help.
fn file_error(error: Error) -> Stop {
    if error.kind() == crate::error::ErrorKind::Validation {
        Failure::unreadable_file(&error).map_or_else(Stop::Retry, Stop::Fail)
    } else {
        Stop::Retry(error)
    }
}

/// A server-side error (retry the job) rather than a problem of the row.
pub(super) fn is_server_error(error: &Error) -> bool {
    error.kind().status() >= 500
}

/// The progress of a run, as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Progress {
    read: i64,
    valid: i64,
    failed: i64,
    written: i64,
    errors: i64,
}

impl Progress {
    fn of(row: &ImportRunRow) -> Self {
        Progress {
            read: row.rows_read,
            valid: row.rows_valid,
            failed: row.rows_failed,
            written: row.rows_written,
            errors: row.errors_stored,
        }
    }
}

/// One run of the job over one import.
struct Run<'a> {
    service: &'a ImportService,
    tenant: TenantContext,
    row: ImportRunRow,
    found: CatalogImporter,
    handler: Arc<dyn Erased>,
    context: ImportContext,
    progress: Progress,
    /// The person who started the run, as snapshotted then: checked again before each batch.
    snapshot: PrincipalSnapshot,
}

#[async_trait::async_trait]
impl JobHandler for ImportRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: RunImport =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant =
            job.tenant.clone().ok_or_else(|| Error::internal("an import job without a tenant"))?;
        let Some(mut run) = Run::start(&self.0, tenant, &payload).await? else {
            return Ok(());
        };
        match run.go().await {
            Ok(()) => Ok(()),
            Err(Stop::Gone) => Ok(()),
            Err(Stop::Fail(failure)) => run.fail(&failure).await,
            Err(Stop::Retry(error)) => Err(error),
        }
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        tracing::warn!(error, "import job gave up");
        let (Ok(payload), Some(tenant)) =
            (serde_json::from_value::<RunImport>(job.payload.clone()), job.tenant.clone())
        else {
            return;
        };
        let reason = Error::unavailable(
            "import_job_failed",
            "The import stopped after repeated errors on the server; start it again.",
        );
        let failure = match Failure::of(&reason) {
            Ok(failure) => failure,
            Err(error) => return tracing::error!(error = %error, "cannot describe a failed import"),
        };
        if let Err(error) = fail_import(&self.0, &tenant, &payload, &failure).await {
            tracing::warn!(import_id = %payload.import_id, error = %error, "cannot mark a failed import");
        }
    }
}

/// Marks import `payload.import_id` failed (if it has not ended), deletes its file and records the event.
async fn fail_import(
    service: &ImportService,
    tenant: &TenantContext,
    payload: &RunImport,
    failure: &Failure,
) -> Result<(), Error> {
    let id = payload.import_id;
    let transaction = tenant.db().begin_write().await?;
    let now = Timestamp::now();
    let failed = transaction
        .update::<ImportRunRow>()
        .set(ImportRunRow::STATUS, "failed".to_owned())
        .set(ImportRunRow::ERROR_CODE, Some(failure.code.clone()))
        .set(ImportRunRow::ERROR_MESSAGE, Some(failure.sentence.message.clone()))
        .set(ImportRunRow::ERROR_PARAMS, failure.sentence.params.clone())
        .set(ImportRunRow::FINISHED_AT, Some(now))
        .set(ImportRunRow::UPDATED_AT, now)
        .filter(ImportRunRow::ID.eq(id))
        .filter(ImportRunRow::STATUS.is_in(OPEN.map(str::to_owned)))
        .returning()
        .await?;
    let Some(row) = failed.into_iter().next() else {
        return transaction.rollback().await;
    };
    transaction.delete::<ChunkRow>().filter(ChunkRow::IMPORT_ID.eq(id)).exec().await?;
    let event = finished(&row);
    let actor = Actor::from(&payload.principal.restore());
    service.outbox().record(&transaction, tenant, actor, subject(id), &event).await?;
    transaction.commit().await?;
    tracing::info!(import_id = %id, code = failure.code, "import failed");
    Ok(())
}

/// The event of a run that ended as `row` says.
fn finished(row: &ImportRunRow) -> ImportFinished {
    ImportFinished {
        import_id: row.id,
        importer: row.importer.clone(),
        status: row.status.clone(),
        dry_run: row.dry_run,
        rows_read: row.rows_read,
        rows_valid: row.rows_valid,
        rows_failed: row.rows_failed,
        rows_written: row.rows_written,
        error_code: row.error_code.clone(),
        requested_by: Some(row.created_by),
    }
}

/// Which column of the file holds each declared column (`None`: not in the file), from the header and `mapping`.
fn resolve(
    columns: &[ImportColumn],
    header: &[String],
    mapping: &BTreeMap<String, String>,
) -> Result<Vec<Option<usize>>, Stop> {
    let mut found: Vec<Option<usize>> = vec![None; columns.len()];
    for (index, title) in header.iter().enumerate() {
        let title = title.trim();
        let target = match mapping.get(title) {
            Some(target) => target.clone(),
            None => title.to_lowercase(),
        };
        let Some(position) = columns.iter().position(|column| column.name() == target) else {
            continue;
        };
        if found[position].is_some() {
            return Err(failed(
                &Error::conflict(
                    "import_duplicate_column",
                    "Column `{column}` appears twice in the header of the file.",
                )
                .with_param("column", target),
            ));
        }
        found[position] = Some(index);
    }
    let missing: Vec<&str> = columns
        .iter()
        .zip(&found)
        .filter(|(column, at)| column.is_required() && at.is_none())
        .map(|(column, _)| column.name())
        .collect();
    if !missing.is_empty() {
        let missing: Vec<String> = missing.iter().map(|name| format!("`{name}`")).collect();
        return Err(failed(
            &Error::conflict(
                "import_missing_columns",
                "The header of the file has no column {columns}: name the columns in the first row, or map them with \
                 `mapping`.",
            )
            .with_param("columns", missing.join(", ")),
        ));
    }
    Ok(found)
}

impl<'a> Run<'a> {
    /// The run of `payload`, marked `running`; `None` when there is nothing to do (it ended, or is gone).
    async fn start(
        service: &'a ImportService,
        tenant: TenantContext,
        payload: &RunImport,
    ) -> Result<Option<Run<'a>>, Error> {
        let id = payload.import_id;
        // `read_latest`: quyết "còn việc hay không" phải đọc bản vừa commit (bản sao trễ có thể chưa thấy huỷ).
        let Some(row) = tenant
            .db()
            .read_latest()
            .find::<ImportRunRow>()
            .filter(ImportRunRow::ID.eq(id))
            .one()
            .await?
        else {
            return Ok(None);
        };
        if !matches!(row.status.as_str(), "queued" | "running") {
            return Ok(None);
        }
        let Some((found, handler)) = service.registry().get(&row.importer)? else {
            let failure = Failure::of(&importer_not_found(&row.importer))?;
            fail_import(service, &tenant, payload, &failure).await?;
            return Ok(None);
        };
        let transaction = tenant.db().begin_write().await?;
        let now = Timestamp::now();
        let started = transaction
            .update::<ImportRunRow>()
            .set(ImportRunRow::STATUS, "running".to_owned())
            .set(ImportRunRow::STARTED_AT, Some(row.started_at.unwrap_or(now)))
            .set(ImportRunRow::UPDATED_AT, now)
            .filter(ImportRunRow::ID.eq(id))
            .filter(ImportRunRow::STATUS.is_in(["queued".to_owned(), "running".to_owned()]))
            .returning()
            .await?;
        transaction.commit().await?;
        let Some(row) = started.into_iter().next() else { return Ok(None) };
        // Quyền thật được kiểm lại trước mỗi lô trong `go`; tới đó chỉ là bản chụp.
        let context =
            ImportContext::new(tenant.clone(), payload.principal.restore(), id, row.dry_run);
        let progress = Progress::of(&row);
        let snapshot = payload.principal.clone();
        Ok(Some(Run { service, tenant, row, found, handler, context, progress, snapshot }))
    }

    fn format(&self) -> Format {
        Format::parse(&self.row.format).unwrap_or(Format::Csv)
    }

    /// Opens the file and reads its header: the reader and the column of each declared column.
    async fn open(&self) -> Result<(RowReader, Vec<Option<usize>>), Stop> {
        let mut reader = RowReader::open(
            &self.tenant,
            self.row.id,
            self.format(),
            self.service.settings().max_bytes,
        )
        .await
        .map_err(file_error)?;
        let Some((_, header)) = reader.next().await.map_err(file_error)? else {
            return Err(failed(&Error::conflict(
                "import_empty_file",
                "The file has no header row: put the column names in the first row.",
            )));
        };
        let mapping: BTreeMap<String, String> =
            serde_json::from_str(&self.row.mapping).unwrap_or_default();
        let columns = resolve(self.found.declared.columns(), &header, &mapping)?;
        Ok((reader, columns))
    }

    /// The tenant's plan still has the importer's module (and the tenant is not read-only, when writing); a blocked
    /// run is put off without counting an attempt, like a job of the module itself.
    async fn plan_allows(&self) -> Result<(), Stop> {
        let allowed = self
            .service
            .entitlements()
            .admit_module(self.tenant.id(), self.found.module, !self.row.dry_run)
            .await;
        match allowed {
            Ok(()) => Ok(()),
            Err(error) if matches!(error.code(), "module_not_enabled" | "tenant_read_only") => {
                tracing::info!(import_id = %self.row.id, code = error.code(), "import put off by the plan");
                Err(Stop::Retry(crate::job::defer::Deferred::by(PLAN_WAIT).into()))
            }
            Err(error) => Err(Stop::Retry(error)),
        }
    }

    /// The person who started the run may still import (their account, the API key or OAuth grant it was started
    /// with, the importer's permission): the run then goes on with what they may do now; otherwise it fails with
    /// `actor_revoked` / `credential_revoked` / `permission_revoked` before writing anything more.
    async fn recheck(&mut self) -> Result<(), Stop> {
        match self.service.recheck(&self.tenant, &self.snapshot, &self.found).await {
            Ok(principal) => {
                self.context.set_principal(principal);
                Ok(())
            }
            Err(error)
                if matches!(
                    error.code(),
                    crate::access::ACTOR_REVOKED
                        | crate::access::CREDENTIAL_REVOKED
                        | crate::access::PERMISSION_REVOKED
                ) =>
            {
                tracing::info!(import_id = %self.row.id, code = error.code(), "import stopped: its person may no longer import");
                Err(failed(&error))
            }
            Err(error) => Err(Stop::Retry(error)),
        }
    }

    async fn go(&mut self) -> Result<(), Stop> {
        self.plan_allows().await?;
        if self.row.total_rows.is_none() {
            self.count().await?;
        }
        let (mut reader, columns) = self.open().await?;
        // Chạy lại sau sự cố: bỏ qua các dòng đã xử lý ở lô đã commit.
        for _ in 0..self.progress.read {
            if reader.next().await.map_err(file_error)?.is_none() {
                break;
            }
        }
        let grouping = Grouping::of(&self.found, &columns);
        // Dòng đầu của nhóm kế tiếp, đã đọc để biết nhóm trước đã hết.
        let mut ahead: Option<SourceRow> = None;
        loop {
            let mut batch: Vec<SourceRow> = Vec::with_capacity(BATCH_ROWS);
            batch.extend(ahead.take());
            while let Some(row) = reader.next().await.map_err(file_error)? {
                // Đủ lô thì chỉ nhận thêm phần còn lại của nhóm đang dở: một nhóm luôn nằm trọn trong một lô, nên tiến độ đã commit
                // (và lần chạy lại sau sự cố) không bao giờ đứng giữa nhóm.
                let joins = |last| grouping.is_some_and(|grouping| grouping.joins(last, &row));
                if batch.len() >= BATCH_ROWS && !batch.last().is_some_and(joins) {
                    ahead = Some(row);
                    break;
                }
                batch.push(row);
            }
            if batch.is_empty() {
                break;
            }
            self.plan_allows().await?;
            // Kiểm lại trước MỖI lô, kể cả lô đầu (đầu job): quyền bị thu hồi giữa chừng dừng lượt trước lô kế tiếp,
            // không ghi tiếp tới hết file.
            self.recheck().await?;
            let entries = self.check(&columns, grouping, batch).await?;
            self.settle(&entries).await?;
        }
        self.succeed().await
    }

    /// Counts the data rows (refusing a file over `AUTOXIDE_IMPORT_MAX_ROWS`) and checks the header, before any
    /// row is written.
    async fn count(&mut self) -> Result<(), Stop> {
        let (mut reader, columns) = self.open().await?;
        let mut groups = Grouping::of(&self.found, &columns).map(GroupScan::new);
        let max = self.service.settings().max_rows;
        let mut total: u64 = 0;
        while let Some(row) = reader.next().await.map_err(file_error)? {
            if let Some(groups) = &mut groups {
                groups.add(&row).map_err(|error| failed(&error))?;
            }
            total += 1;
            if total > max {
                return Err(failed(
                    &Error::conflict(
                        "import_too_many_rows",
                        "The file has more than {max} rows (`AUTOXIDE_IMPORT_MAX_ROWS`): split it into smaller files.",
                    )
                    .with_param("max", max),
                ));
            }
        }
        let total = i64::try_from(total).map_err(Error::internal)?;
        let transaction = self.tenant.db().begin_write().await?;
        let changed = transaction
            .update::<ImportRunRow>()
            .set(ImportRunRow::TOTAL_ROWS, Some(total))
            .set(ImportRunRow::UPDATED_AT, Timestamp::now())
            .filter(ImportRunRow::ID.eq(self.row.id))
            .filter(ImportRunRow::STATUS.eq("running".to_owned()))
            .exec()
            .await?;
        transaction.commit().await?;
        if changed == 0 {
            return Err(Stop::Gone);
        }
        self.row.total_rows = Some(total);
        Ok(())
    }

    /// Checks every row of `batch`: the declared types first, then the importer; then each group as a whole.
    async fn check(
        &self,
        columns: &[Option<usize>],
        grouping: Option<Grouping>,
        batch: Vec<SourceRow>,
    ) -> Result<Vec<Entry>, Stop> {
        let declared = self.found.declared.columns();
        let mut entries: Vec<Entry> = Vec::with_capacity(batch.len());
        let mut groups: Vec<u64> = Vec::with_capacity(batch.len());
        for (index, row) in batch.iter().enumerate() {
            let previous = index.checked_sub(1).map(|before| (&batch[before], groups[before]));
            let joined = previous
                .filter(|(before, _)| grouping.is_some_and(|grouping| grouping.joins(before, row)));
            groups.push(joined.map_or(row.0, |(_, group)| group));
        }
        for ((number, mut cells), group) in batch.into_iter().zip(groups) {
            let raw = columns
                .iter()
                .map(|at| at.and_then(|index| cells.get_mut(index).map(std::mem::take)))
                .collect();
            let outcome = match ImportRow::checked(number, declared, raw) {
                Err(problems) => Outcome::Invalid(RowError::from_fields(&problems)?),
                Ok(row) => match self.handler.check(&self.context, &row).await {
                    Ok(valid) => Outcome::Valid(valid),
                    Err(error) if is_server_error(&error) => return Err(Stop::Retry(error)),
                    Err(error) => Outcome::Invalid(RowError::from_error(&error)?),
                },
            };
            entries.push(Entry { number, group, outcome });
        }
        if grouping.is_some() {
            super::groups::check(self.handler.as_ref(), &self.context, &mut entries).await?;
        }
        Ok(entries)
    }

    /// Settles `entries`: writes the valid rows (unless a dry run) and keeps the errors, with the progress, in one
    /// transaction. When the write fails because of a row, writes the rows one (or one group) at a time.
    async fn settle(&mut self, entries: &[Entry]) -> Result<(), Stop> {
        let any_valid = entries.iter().any(|entry| entry.valid().is_some());
        if self.row.dry_run || !any_valid {
            return self.commit(entries, &[], false).await;
        }
        match self.commit(entries, &[], true).await {
            Err(Stop::Retry(error)) if !is_server_error(&error) => {
                tracing::info!(import_id = %self.row.id, code = error.code(), "import batch refused, writing its rows one by one");
                self.one_by_one(entries).await
            }
            other => other,
        }
    }

    /// Settles `entries` in segments that each end with one valid row (or one valid group), so what the module refuses is
    /// reported alone.
    async fn one_by_one(&mut self, entries: &[Entry]) -> Result<(), Stop> {
        let (mut start, mut end) = (0, 0);
        for group in entries.chunk_by(|one, next| one.group == next.group) {
            end += group.len();
            // Nhóm luôn đúng cả hay sai cả (`groups::check`): dòng đầu nói cho cả nhóm.
            if group[0].valid().is_none() {
                continue;
            }
            let segment = &entries[start..end];
            match self.commit(segment, &[], true).await {
                Err(Stop::Retry(error)) if !is_server_error(&error) => {
                    let numbers = group.iter().map(|entry| entry.number);
                    let errors = RowError::from_error(&error)?;
                    let refused = super::groups::refused(numbers, group[0].number, &errors)?;
                    self.commit(segment, &refused, false).await?;
                }
                other => other?,
            }
            start = end;
        }
        if start < entries.len() {
            self.commit(&entries[start..], &[], false).await?;
        }
        Ok(())
    }

    /// One transaction settling `entries`: the progress (guarded), the valid rows when `write`, the errors (with
    /// `refused`: valid rows the module refused to write, counted as failed).
    async fn commit(
        &mut self,
        entries: &[Entry],
        refused: &[(u64, Vec<RowError>)],
        write: bool,
    ) -> Result<(), Stop> {
        let refused_numbers: Vec<u64> = refused.iter().map(|(number, _)| *number).collect();
        let valid: Vec<&AnyRow> = entries
            .iter()
            .filter(|entry| !refused_numbers.contains(&entry.number))
            .filter_map(Entry::valid)
            .collect();
        let mut problems: Vec<(u64, &[RowError])> = Vec::new();
        for entry in entries {
            if let Outcome::Invalid(errors) = &entry.outcome {
                problems.push((entry.number, errors));
            }
        }
        for (number, errors) in refused {
            problems.push((*number, errors));
        }
        problems.sort_by_key(|(number, _)| *number);
        let before = self.progress;
        let count = |value: usize| i64::try_from(value).unwrap_or(i64::MAX);
        let mut after = Progress {
            read: before.read + count(entries.len()),
            valid: before.valid + count(valid.len()),
            failed: before.failed + count(problems.len()),
            written: before.written + if write { count(valid.len()) } else { 0 },
            errors: before.errors,
        };
        let max_errors = i64::try_from(self.service.settings().max_errors).unwrap_or(i64::MAX);
        let mut stored = Vec::new();
        for (number, errors) in &problems {
            for error in *errors {
                if after.errors >= max_errors {
                    break;
                }
                after.errors += 1;
                stored.push(ErrorRow {
                    tenant_id: TenantKey::new(self.tenant.id()),
                    import_id: self.row.id,
                    seq: after.errors,
                    row_number: i64::try_from(*number).unwrap_or(i64::MAX),
                    column_name: error.column.as_deref().map(short),
                    code: short(&error.code),
                    message: error.sentence.message.clone(),
                    params: error.sentence.params.clone(),
                });
            }
        }
        let batch = ImportBatch::new(
            self.row.id,
            entries.first().map_or(0, |entry| entry.number),
            valid.len(),
        );
        if write {
            self.handler.before_write(&self.context, &batch, &valid).await?;
        }
        let result =
            self.transaction(before, after, &stored, write.then_some(valid.as_slice())).await;
        // Lượt đã bị huỷ hay một bên chạy khác đã đi tiếp (`Gone`): chỗ giữ cùng tên lô có thể là của bên kia (đã xác
        // nhận) — không trả; chỗ giữ chưa xác nhận tự hết hạn.
        if write && !matches!(result, Err(Stop::Gone)) {
            let committed = result.is_ok();
            if let Err(error) = self.handler.after_write(&self.context, &batch, committed).await {
                tracing::warn!(import_id = %self.row.id, error = %error, "import batch: after_write failed");
            }
        }
        result?;
        self.progress = after;
        Ok(())
    }

    async fn transaction(
        &self,
        before: Progress,
        after: Progress,
        stored: &[ErrorRow],
        rows: Option<&[&AnyRow]>,
    ) -> Result<(), Stop> {
        let transaction = self.tenant.db().begin_write().await?;
        // Cập nhật tiến độ TRƯỚC khi ghi: câu này khoá dòng của lượt, và chỉ khớp khi lượt còn chạy đúng từ tiến độ
        // này — đã huỷ, hay một bên chạy khác đã đi tiếp, thì không ghi gì.
        if !advance(&transaction, self.row.id, before, after).await? {
            transaction.rollback().await?;
            return Err(Stop::Gone);
        }
        if let Some(rows) = rows {
            self.handler.write(&self.context, &transaction, rows).await?;
        }
        for chunk in stored.chunks(200) {
            transaction.insert_many(chunk.iter().cloned()).exec().await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Ends the run: `succeeded`, the file deleted, the event recorded.
    async fn succeed(&mut self) -> Result<(), Stop> {
        let id = self.row.id;
        let transaction = self.tenant.db().begin_write().await?;
        let now = Timestamp::now();
        let ended = transaction
            .update::<ImportRunRow>()
            .set(ImportRunRow::STATUS, "succeeded".to_owned())
            .set(ImportRunRow::FINISHED_AT, Some(now))
            .set(ImportRunRow::UPDATED_AT, now)
            .filter(ImportRunRow::ID.eq(id))
            .filter(ImportRunRow::STATUS.eq("running".to_owned()))
            .filter(ImportRunRow::ROWS_READ.eq(self.progress.read))
            .returning()
            .await?;
        let Some(row) = ended.into_iter().next() else {
            transaction.rollback().await?;
            return Err(Stop::Gone);
        };
        transaction.delete::<ChunkRow>().filter(ChunkRow::IMPORT_ID.eq(id)).exec().await?;
        let actor = Actor::from(self.context.principal());
        self.service
            .outbox()
            .record(&transaction, &self.tenant, actor, subject(id), &finished(&row))
            .await?;
        transaction.commit().await?;
        tracing::info!(import_id = %id, rows = row.rows_read, failed = row.rows_failed, written = row.rows_written, "import finished");
        Ok(())
    }

    /// Ends the run as `failed` with `failure`.
    async fn fail(&self, failure: &Failure) -> Result<(), Error> {
        let payload = RunImport { import_id: self.row.id, principal: self.snapshot.clone() };
        fail_import(self.service, &self.tenant, &payload, failure).await
    }
}

/// Moves the progress of run `id` from `before` to `after` if it is still running from `before`; whether it did.
async fn advance(
    transaction: &TenantTx,
    id: Uuid,
    before: Progress,
    after: Progress,
) -> Result<bool, Error> {
    let changed = transaction
        .update::<ImportRunRow>()
        .set(ImportRunRow::ROWS_READ, after.read)
        .set(ImportRunRow::ROWS_VALID, after.valid)
        .set(ImportRunRow::ROWS_FAILED, after.failed)
        .set(ImportRunRow::ROWS_WRITTEN, after.written)
        .set(ImportRunRow::ERRORS_STORED, after.errors)
        .set(ImportRunRow::UPDATED_AT, Timestamp::now())
        .filter(ImportRunRow::ID.eq(id))
        .filter(ImportRunRow::STATUS.eq("running".to_owned()))
        .filter(ImportRunRow::ROWS_READ.eq(before.read))
        .exec()
        .await?;
    Ok(changed == 1)
}
