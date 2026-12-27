//! What a module implements for an importer ([`ImportHandler`]), what it receives (a checked [`ImportRow`], the
//! [`ImportContext`] of the run, an [`ImportBatch`]), and the type-erased form the kernel keeps.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use uuid::Uuid;

use super::{ColumnKind, ImportColumn};
use crate::access::Principal;
use crate::db::TenantTx;
use crate::error::{Error, FieldError};
use crate::tenancy::TenantContext;
use crate::time::{Date, Timestamp};

/// What a module implements for one of its importers (registered with `StartContext::import_handler`).
///
/// For each batch of rows the kernel calls, in order: [`check`](Self::check) on every row (outside any
/// transaction); then, unless the run is a dry run, [`before_write`](Self::before_write) (outside any transaction:
/// reserve quota here), [`write`](Self::write) in a write transaction the kernel opens and commits together with the
/// run's progress, and [`after_write`](Self::after_write) with whether it committed (confirm or release the quota).
/// If writing the batch fails because of one row (an error that is not a server error), the kernel writes the rows of
/// that batch one at a time (one group at a time when the importer
/// [groups its rows](super::Importer::grouped_by)), so the bad row is reported and the others are kept.
///
/// Write through the same service functions REST uses, so an import can do nothing REST cannot. Rows run as the
/// person who started the import, restored in a job: a re-confirmation the service asks
/// ([`Principal::require_fresh`]) passes only if they had confirmed it was them recently when they started it
/// (`step_up_not_at_start` otherwise); an import an AI agent started with a person's approval cannot (the approval
/// covers that one request, not the job: `step_up_not_delegable`). A run that resumes
/// after a crash calls `before_write` again for the batch that did not commit, with the same
/// [`ImportBatch::reference`].
#[async_trait::async_trait]
pub trait ImportHandler: Send + Sync + 'static {
    /// A row that passed [`check`](Self::check), ready to write.
    type Row: Clone + Send + Sync + 'static;

    /// Checks one row whose values already have the declared types and required values. Return every problem of
    /// the row at once: [`Error::validation`] with one [`FieldError`] per column (the field is the column name);
    /// any other error (permission, conflict) is reported for the whole row. Do not write here.
    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<Self::Row, Error>;

    /// Checks the rows of one group together ([`Importer::grouped_by`](super::Importer::grouped_by)), after each passed
    /// [`check`](Self::check), in a dry run too: e.g. that the lines of a document add up. An error refuses the whole
    /// group and is reported at its first row. Not called for an importer that does not group its rows. Accepts by default.
    async fn check_group(&self, context: &ImportContext, rows: &[Self::Row]) -> Result<(), Error> {
        let _ = (context, rows);
        Ok(())
    }

    /// Before the write transaction of `batch` (no transaction is open): e.g. reserve quota for its rows under
    /// [`ImportBatch::reference`]. Does nothing by default.
    async fn before_write(
        &self,
        context: &ImportContext,
        batch: &ImportBatch,
        rows: &[Self::Row],
    ) -> Result<(), Error> {
        let _ = (context, batch, rows);
        Ok(())
    }

    /// Writes `rows` in `transaction` (do not commit it; record the module's events in it as REST does).
    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<Self::Row>,
    ) -> Result<(), Error>;

    /// After the write transaction of `batch`: `committed` says whether its rows were saved. Does nothing by
    /// default.
    async fn after_write(
        &self,
        context: &ImportContext,
        batch: &ImportBatch,
        committed: bool,
    ) -> Result<(), Error> {
        let _ = (context, batch, committed);
        Ok(())
    }
}

/// The run an importer works for: the tenant, the person who started it (checked as at that time), whether it only
/// checks.
#[derive(Debug, Clone)]
pub struct ImportContext {
    tenant: TenantContext,
    principal: Principal,
    import_id: Uuid,
    dry_run: bool,
}

impl ImportContext {
    pub(crate) fn new(
        tenant: TenantContext,
        principal: Principal,
        import_id: Uuid,
        dry_run: bool,
    ) -> Self {
        ImportContext { tenant, principal, import_id, dry_run }
    }

    pub fn tenant(&self) -> &TenantContext {
        &self.tenant
    }

