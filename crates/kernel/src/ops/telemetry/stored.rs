//! Trace context stored with work that runs later: a job put in the queue, an event recorded in the outbox.
//!
//! When the work is created inside a traced request, the request's `traceparent` is stored in the row; the
//! worker that runs the job, or the dispatcher that delivers the event, makes its span a child of it. One
//! trace then shows the request AND the work it caused, even when that work runs seconds later in another
//! process.
//!
//! The column comes from [`trace_context_migration`]. A module whose table does not have it yet keeps
//! working: the kernel neither writes nor reads `traceparent` there; with trace export off, it never does.

use std::collections::BTreeSet;
use std::sync::{OnceLock, PoisonError, RwLock};

use axum::http::HeaderMap;
use sea_orm::sea_query::Value;
use sea_orm::{ConnectionTrait as _, DbBackend};
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

use crate::migration::HelperTable;
use crate::migration::prelude::*;
use crate::migration::schema;

/// Name of the column that holds the stored trace context.
pub(crate) const COLUMN: &str = "traceparent";

/// Longest `traceparent` stored. Version `00` is 55 characters; the column leaves room for a later version.
const MAX_LENGTH: usize = 64;

/// The current span's `traceparent` (W3C Trace Context), to store with work that runs later. `None` when trace
/// export is off or no span is being traced.
pub(crate) fn current_traceparent() -> Option<String> {
    let mut headers = HeaderMap::new();
    super::inject(&mut headers);
    let value = headers.get(COLUMN)?.to_str().ok()?;
    (value.len() <= MAX_LENGTH).then(|| value.to_owned())
}

/// Makes `span` a child of the stored `traceparent`, if any. A value that is not a valid `traceparent` (or
/// trace export being off) leaves the span as it is: a fresh trace.
pub(crate) fn follow(span: &tracing::Span, traceparent: Option<&str>) {
    let Some(traceparent) = traceparent else {
        return;
    };
    let mut headers = HeaderMap::new();
    let Ok(value) = axum::http::HeaderValue::from_str(traceparent) else {
        return;
    };
    headers.insert(COLUMN, value);
    let context = super::remote_context(&headers);
    // Giá trị hỏng hay chưa bật xuất trace: `remote_context` trả ngữ cảnh rỗng; không nối vào đâu cả.
    use opentelemetry::trace::TraceContextExt as _;
    if context.span().span_context().is_valid() {
        // Lỗi chỉ khi span đã bắt đầu ghi (không xảy ra: span vừa tạo); bỏ qua thay vì làm hỏng việc chạy job.
        let _ = span.set_parent(context);
    }
}

// Sổ bảng có cột `traceparent` của tiến trình, đọc từ schema thật ở `Modules::check_records` (sau migration);
// chỉ thêm. Bảng không có trong sổ (module chưa thêm migration, hay tiến trình không kiểm schema): kernel không
// ghi, không đọc cột đó — không lỗi, chỉ mất liên kết trace.
static TRACE_TABLES: OnceLock<RwLock<BTreeSet<String>>> = OnceLock::new();

fn trace_tables() -> &'static RwLock<BTreeSet<String>> {
    TRACE_TABLES.get_or_init(|| RwLock::new(BTreeSet::new()))
}

/// Whether to read and write `traceparent` in table `table`: trace export is on (the binary installed the W3C
/// propagator) and the table has the column.
pub(crate) fn carries_trace(table: &str) -> bool {
    // Xuất trace tắt: không đọc / ghi cột, nên sổ có ghi sai (cột bị gỡ khi tiến trình đang chạy) cũng không làm
    // hỏng job / event khi người vận hành không dùng trace.
    exporting() && trace_tables().read().unwrap_or_else(PoisonError::into_inner).contains(table)
}

/// Whether a propagator is installed (trace export on): the default no-op propagator has no fields.
fn exporting() -> bool {
    opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.fields().next().is_some()
    })
}

fn register_trace_tables<T: Into<String>>(tables: impl IntoIterator<Item = T>) {
    let mut set = trace_tables().write().unwrap_or_else(PoisonError::into_inner);
    set.extend(tables.into_iter().map(Into::into));
}

/// Registers every table of the live schema of `database` that has a `traceparent` column. Called by
/// `Modules::check_records` once the migrations are applied.
pub(crate) async fn register_live_trace_tables(
    database: &crate::database::Database,
) -> Result<(), String> {
    let connection = database.read();
    let backend = connection.get_database_backend();
    let sql = match backend {
        DbBackend::Sqlite => {
            "SELECT m.name AS name FROM sqlite_master m JOIN pragma_table_info(m.name) p \
             WHERE m.type = 'table' AND p.name = 'traceparent'"
        }
        DbBackend::Postgres => {
            "SELECT table_name::text AS name FROM information_schema.columns \
             WHERE table_schema = current_schema() AND column_name = 'traceparent'"
        }
        other => return Err(format!("unsupported database {other:?}")),
    };
    let rows = connection
        .query_all_raw(crate::database::statement(backend, sql, Vec::<Value>::new()))
        .await
        .map_err(|error| error.to_string())?;
    let mut tables = Vec::new();
    for row in &rows {
        tables.push(row.try_get::<String>("", "name").map_err(|error| error.to_string())?);
    }
    register_trace_tables(tables);
    Ok(())
}

/// Migration that adds the `traceparent` column to the module's helper tables `tables` (job table
/// `<module>_jobs`, event table `<module>_events`), so jobs and events carry the trace of the request that created
/// them. A module adds it at the END of its migration list, naming exactly the helper tables it has (a business table
/// that happens to be called `<module>_events` is never touched):
///
/// ```ignore
/// use autoxide_kernel::migration::HelperTable;
///
/// autoxide_kernel::telemetry::trace_context_migration(
///     "k0002_trace_context",
///     "notes",
///     &[HelperTable::Events, HelperTable::Jobs],
/// ),
/// ```
pub fn trace_context_migration(
    name: &'static str,
    module: &'static str,
    tables: &[HelperTable],
) -> Box<dyn MigrationTrait> {
    Box::new(TraceContextMigration {
        name,
        module,
        events: tables.contains(&HelperTable::Events),
        jobs: tables.contains(&HelperTable::Jobs),
    })
}

struct TraceContextMigration {
    name: &'static str,
    module: &'static str,
    events: bool,
    jobs: bool,
}

impl TraceContextMigration {
    /// The tables this migration covers.
    fn tables(&self) -> Vec<String> {
        let mut tables = Vec::new();
        if self.jobs {
            tables.push(crate::job::table_name(self.module));
        }
        if self.events {
            tables.push(crate::event::table_name(self.module));
        }
        tables
    }
}

impl MigrationName for TraceContextMigration {
    fn name(&self) -> &str {
        self.name
    }
}

#[async_trait::async_trait]
impl MigrationTrait for TraceContextMigration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in self.tables() {
            manager
                .alter_table(
                    Table::alter()
                        .table(Alias::new(&table))
                        .add_column(schema::string_len_null(COLUMN, 64))
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in self.tables() {
            manager
                .alter_table(
                    Table::alter().table(Alias::new(&table)).drop_column(COLUMN).to_owned(),
                )
                .await?;
        }
        Ok(())
    }
}
