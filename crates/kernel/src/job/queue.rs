//! Puts jobs into the queue, and operations for operators (view, rerun a failed job).
use crate::time::Timestamp;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, OnConflict, Order, Query};
use uuid::Uuid;

use super::{Job, foreign_kind, module_of, table_name};
use crate::error::Error;
use crate::tenancy::{NO_TENANT, TenantContext, TenantId};

/// Options when putting a job into the queue. Build with `EnqueueOptions::default()` then the
/// functions that set each field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EnqueueOptions {
    /// Run from this moment; `None`: immediately.
    pub run_at: Option<Timestamp>,
    /// Maximum number of runs; `None`: [`DEFAULT_MAX_ATTEMPTS`](super::DEFAULT_MAX_ATTEMPTS).
    pub max_attempts: Option<i32>,
    /// Deduplication key (at most 200 characters): if the tenant has a job with this key, no new
    /// job is added. By default the key stays taken after the job ends, until the finished job is deleted (7 days
    /// after it completed; a job in the dead-letter queue keeps it while it stays there): for work that must happen
    /// once (an event received twice must not send two mails). See [`unique_while_pending`](Self::unique_while_pending).
    pub unique_key: Option<String>,
    /// With [`unique_key`](Self::unique_key): the key is taken only while the job waits or runs. Once the job
    /// completed or went to the dead-letter queue, putting a job with the same key on the queue adds it again (it
    /// replaces the finished row, under a new id).
    pub unique_while_pending: bool,
    /// Other spellings of [`unique_key`](Self::unique_key) that also count as taken, by the same rule: the key made
    /// from a value keyed with a secret that has since been rotated (an HMAC under the old root key), so a job queued
    /// before the rotation still blocks the same work queued after it. Read in the caller's transaction just before the
    /// insert; only `unique_key` is written. Not atomic against a concurrent enqueue that writes an alias as its own key
    /// (only while servers run with different keys). An alias longer than 200 characters never matches.
    pub unique_aliases: Vec<String>,
    /// Left out of what the tenant's own staff see of its queues (the dead-letter list, a split / merge they asked
    /// for): work whose mere existence would disclose a person to them, such as mail whose sender hid the recipient
    /// from the tenant's administrators. Platform operators still see it (`autoxide jobs failed`); retrying it there
    /// records no event in the tenant. Such a job cannot be tracked (`runs::track` fails), and `enqueue` fails when
    /// the module's job table was created again after the kernel added the `hidden` column to it. With
    /// [`unique_while_pending`](Self::unique_while_pending), a hidden job that takes over a finished row hides it; an
    /// ordinary job that takes over a hidden job's row leaves it hidden (give hidden jobs keys of their own).
    pub hidden: bool,
}

/// The longest [`EnqueueOptions::unique_key`], in characters (the column is `VARCHAR(200)`).
pub(crate) const UNIQUE_KEY_MAX: usize = 200;

impl EnqueueOptions {
    /// Runs the job no earlier than `run_at`.
    pub const fn run_at(mut self, run_at: Timestamp) -> Self {
        self.run_at = Some(run_at);
        self
    }

    /// Runs the job at most `max_attempts` times.
    pub const fn max_attempts(mut self, max_attempts: i32) -> Self {
        self.max_attempts = Some(max_attempts);
        self
    }

    /// Adds no job when the tenant has a job with this key, finished or not (see [`EnqueueOptions::unique_key`]).
    pub fn unique_key(mut self, unique_key: impl Into<String>) -> Self {
        self.unique_key = Some(unique_key.into());
        self.unique_while_pending = false;
        self
    }

    /// Adds no job while the tenant has a job with this key waiting or running; after that job ended (completed or
    /// dead-letter), a new one is added. For work to redo when asked again (regenerate an image variant), not
    /// work that must happen once.
    pub fn unique_while_pending(mut self, unique_key: impl Into<String>) -> Self {
        self.unique_key = Some(unique_key.into());
        self.unique_while_pending = true;
        self
    }

    /// Hides the job from the tenant's own staff (see [`hidden`](Self::hidden)).
    pub const fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }

    /// Also counts these keys as this job's key (see [`unique_aliases`](Self::unique_aliases)); with
    /// [`unique_key`](Self::unique_key) or [`unique_while_pending`](Self::unique_while_pending); ignored without a
    /// key. The key itself and repeats are ignored.
    pub fn unique_aliases(mut self, aliases: impl IntoIterator<Item = String>) -> Self {
        self.unique_aliases = aliases.into_iter().collect();
        self
    }
}