    /// The person who started the run, with the permissions they had then AND still have: the kernel checks again
    /// before each batch, and a run whose person lost the importer's permission, their account or the API key it
    /// was started with fails (`actor_revoked`, `credential_revoked`, `permission_revoked`) before writing the next batch.
    pub fn principal(&self) -> &Principal {
        &self.principal
    }

    pub(crate) fn set_principal(&mut self, principal: Principal) {
        self.principal = principal;
    }

    pub fn import_id(&self) -> Uuid {
        self.import_id
    }

    /// The run only checks rows; nothing is written.
    pub fn dry_run(&self) -> bool {
        self.dry_run
    }
}

/// A batch of rows about to be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportBatch {
    reference: String,
    first_row: u64,
    rows: usize,
}

impl ImportBatch {
    pub(crate) fn new(import_id: Uuid, first_row: u64, rows: usize) -> Self {
        ImportBatch {
            reference: format!("kernel.import:{import_id}:{first_row}:{rows}"),
            first_row,
            rows,
        }
    }

    /// A stable name of this batch (the run, its first row and how many rows it writes), the same when a resumed
    /// run tries it again: use it as the reference of a quota reservation.
    pub fn reference(&self) -> &str {
        &self.reference
    }

    /// The number of the batch's first row in the file (the header is row 1).
    pub fn first_row(&self) -> u64 {
        self.first_row
    }

    /// How many rows it writes.
    pub fn len(&self) -> usize {
        self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }
}

/// One row of the file, by declared column name, after the kernel checked the declared types and required values.
/// Values are trimmed, without the `'` bulk export puts before a formula; an empty cell has no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRow {
    number: u64,
    /// Every declared column; `None`: the cell is empty, or the file has no such column.
    values: BTreeMap<&'static str, Option<String>>,
}

impl ImportRow {
    /// Checks the raw values of row `number` against `columns` (`raw[i]` is the value of `columns[i]`, `None`
    /// when the file has no such column): the row, or every problem found.
    pub(crate) fn checked(
        number: u64,
        columns: &[ImportColumn],
        raw: Vec<Option<String>>,
    ) -> Result<Self, Vec<FieldError>> {
        let mut values = BTreeMap::new();
        let mut problems = Vec::new();
        for (column, value) in columns.iter().zip(raw) {
            // Gỡ dấu `'` mà khung xuất đặt trước công thức, để nhập lại file đã xuất ra đúng giá trị cũ. Gỡ trước khi cắt khoảng trắng
            // cuối: ô chỉ có một tab cũng được đặt dấu.
            let value = value
                .map(|value| super::csv::unguarded(value.trim_start()).trim().to_owned())
                .filter(|value| !value.is_empty());
            let Some(value) = value else {
                if column.is_required() {
                    problems.push(FieldError::new(column.name(), "required", "is required"));
                }
                values.insert(column.name(), None);
                continue;
            };
            if let Some(problem) = kind_problem(column, &value) {
                problems.push(problem);
                continue;
            }
            values.insert(column.name(), Some(value));
        }
        if problems.is_empty() { Ok(ImportRow { number, values }) } else { Err(problems) }
    }

    /// The number of the row in the file (the header is row 1, the first data row is 2).
    pub fn number(&self) -> u64 {
        self.number
    }

    /// The value of column `column`, `None` when the cell is empty. Asking for a column the importer does not declare
    /// is a mistake in the module: `None`, and an error in the log.
    pub fn text(&self, column: &str) -> Option<&str> {
        // Gõ sai tên cột mà im lặng trả `None` thì dữ liệu của cột đó mất khi nhập, không ai biết.
        let Some(value) = self.values.get(column) else {
            tracing::error!(
                column,
                "an import handler reads a column its importer does not declare"
            );
            return None;
        };
        value.as_deref()
    }

    /// The value of an `integer` column.
    pub fn integer(&self, column: &str) -> Option<i64> {
        self.text(column).and_then(|value| value.parse().ok())
    }

    /// The value of a `boolean` column.
    pub fn boolean(&self, column: &str) -> Option<bool> {
        self.text(column).and_then(parse_bool)
    }

    /// The value of a `date` column.
    pub fn date(&self, column: &str) -> Option<Date> {
        self.text(column).and_then(|value| value.parse().ok())
    }

