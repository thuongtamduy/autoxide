//! Job claiming: several workers take jobs at once without anyone taking the same one.
//!
//! The two databases do this differently, so it is hidden behind the [`Claim`] trait:
//!
//! - **Postgres** allows many write connections at once: it picks jobs with
//!   `SELECT … LIMIT n FOR UPDATE SKIP LOCKED` (skipping rows locked by other workers) in a `MATERIALIZED` CTE,
//!   then one `UPDATE … WHERE id IN (SELECT id FROM picked) RETURNING`. Workers take different jobs and nobody
//!   waits for anyone.
//! - **SQLite** has only one writer at a time: a single `UPDATE … WHERE id IN (SELECT … LIMIT n) RETURNING`
//!   statement is already atomic.
//!
//! The gate runs the concurrent claim test on both databases, so both branches are tested.
use crate::time::Timestamp;
use jiff::SignedDuration;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{
    Alias, CommonTableExpression, Condition, Expr, ExprTrait as _, LockBehavior, LockType, Order,
    Query, SelectStatement, UpdateStatement, WithClause, WithQuery,
};
use uuid::Uuid;

use crate::config::DatabaseBackend;
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::TenantId;

/// A job that was just claimed.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ClaimedJob {
    /// The job's tenant ([`NO_TENANT`](crate::tenancy::NO_TENANT): a job of the whole database).
    pub tenant: TenantId,
    pub id: Uuid,
    pub kind: String,
    pub payload: String,
    /// Including this attempt.
    pub attempts: i32,
    pub max_attempts: i32,
    /// The job's deduplication key, if it has one (`EnqueueOptions::unique_key`).
    pub unique_key: Option<String>,
    /// What its last failed run recorded, if one failed.
    pub last_error: Option<String>,
    /// Trace context of the request that put the job in the queue (`traceparent`), when the table stores it.
    pub traceparent: Option<String>,
}

/// One claim: at most `limit` pending jobs from table `table` (only of tenant `tenant` if given) for worker
/// `worker`, held until `until`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ClaimRequest<'a> {
    pub table: &'a str,
    pub tenant: Option<TenantId>,
    pub worker: &'a str,
    pub now: Timestamp,
    pub until: Timestamp,
    pub limit: u64,
    /// Only jobs of these kinds (all kinds when `None`): a turned-off module runs only its retention jobs and
    /// leaves its other queued jobs waiting for it to be turned on again.
    pub kinds: Option<&'a [&'static str]>,
}

impl<'a> ClaimRequest<'a> {
    /// Up to `limit` due jobs of `table` (any tenant) for `worker`, held until `until`.
    pub fn new(
        table: &'a str,
        worker: &'a str,
        now: Timestamp,
        until: Timestamp,
        limit: u64,
    ) -> Self {
        ClaimRequest { table, tenant: None, worker, now, until, limit, kinds: None }
    }

    /// Only jobs of these kinds.
    pub const fn only_kinds(mut self, kinds: &'a [&'static str]) -> Self {
        self.kinds = Some(kinds);
        self
    }

    /// Only jobs of `tenant`.
    pub const fn tenant(mut self, tenant: TenantId) -> Self {
        self.tenant = Some(tenant);
        self
    }
}

/// How to claim jobs for one database.
#[async_trait::async_trait]
pub trait Claim: Send + Sync {
    /// Claims per `request` on the write side of `database`. Each claimed job has `attempts` increased by one.
    async fn claim(
        &self,
        database: &Database,
        request: &ClaimRequest<'_>,
    ) -> Result<Vec<ClaimedJob>, Error>;
}

/// The Postgres claim: `FOR UPDATE SKIP LOCKED`.
pub struct PostgresClaim;

/// The SQLite claim: a single `UPDATE … RETURNING` statement (SQLite has only one writer).
pub struct SqliteClaim;

/// The correct claim method for `backend`.
pub fn claim_for(backend: DatabaseBackend) -> Box<dyn Claim> {
    match backend {
        DatabaseBackend::Postgres => Box::new(PostgresClaim),
        DatabaseBackend::Sqlite => Box::new(SqliteClaim),
    }
}