/// A module's job queue. Obtained with `StartContext::kernel::<JobQueue>()`; cheap to clone.
#[derive(Debug, Clone)]
pub struct JobQueue {
    module: &'static str,
    table: String,
}

impl JobQueue {
    /// The queue of module `module`. In the program, obtain it with `StartContext::kernel::<JobQueue>()`;
    /// this function is for tests and tools.
    pub fn new(module: &'static str) -> Self {
        JobQueue { module, table: table_name(module) }
    }

    /// Puts `job` of tenant `tenant` into the queue, in `connection` (usually the transaction of the
    /// change, on `tenant.database()`). Returns the job's ID, or `None` if the tenant already has a job
    /// with the same `unique_key` or one of its `unique_aliases`.
    pub async fn enqueue<C, J>(
        &self,
        connection: &C,
        tenant: &TenantContext,
        job: &J,
        options: EnqueueOptions,
    ) -> Result<Option<Uuid>, Error>
    where
        C: crate::db::Executor,
        J: Job,
    {
        let connection = &crate::db::Via::of(connection);
        self.enqueue_value(
            connection,
            tenant.id(),
            J::KIND,
            serde_json::to_value(job).map_err(Error::internal)?,
            options,
        )
        .await
    }

    /// Puts a database-wide `job` (belonging to no tenant - e.g. a cleanup that sweeps all tenants) into the
    /// queue of database `connection`. The runner receives [`JobContext::tenant`](super::JobContext) as
    /// `None`.
    pub async fn enqueue_database<C, J>(
        &self,
        connection: &C,
        job: &J,
        options: EnqueueOptions,
    ) -> Result<Option<Uuid>, Error>
    where
        C: crate::db::Executor,
        J: Job,
    {
        let connection = &crate::db::Via::of(connection);
        self.enqueue_value(
            connection,
            NO_TENANT,
            J::KIND,
            serde_json::to_value(job).map_err(Error::internal)?,
            options,
        )
        .await
    }