    /// The value of a `timestamp` column.
    pub fn timestamp(&self, column: &str) -> Option<Timestamp> {
        self.text(column).and_then(|value| Timestamp::parse_rfc3339(value).ok())
    }

    /// The value of a `uuid` column.
    pub fn uuid(&self, column: &str) -> Option<Uuid> {
        self.text(column).and_then(|value| Uuid::parse_str(value).ok())
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

/// The problem with `value` for the type of `column`, if any.
fn kind_problem(column: &ImportColumn, value: &str) -> Option<FieldError> {
    let name = column.name();
    let code = column.kind().as_str();
    let problem = match column.kind() {
        ColumnKind::Text => None,
        ColumnKind::Integer => value
            .parse::<i64>()
            .is_err()
            .then(|| FieldError::new(name, code, "must be a whole number")),
        ColumnKind::Boolean => parse_bool(value)
            .is_none()
            .then(|| FieldError::new(name, code, "must be `true` or `false`")),
        ColumnKind::Date => value
            .parse::<Date>()
            .is_err()
            .then(|| FieldError::new(name, code, "must be a date, `YYYY-MM-DD`")),
        ColumnKind::Timestamp => Timestamp::parse_rfc3339(value).is_err().then(|| {
            FieldError::new(name, code, "must be a moment in time, e.g. `2026-12-10T08:30:00Z`")
        }),
        ColumnKind::Uuid => {
            Uuid::parse_str(value).is_err().then(|| FieldError::new(name, code, "must be a UUID"))
        }
    };
    if problem.is_some() {
        return problem;
    }
    let limit = column.limit()?;
    (value.chars().count() > limit as usize).then(|| {
        FieldError::new(name, "length", "must be at most {max} characters").with_param("max", limit)
    })
}

/// A checked row of any importer (its own `Row` type, boxed).
pub(crate) type AnyRow = Box<dyn Any + Send + Sync>;

/// An [`ImportHandler`] with its row type erased, as the kernel keeps it.
#[async_trait::async_trait]
pub(crate) trait Erased: Send + Sync {
    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<AnyRow, Error>;
    async fn check_group(&self, context: &ImportContext, rows: &[&AnyRow]) -> Result<(), Error>;
    async fn before_write(
        &self,
        context: &ImportContext,
        batch: &ImportBatch,
        rows: &[&AnyRow],
    ) -> Result<(), Error>;
    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: &[&AnyRow],
    ) -> Result<(), Error>;
    async fn after_write(
        &self,
        context: &ImportContext,
        batch: &ImportBatch,
        committed: bool,
    ) -> Result<(), Error>;
}

struct Typed<H>(Arc<H>);

fn typed<R: Clone + 'static>(rows: &[&AnyRow]) -> Result<Vec<R>, Error> {
    rows.iter()
        .map(|row| {
            row.downcast_ref::<R>()
                .cloned()
                .ok_or_else(|| Error::internal("an import row of another importer"))
        })
        .collect()
}

#[async_trait::async_trait]
impl<H: ImportHandler> Erased for Typed<H> {
    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<AnyRow, Error> {
        Ok(Box::new(self.0.check(context, row).await?))
    }

    async fn check_group(&self, context: &ImportContext, rows: &[&AnyRow]) -> Result<(), Error> {
        self.0.check_group(context, &typed::<H::Row>(rows)?).await
    }

    async fn before_write(
        &self,
        context: &ImportContext,
        batch: &ImportBatch,
        rows: &[&AnyRow],
    ) -> Result<(), Error> {
        self.0.before_write(context, batch, &typed::<H::Row>(rows)?).await
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: &[&AnyRow],
    ) -> Result<(), Error> {
        self.0.write(context, transaction, typed::<H::Row>(rows)?).await
    }

    async fn after_write(
        &self,
        context: &ImportContext,
        batch: &ImportBatch,
        committed: bool,
    ) -> Result<(), Error> {
        self.0.after_write(context, batch, committed).await
    }
}

/// `handler` with its row type erased.
pub(crate) fn erase<H: ImportHandler>(handler: Arc<H>) -> Arc<dyn Erased> {
    Arc::new(Typed(handler))
}