#[async_trait::async_trait]
impl Claim for PostgresClaim {
    async fn claim(
        &self,
        database: &Database,
        request: &ClaimRequest<'_>,
    ) -> Result<Vec<ClaimedJob>, Error> {
        run(database, postgres_statement(request)).await
    }
}

#[async_trait::async_trait]
impl Claim for SqliteClaim {
    async fn claim(
        &self,
        database: &Database,
        request: &ClaimRequest<'_>,
    ) -> Result<Vec<ClaimedJob>, Error> {
        run(database, update(request, candidates(request))).await
    }
}

/// The CTE holding the jobs a Postgres claim picked.
const PICKED: &str = "picked";

/// The Postgres claim statement: `WITH picked AS MATERIALIZED (SELECT id … LIMIT n FOR UPDATE SKIP LOCKED) UPDATE …
/// WHERE id IN (SELECT id FROM picked) RETURNING …`.
//
// Vì sao CTE `MATERIALIZED`: với `UPDATE … WHERE id IN (SELECT … LIMIT n FOR UPDATE SKIP LOCKED)`, planner được phép
// chạy lại subquery (vd thành nested loop / semi-join quét lại), và mỗi lần chạy lại `SKIP LOCKED` bỏ qua các dòng
// lần trước đã khoá, nên câu có thể lấy QUÁ `n` job. CTE `MATERIALIZED` được tính đúng một lần (Postgres 12+), nên
// tập job bị khoá và được cập nhật đúng là tập `LIMIT n` đó.
fn postgres_statement(request: &ClaimRequest<'_>) -> WithQuery {
    let mut picked = candidates(request);
    picked.lock_with_behavior(LockType::Update, LockBehavior::SkipLocked);
    let cte = CommonTableExpression::new()
        .query(picked)
        .table_name(Alias::new(PICKED))
        .materialized(true)
        .to_owned();
    let ids = Query::select().column(Alias::new("id")).from(Alias::new(PICKED)).to_owned();
    WithClause::new().cte(cte).to_owned().query(update(request, ids))
}

/// The "pending run" condition: not finished, not permanently failed, due, and not held by anyone.
pub(crate) fn pending(now: Timestamp) -> Condition {
    Condition::all()
        .add(Expr::col(Alias::new("completed_at")).is_null())
        .add(Expr::col(Alias::new("failed_at")).is_null())
        .add(Expr::col(Alias::new("run_at")).lte(now))
        // Đã chạy đủ số lần mà chưa ghi được kết quả (tiến trình chết giữa chừng — hết bộ nhớ,
        // bị kill): không lấy lại nữa; lượt dọn đưa nó vào dead-letter queue.
        .add(Expr::col(Alias::new("attempts")).lt(Expr::col(Alias::new("max_attempts"))))
        .add(
            Condition::any()
                .add(Expr::col(Alias::new("claimed_until")).is_null())
                .add(Expr::col(Alias::new("claimed_until")).lt(now)),
        )
}

/// The condition "due" of [`pending`], limited to `kinds` when given.
pub(crate) fn pending_of(now: Timestamp, kinds: Option<&[&'static str]>) -> Condition {
    let condition = pending(now);
    match kinds {
        Some(kinds) => condition.add(Expr::col(Alias::new("kind")).is_in(kinds.iter().copied())),
        None => condition,
    }
}

fn candidates(request: &ClaimRequest<'_>) -> SelectStatement {
    let mut condition = pending_of(request.now, request.kinds);
    if let Some(tenant) = request.tenant {
        condition = condition.add(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()));
    }
    Query::select()
        .column(Alias::new("id"))
        .from(Alias::new(request.table))
        .cond_where(condition)
        .order_by(Alias::new("run_at"), Order::Asc)
        .order_by(Alias::new("id"), Order::Asc)
        .limit(request.limit)
        .to_owned()
}