    pub(crate) async fn enqueue_value<C: ConnectionTrait>(
        &self,
        connection: &C,
        tenant: TenantId,
        kind: &str,
        payload: serde_json::Value,
        options: EnqueueOptions,
    ) -> Result<Option<Uuid>, Error> {
        if module_of(kind) != Some(self.module) {
            return Err(foreign_kind(self.module, kind));
        }
        // Cột `VARCHAR(200)`: Postgres từ chối khoá dài hơn (lỗi database), SQLite thì nhận — kiểm ở đây để hai
        // database cùng một lỗi rõ ràng.
        if let Some(key) = &options.unique_key
            && key.chars().count() > UNIQUE_KEY_MAX
        {
            return Err(Error::internal(format!(
                "job `{kind}`: the unique key is longer than {UNIQUE_KEY_MAX} characters"
            )));
        }
        // Khoá cũ (vd HMAC theo khoá gốc trước khi xoay): job mang một trong các khoá đó chặn như khoá chính — cùng luật
        // "còn chờ" khi `unique_while_pending`. Đọc trong cùng transaction với lần chèn.
        if let Some(key) = &options.unique_key {
            let mut aliases: Vec<&String> =
                options.unique_aliases.iter().filter(|alias| *alias != key).collect();
            aliases.sort_unstable();
            aliases.dedup();
            if !aliases.is_empty() {
                let mut select = Query::select();
                select
                    .column(Alias::new("id"))
                    .from(Alias::new(&self.table))
                    .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
                    .and_where(
                        Expr::col(Alias::new("unique_key"))
                            .is_in(aliases.into_iter().cloned().collect::<Vec<String>>()),
                    )
                    .limit(1);
                if options.unique_while_pending {
                    select
                        .and_where(Expr::col(Alias::new("completed_at")).is_null())
                        .and_where(Expr::col(Alias::new("failed_at")).is_null());
                }
                if connection.query_one(&select).await?.is_some() {
                    return Ok(None);
                }
            }
        }
        let now = now();
        let id = Uuid::now_v7();
        let mut columns = vec![
            Alias::new("tenant_id"),
            Alias::new("id"),
            Alias::new("kind"),
            Alias::new("payload"),
            Alias::new("run_at"),
            Alias::new("attempts"),
            Alias::new("max_attempts"),
            Alias::new("unique_key"),
            Alias::new("created_at"),
        ];
        let mut values: Vec<sea_orm::sea_query::SimpleExpr> = vec![
            tenant.as_uuid().into(),
            id.into(),
            kind.into(),
            payload.to_string().into(),
            options.run_at.unwrap_or(now).into(),
            0i32.into(),
            options.max_attempts.unwrap_or(super::DEFAULT_MAX_ATTEMPTS).into(),
            options.unique_key.into(),
            now.into(),
        ];
        // Job ẩn khỏi nhân sự của khách: cột `hidden` (`NULL` = thấy được; chỉ ghi `TRUE` cho job ẩn). Job thường không
        // nêu cột (đường nóng: không hỏi gì thêm, chạy cả với bảng không có cột). Chỉ job ẩn (hiếm: thư riêng tư) hỏi
        // database qua chính transaction xem bảng có cột không; bảng không có cột (module bỏ rồi tạo lại bảng job): job ẩn
        // bị từ chối — không lặng lẽ thành job khách thấy được. Job ẩn dựng lại dòng cũ (`unique_while_pending`) đặt lại
        // `hidden = TRUE`; job thường dựng lại dòng của job ẩn thì dòng giữ `TRUE` (ẩn thừa, không lộ — khoá của job ẩn
        // là HMAC riêng, không trùng khoá của job thường).
        let hides =
            options.hidden && super::migration::has_hidden_live(connection, &self.table).await?;
        if hides {
            columns.push(Alias::new(super::migration::HIDDEN));
            values.push(options.hidden.then_some(true).into());
        } else if options.hidden {
            return Err(Error::internal(format!(
                "job `{kind}`: table `{}` has no `{}` column (it was created again after the kernel added it), so \
                 a job hidden from the tenant's staff cannot be queued there",
                self.table,
                super::migration::HIDDEN
            )));
        }
        // Trace của request đang xếp job: lần chạy nối span vào đó. Bảng chưa có cột: bỏ qua. Ghi cả khi không có
        // trace (`NULL`), để job dựng lại từ dòng đã xong (`unique_while_pending`) không mang trace cũ.
        let traced = crate::telemetry::carries_trace(&self.table);
        if traced {
            columns.push(Alias::new(crate::telemetry::TRACEPARENT));
            values.push(crate::telemetry::current_traceparent().into());
        }
        let mut insert = Query::insert();
        insert
            .into_table(Alias::new(&self.table))
            .columns(columns)
            .values(values)
            .map_err(|error| Error::internal(format!("job insert: {error}")))?;
        // Trùng `unique_key` thì không chèn — bằng `ON CONFLICT`, KHÔNG để lệnh lỗi rồi bắt lỗi: trong
        // transaction, Postgres đánh dấu cả transaction là hỏng sau một lệnh lỗi (lệnh sau lỗi, `COMMIT` thành
        // `ROLLBACK`), SQLite thì không.
        let mut conflict = OnConflict::columns([Alias::new("tenant_id"), Alias::new("unique_key")]);
        if options.unique_while_pending {
            // Job cũ đã xong / vào dead-letter: dòng đó thành job mới (id mới, chạy lại từ đầu) — cùng một câu nên
            // hai lần đưa vào đồng thời vẫn chỉ ra một job. Job cũ còn chờ / đang chạy: `WHERE` sai, không đổi gì.
            let table = Alias::new(&self.table);
            let mut reset =
                vec!["id", "kind", "payload", "run_at", "attempts", "max_attempts", "created_at"];
            if hides {
                reset.push(super::migration::HIDDEN);
            }
            if traced {
                reset.push(crate::telemetry::TRACEPARENT);
            }
            conflict
                .update_columns(reset.into_iter().map(Alias::new))
                .value(Alias::new("claimed_by"), Option::<String>::None)
                .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
                .value(Alias::new("completed_at"), Option::<Timestamp>::None)
                .value(Alias::new("failed_at"), Option::<Timestamp>::None)
                .value(Alias::new("last_error"), Option::<String>::None)
                .action_cond_where(
                    Condition::all()
                        // Dòng trùng khoá luôn của cùng khách (khoá duy nhất có `tenant_id`); nêu ra để bộ gác khách
                        // của handle thấy câu lệnh lọc theo khách.
                        .add(
                            Expr::col((table.clone(), Alias::new("tenant_id")))
                                .eq(tenant.as_uuid()),
                        )
                        .add(
                            Condition::any()
                                .add(
                                    Expr::col((table.clone(), Alias::new("completed_at")))
                                        .is_not_null(),
                                )
                                .add(Expr::col((table, Alias::new("failed_at"))).is_not_null()),
                        ),
                );
        } else {
            conflict.do_nothing();
        }
        insert.on_conflict(conflict.to_owned());
        let inserted = connection.execute(&insert).await?.rows_affected();
        Ok((inserted == 1).then_some(id))
    }
}