fn update(request: &ClaimRequest<'_>, candidates: SelectStatement) -> UpdateStatement {
    Query::update()
        .table(Alias::new(request.table))
        .value(Alias::new("claimed_by"), request.worker)
        .value(Alias::new("claimed_until"), request.until)
        .value(Alias::new("attempts"), Expr::col(Alias::new("attempts")).add(1))
        .and_where(Expr::col(Alias::new("id")).in_subquery(candidates))
        .returning(Query::returning().columns(returned_columns(request.table)))
        .to_owned()
}

/// The columns a claim returns; `traceparent` only when table `table` has it.
pub(super) fn returned_columns(table: &str) -> Vec<Alias> {
    let mut columns = [
        "tenant_id",
        "id",
        "kind",
        "payload",
        "attempts",
        "max_attempts",
        "unique_key",
        "last_error",
    ]
    .map(Alias::new)
    .to_vec();
    if crate::telemetry::carries_trace(table) {
        columns.push(Alias::new(crate::telemetry::TRACEPARENT));
    }
    columns
}

pub(super) async fn run(
    database: &Database,
    statement: impl sea_orm::StatementBuilder,
) -> Result<Vec<ClaimedJob>, Error> {
    let connection = database.write();
    let backend = connection.get_database_backend();
    let rows = connection.query_all_raw(backend.build(&statement)).await?;
    rows.iter()
        .map(|row| {
            Ok(ClaimedJob {
                tenant: TenantId::from_uuid(row.try_get("", "tenant_id")?),
                id: row.try_get("", "id")?,
                kind: row.try_get("", "kind")?,
                payload: row.try_get("", "payload")?,
                attempts: row.try_get("", "attempts")?,
                max_attempts: row.try_get("", "max_attempts")?,
                unique_key: row.try_get("", "unique_key")?,
                last_error: row.try_get("", "last_error")?,
                // Cột không có trong câu trả về (bảng chưa có cột): không có trace để nối.
                traceparent: row
                    .try_get::<Option<String>>("", crate::telemetry::TRACEPARENT)
                    .ok()
                    .flatten(),
            })
        })
        .collect()
}

/// Extends the hold on job `id` of the kernel queue by a full term, through `transaction`: for the end of a long write
/// transaction on the database of the queue. A job nobody holds is left alone.
//
// SQLite có một kết nối ghi: vòng gia hạn của worker phải đợi transaction đó. Gia hạn ngay trong nó thì khi khoá ghi được
// nhả, không worker nào kịp nhận job trước lần gia hạn đang đợi.
pub(crate) async fn extend_claim<C: ConnectionTrait>(
    transaction: &C,
    id: Uuid,
) -> Result<(), Error> {
    let until = Timestamp::now()
        + SignedDuration::try_from(super::worker::LEASE).map_err(Error::internal)?;
    let update = Query::update()
        .table(Alias::new(super::table_name("kernel")))
        .value(Alias::new("claimed_until"), until)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .and_where(Expr::col(Alias::new("claimed_by")).is_not_null())
        .and_where(Expr::col(Alias::new("completed_at")).is_null())
        .and_where(Expr::col(Alias::new("failed_at")).is_null())
        .to_owned();
    transaction.execute(&update).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::sea_query::PostgresQueryBuilder;

    // Câu claim của Postgres khoá và cập nhật đúng tập do CTE `MATERIALIZED` chọn một lần.
    #[test]
    fn claim_postgres_dung_cte_materialized() {
        let now = Timestamp::UNIX_EPOCH;
        let request = ClaimRequest::new("reports_jobs", "w1", now, now, 7);
        let sql = postgres_statement(&request).to_string(PostgresQueryBuilder);
        // sea-query viết hai dấu cách trước `MATERIALIZED`: so theo token, không theo khoảng trắng.
        let sql = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            sql.starts_with(r#"WITH "picked" AS MATERIALIZED (SELECT "id" FROM "reports_jobs""#),
            "{sql}"
        );
        assert!(sql.contains("LIMIT 7 FOR UPDATE SKIP LOCKED)"), "{sql}");
        assert!(sql.contains(r#"UPDATE "reports_jobs" SET"#), "{sql}");
        assert!(sql.contains(r#"WHERE "id" IN (SELECT "id" FROM "picked")"#), "{sql}");
        assert!(sql.contains("RETURNING"), "{sql}");
    }
}