/// The state of a job, for operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobStatus {
    /// Waiting to run or running.
    Pending,
    Completed,
    /// Permanently failed (dead-letter queue).
    Failed,
}

/// A job, for operators to view.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct JobRecord {
    pub id: Uuid,
    pub kind: String,
    pub attempts: i32,
    pub max_attempts: i32,
    pub run_at: Timestamp,
    pub failed_at: Option<Timestamp>,
    pub last_error: Option<String>,
}

impl JobRecord {
    /// Job `id` of kind `kind` due at `run_at`, not tried yet, with
    /// [`DEFAULT_MAX_ATTEMPTS`](super::DEFAULT_MAX_ATTEMPTS).
    pub fn new(id: Uuid, kind: impl Into<String>, run_at: Timestamp) -> Self {
        JobRecord {
            id,
            kind: kind.into(),
            attempts: 0,
            max_attempts: super::DEFAULT_MAX_ATTEMPTS,
            run_at,
            failed_at: None,
            last_error: None,
        }
    }

    /// Sets how many times the job ran.
    pub const fn attempts(mut self, attempts: i32) -> Self {
        self.attempts = attempts;
        self
    }

    /// Sets the most times the job may run.
    pub const fn max_attempts(mut self, max_attempts: i32) -> Self {
        self.max_attempts = max_attempts;
        self
    }

    /// Sets when the job failed for good.
    pub const fn failed_at(mut self, failed_at: Option<Timestamp>) -> Self {
        self.failed_at = failed_at;
        self
    }

    /// Sets the error of the last run.
    pub fn last_error(mut self, last_error: Option<String>) -> Self {
        self.last_error = last_error;
        self
    }
}

/// At most `limit` jobs with status `status` of module `module`, newest first.
pub(crate) async fn list<C: ConnectionTrait>(
    connection: &C,
    module: &str,
    status: JobStatus,
    limit: u64,
) -> Result<Vec<JobRecord>, Error> {
    let mut select = Query::select();
    select
        .columns(["id", "kind", "attempts", "max_attempts", "run_at", "failed_at", "last_error"])
        .from(Alias::new(table_name(module)))
        .order_by(Alias::new("id"), Order::Desc)
        .limit(limit);
    match status {
        JobStatus::Pending => select
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .and_where(Expr::col(Alias::new("failed_at")).is_null()),
        JobStatus::Completed => {
            select.and_where(Expr::col(Alias::new("completed_at")).is_not_null())
        }
        JobStatus::Failed => select.and_where(Expr::col(Alias::new("failed_at")).is_not_null()),
    };
    let rows = connection.query_all(&select).await?;
    rows.iter()
        .map(|row| {
            Ok(JobRecord {
                id: row.try_get("", "id")?,
                kind: row.try_get("", "kind")?,
                attempts: row.try_get("", "attempts")?,
                max_attempts: row.try_get("", "max_attempts")?,
                run_at: row.try_get("", "run_at")?,
                failed_at: row.try_get("", "failed_at")?,
                last_error: row.try_get("", "last_error")?,
            })
        })
        .collect()
}

/// Puts a permanently failed job back into the queue, as new. `false` if there is no failed job with this
/// ID in the module (of `tenant`, when given: the REST / MCP path; `None` only for the operator's CLI, which sees
/// every tenant of the database).
pub(crate) async fn retry<C: ConnectionTrait>(
    connection: &C,
    module: &str,
    id: Uuid,
    tenant: Option<TenantId>,
) -> Result<bool, Error> {
    let mut update = Query::update();
    update
        .table(Alias::new(table_name(module)))
        .value(Alias::new("failed_at"), Option::<Timestamp>::None)
        .value(Alias::new("attempts"), 0i32)
        .value(Alias::new("run_at"), now())
        .value(Alias::new("claimed_by"), Option::<String>::None)
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .and_where(Expr::col(Alias::new("failed_at")).is_not_null());
    if let Some(tenant) = tenant {
        update.and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()));
    }
    Ok(connection.execute(&update).await?.rows_affected() == 1)
}

pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}
