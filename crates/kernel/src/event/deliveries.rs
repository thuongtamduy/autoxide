//! Per-subscriber delivery state: the `kernel_event_deliveries` table holds one
//! row for each (emitting module, event, subscribing module) whose delivery did not succeed in the event's fan-out
//! — the subscriber failed, panicked, ran out of time, or was not reached before the fan-out ran out of time.
//! Only that subscriber is retried, with its own backoff and its own dead-letter (`failed_at`); the others are
//! not held up. A fan-out where every subscriber succeeds writes nothing here.
//!
//! The table is a tenant-level queue of the kernel (like the `<module>_jobs` queues): it exists on every data database,
//! moves with the tenant, and must be empty for a split / merge.

use crate::time::Timestamp;
use jiff::SignedDuration;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, OnConflict, Order, Query};
use uuid::Uuid;

use super::Delivered;
use super::catch_ups::Owed;
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::TenantId;

/// The table name.
pub(crate) const TABLE: &str = "kernel_event_deliveries";

/// A row of [`TABLE`], for the dead-letter API (`GET /api/v1/kernel/dead-letter/events`): read and written through
/// `tenant.db()`, so always within the caller's tenant. The dispatcher's own sweep (every tenant) keeps its
/// hand-built statements below.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_event_deliveries", scope = tenant)]
pub(crate) struct DeliveryRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: crate::db::TenantKey,
    /// The emitting module (the event lives in `<module>_events`).
    pub module: String,
    pub event_id: Uuid,
    /// The subscribing module that did not get the event.
    pub subscriber: String,
    pub attempts: i32,
    pub next_attempt_at: Timestamp,
    pub claimed_until: Option<Timestamp>,
    pub delivered_at: Option<Timestamp>,
    /// Set when the delivery to this subscriber failed for good (the dead-letter queue).
    pub failed_at: Option<Timestamp>,
    pub last_error: Option<String>,
    pub created_at: Timestamp,
}

/// Whether every subscriber has finished with event `event_id` that module `emitter` recorded for `tenant`: its fan-out
/// ended and no subscriber still has to retry it. A finished event is deleted after a while, so one that is no longer
/// there is finished. For work that must come after what the other modules did with the event (tell a person that their
/// data is gone everywhere). Reads the last commit.
pub async fn finished_everywhere(
    tenant: &crate::tenancy::TenantContext,
    emitter: &str,
    event_id: Uuid,
) -> Result<bool, Error> {
    use crate::db::Queries as _;
    // Module phát chưa từng có bảng ở database này: không event nào của nó còn phải giao.
    if !crate::module::installed(emitter, &tenant.reading_latest()).await? {
        return Ok(true);
    }
    let fanning_out = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new(super::table_name(emitter)))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(event_id))
        .and_where(Expr::col(Alias::new("delivered_at")).is_null())
        .to_owned();
    if tenant.database().write().query_one(&fanning_out).await?.is_some() {
        return Ok(false);
    }
    // Đọc sau: dòng thử lại được ghi cùng transaction với `delivered_at`.
    let waiting = tenant
        .db()
        .read_latest()
        .find::<DeliveryRow>()
        .filter(DeliveryRow::MODULE.eq(emitter.to_owned()))
        .filter(DeliveryRow::EVENT_ID.eq(event_id))
        .filter(DeliveryRow::DELIVERED_AT.is_null())
        .exists()
        .await?;
    Ok(!waiting)
}

/// Those of `subjects` with an event `name` that module `emitter` recorded for `tenant` and that is not
/// [finished](finished_everywhere): a subscriber still has to handle it, so recording the same again adds nothing but one
/// more event to retry. At most a few hundred subjects a call. Reads the last commit.
pub async fn unfinished_about(
    tenant: &crate::tenancy::TenantContext,
    emitter: &str,
    name: &str,
    subjects: &[String],
) -> Result<std::collections::HashSet<String>, Error> {
    if subjects.is_empty() || !crate::module::installed(emitter, &tenant.reading_latest()).await? {
        return Ok(std::collections::HashSet::new());
    }
    let tenant_id = tenant.id().as_uuid();
    let retried = Query::select()
        .column(Alias::new("event_id"))
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant_id))
        .and_where(Expr::col(Alias::new("module")).eq(emitter))
        .and_where(Expr::col(Alias::new("delivered_at")).is_null())
        .to_owned();
    let select = Query::select()
        .distinct()
        .column(Alias::new("subject"))
        .from(Alias::new(super::table_name(emitter)))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant_id))
        .and_where(Expr::col(Alias::new("name")).eq(name))
        .and_where(Expr::col(Alias::new("subject")).is_in(subjects.iter().map(String::as_str)))
        .cond_where(
            Condition::any()
                .add(Expr::col(Alias::new("delivered_at")).is_null())
                .add(Expr::col(Alias::new("id")).in_subquery(retried)),
        )
        .to_owned();
    let rows = tenant.database().write().query_all(&select).await?;
    Ok(rows.iter().map(|row| row.try_get("", "subject")).collect::<Result<_, _>>()?)
}

/// Why a subscriber still has to receive an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Missed {
    /// The subscriber failed (error, panic or timeout); the text is stored as `last_error`.
    Failed(String),
    /// The fan-out ran out of time before reaching this subscriber; not counted as an attempt.
    NotReached,
}

/// One row of [`TABLE`] due for a retry.
pub(super) struct Retry {
    pub(super) id: Uuid,
    /// The emitting module (the event lives in `<module>_events`).
    pub(super) module: String,
    pub(super) event_id: Uuid,
    pub(super) subscriber: String,
    pub(super) attempts: i32,
}

/// Ends the fan-out of `event` (row of `events_table`): records a retry row for each subscriber in `missed` and
/// marks the event delivered, in ONE transaction - never "delivered" without the retries. `owed`: the modules that were
/// off, with the job each gets to catch up, queued in the same transaction.
///
/// A module whose job table was removed since the pass looked is left out: its absence never fails the delivery.
pub(super) async fn finish_fan_out(
    database: &Database,
    events_table: &Alias,
    module: &str,
    event: &Delivered,
    missed: &[(&'static str, Missed)],
    owed: &[Owed],
) -> Result<(), Error> {
    let finished = try_finish(database, events_table, module, event, missed, owed).await;
    match finished {
        Err(error) => match fewer(database, owed).await? {
            Some(left) => try_finish(database, events_table, module, event, missed, &left).await,
            None => Err(error),
        },
        Ok(()) => Ok(()),
    }
}

/// Those of `owed` whose job table still exists, when one was removed meanwhile: the write that failed can go without it.
async fn fewer(database: &Database, owed: &[Owed]) -> Result<Option<Vec<Owed>>, Error> {
    if owed.is_empty() {
        return Ok(None);
    }
    let left = super::catch_ups::installed(database, owed).await?;
    Ok((left.len() < owed.len()).then_some(left))
}

async fn try_finish(
    database: &Database,
    events_table: &Alias,
    module: &str,
    event: &Delivered,
    missed: &[(&'static str, Missed)],
    owed: &[Owed],
) -> Result<(), Error> {
    let now = Timestamp::now();
    if missed.is_empty() && owed.is_empty() {
        // Mọi bên đã nhận: một `UPDATE` như trước, không mở transaction.
        database.write().execute(&mark_delivered(events_table, event.id, now)).await?;
        metrics::counter!("events_delivered_total").increment(1);
        return Ok(());
    }
    let transaction = database.begin_write().await?;
    for (subscriber, missed) in missed {
        let (attempts, next_attempt_at, error) = match missed {
            Missed::Failed(error) => {
                tracing::warn!(
                    event_id = %event.id,
                    event = %event.name,
                    subscriber = *subscriber,
                    error = %error,
                    "event delivery failed for one subscriber; it alone will retry"
                );
                (1, now + crate::job::backoff::retry_delay(1), error.clone())
            }
            Missed::NotReached => (
                0,
                now,
                format!(
                    "not attempted yet: an earlier subscriber used up the {} second delivery time",
                    super::dispatcher::DELIVERY_TIMEOUT.as_secs()
                ),
            ),
        };
        let mut insert = Query::insert();
        insert
            .into_table(Alias::new(TABLE))
            .columns([
                Alias::new("id"),
                Alias::new("tenant_id"),
                Alias::new("module"),
                Alias::new("event_id"),
                Alias::new("subscriber"),
                Alias::new("attempts"),
                Alias::new("next_attempt_at"),
                Alias::new("last_error"),
                Alias::new("created_at"),
            ])
            .values([
                Uuid::now_v7().into(),
                event.tenant.id().as_uuid().into(),
                module.into(),
                event.id.into(),
                (*subscriber).into(),
                attempts.into(),
                next_attempt_at.into(),
                super::dispatcher::truncate(&error).into(),
                now.into(),
            ])
            .map_err(|error| Error::internal(format!("event delivery insert: {error}")))?
            // Một tiến trình khác đã chia event này (giữ quá hạn rồi bị nhận lại): dòng đã có, giữ dòng cũ. Không để
            // lệnh lỗi rồi bắt lỗi — Postgres huỷ cả transaction sau một lệnh lỗi.
            .on_conflict(
                OnConflict::columns([
                    Alias::new("tenant_id"),
                    Alias::new("module"),
                    Alias::new("event_id"),
                    Alias::new("subscriber"),
                ])
                .do_nothing()
                .to_owned(),
            );
        transaction.execute(&insert).await?;
    }
    for (module, kind) in owed {
        crate::job::catch_up::queue(&transaction, module, kind, event.tenant.id()).await?;
    }
    transaction.execute(&mark_delivered(events_table, event.id, now)).await?;
    transaction.commit().await?;
    metrics::counter!("events_delivered_total").increment(1);
    Ok(())
}

/// The statement marking event `id` of `events_table` delivered (fan-out finished).
fn mark_delivered(
    events_table: &Alias,
    id: Uuid,
    now: Timestamp,
) -> sea_orm::sea_query::UpdateStatement {
    Query::update()
        .table(events_table.clone())
        .value(Alias::new("delivered_at"), now)
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned()
}

/// Up to `limit` retry rows due now, oldest first.
pub(super) async fn due(database: &Database, limit: u64) -> Result<Vec<Retry>, Error> {
    let mut select = Query::select();
    select
        .columns(["id", "module", "event_id", "subscriber", "attempts"])
        .from(Alias::new(TABLE))
        .cond_where(super::dispatcher::pending(Timestamp::now()))
        .order_by(Alias::new("id"), Order::Asc)
        .limit(limit);
    let rows = database.write().query_all(&select).await?;
    rows.iter()
        .map(|row| {
            Ok(Retry {
                id: row.try_get("", "id")?,
                module: row.try_get("", "module")?,
                event_id: row.try_get("", "event_id")?,
                subscriber: row.try_get("", "subscriber")?,
                attempts: row.try_get("", "attempts")?,
            })
        })
        .collect()
}

/// The retry table as an `Alias`.
pub(super) fn table() -> Alias {
    Alias::new(TABLE)
}

/// Marks retry `id`, of an event of `tenant`, delivered (or skipped: nothing left to deliver), and queues the catch-up
/// jobs `owed` in the same transaction (see [`finish_fan_out`] for a job table removed meanwhile).
pub(super) async fn mark_done(
    database: &Database,
    id: Uuid,
    tenant: TenantId,
    owed: &[Owed],
) -> Result<(), Error> {
    match try_done(database, id, tenant, owed).await {
        Err(error) => match fewer(database, owed).await? {
            Some(left) => try_done(database, id, tenant, &left).await,
            None => Err(error),
        },
        Ok(()) => Ok(()),
    }
}

async fn try_done(
    database: &Database,
    id: Uuid,
    tenant: TenantId,
    owed: &[Owed],
) -> Result<(), Error> {
    let mut update = Query::update();
    update
        .table(table())
        .value(Alias::new("delivered_at"), Timestamp::now())
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .and_where(Expr::col(Alias::new("id")).eq(id));
    if owed.is_empty() {
        database.write().execute(&update).await?;
        return Ok(());
    }
    let transaction = database.begin_write().await?;
    for (module, kind) in owed {
        crate::job::catch_up::queue(&transaction, module, kind, tenant).await?;
    }
    transaction.execute(&update).await?;
    transaction.commit().await?;
    Ok(())
}

/// Retry `retry` failed again: schedules the next attempt with backoff, or moves it to the dead-letter queue
/// after [`MAX_ATTEMPTS`](super::MAX_ATTEMPTS) attempts - except the events of [`NEVER_GIVE_UP`], which retry
/// every hour forever.
pub(super) async fn mark_failed(
    database: &Database,
    retry: &Retry,
    event_name: &str,
    error: &str,
) -> Result<(), Error> {
    let now = Timestamp::now();
    let attempts = retry.attempts + 1;
    let message = super::dispatcher::truncate(error);
    let mut update = Query::update();
    update
        .table(table())
        .value(Alias::new("attempts"), attempts)
        .value(Alias::new("next_attempt_at"), now + crate::job::backoff::retry_delay(attempts))
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .value(Alias::new("last_error"), message.clone())
        .and_where(Expr::col(Alias::new("id")).eq(retry.id));
    // Xoá dữ liệu của tài khoản đã xoá là nghĩa vụ, không phải việc phụ: không bỏ cuộc, cứ thử lại (tối đa mỗi giờ
    // một lần) tới khi bên nhận này xong. Tài khoản đã mất nên người dùng không tự xin xoá lại được. Cắt cửa
    // vào tài khoản cũng vậy: bên nhận dừng thứ người lạ có thể đã dựng khi giữ tài khoản (luật tự động hoá), bỏ cuộc
    // thì không còn đường nào khác dừng chúng.
    let never_give_up = NEVER_GIVE_UP.contains(&event_name);
    if attempts >= super::MAX_ATTEMPTS && !never_give_up {
        update.value(Alias::new("failed_at"), now);
        tracing::error!(
            event_id = %retry.event_id,
            event = %event_name,
            subscriber = %retry.subscriber,
            attempts,
            error = %message,
            "event delivery to this subscriber failed for good; it will not be retried"
        );
        metrics::counter!("events_failed_total").increment(1);
    } else if attempts >= super::MAX_ATTEMPTS {
        tracing::error!(
            event_id = %retry.event_id,
            event = %event_name,
            subscriber = %retry.subscriber,
            attempts,
            error = %message,
            "an event that must reach every subscriber keeps failing in this module; it is retried every hour"
        );
    } else {
        tracing::warn!(
            event_id = %retry.event_id,
            event = %event_name,
            subscriber = %retry.subscriber,
            attempts,
            error = %message,
            "event delivery to this subscriber failed; will retry"
        );
    }
    database.write().execute(&update).await?;
    Ok(())
}

/// Events whose delivery to a subscriber never gives up (retried at most hourly after `MAX_ATTEMPTS`).
// Thu hồi một API key / grant OAuth cũng vậy: bên nhận dừng thứ credential đó đã dựng (luật tự động hoá chạy bằng
// quyền của nó); bỏ cuộc thì việc dừng chỉ còn trông vào lần kiểm lại lúc chạy.
const NEVER_GIVE_UP: [&str; 4] = [
    crate::privacy::USER_DELETED,
    crate::accounts::ACCESS_REVOKED,
    crate::accounts::API_KEY_REVOKED,
    crate::accounts::OAUTH_REVOKED,
];

/// Retry `id` can never succeed (its event row is gone or unreadable): straight to the dead-letter queue.
pub(super) async fn mark_dead(database: &Database, id: Uuid, error: &str) -> Result<(), Error> {
    let message = super::dispatcher::truncate(error);
    tracing::error!(retry_id = %id, error = %message, "an event retry cannot be delivered; it will not be retried");
    let mut update = Query::update();
    update
        .table(table())
        .value(Alias::new("failed_at"), Timestamp::now())
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .value(Alias::new("last_error"), message)
        .and_where(Expr::col(Alias::new("id")).eq(id));
    database.write().execute(&update).await?;
    metrics::counter!("events_failed_total").increment(1);
    Ok(())
}

/// Deletes the event rows of `events_table` (module `module`) delivered before `before` that no unfinished retry
/// (pending or dead-letter) still needs, and the rows that failed for good (unreadable) before `failed_before`.
pub(super) async fn cleanup(
    database: &Database,
    events_table: &str,
    module: &str,
    before: Timestamp,
    failed_before: Timestamp,
) -> Result<(), Error> {
    let open = Query::select()
        .column(Alias::new("event_id"))
        .from(table())
        .and_where(Expr::col(Alias::new("module")).eq(module))
        .and_where(Expr::col(Alias::new("delivered_at")).is_null())
        .to_owned();
    let condition = Condition::any()
        .add(
            Condition::all()
                .add(Expr::col(Alias::new("delivered_at")).lt(before))
                .add(Expr::col(Alias::new("id")).not_in_subquery(open)),
        )
        .add(failed_since(failed_before));
    // Theo lô, mỗi lô tự commit: lần dọn đầu sau thời gian nghỉ (cả tuần event) không giữ người ghi duy nhất của
    // SQLite suốt một câu xoá lớn.
    crate::db::delete_in_batches(database.write(), events_table, &["id"], condition).await?;
    Ok(())
}

/// Deletes retries delivered before `before`, and retries in the dead-letter queue since before `failed_before`.
pub(super) async fn cleanup_retries(
    database: &Database,
    before: Timestamp,
    failed_before: Timestamp,
) -> Result<(), Error> {
    let condition = Condition::any()
        .add(Expr::col(Alias::new("delivered_at")).lt(before))
        .add(failed_since(failed_before));
    crate::db::delete_in_batches(database.write(), TABLE, &["id"], condition).await?;
    Ok(())
}

/// Rows (events or retries) not delivered that failed for good before `before`; the condition follows the order of
/// the `(delivered_at, failed_at, …)` sweep index.
fn failed_since(before: Timestamp) -> Condition {
    Condition::all()
        .add(Expr::col(Alias::new("delivered_at")).is_null())
        .add(Expr::col(Alias::new("failed_at")).lt(before))
}

/// Retry `id` cannot run now (its tenant is moving, its emitting module is turned off): retry after `wait`,
/// without counting an attempt.
pub(super) async fn postpone(
    database: &Database,
    id: Uuid,
    wait: SignedDuration,
) -> Result<(), Error> {
    let mut update = Query::update();
    update
        .table(table())
        .value(Alias::new("next_attempt_at"), Timestamp::now() + wait)
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .and_where(Expr::col(Alias::new("id")).eq(id));
    database.write().execute(&update).await?;
    Ok(())
}

/// Retry `retry` cannot run now (its event's tenant cannot be read): retry after the backoff of one more attempt,
/// with the reason, and never go to the dead-letter queue for it — the event is not lost over an error that can be
/// fixed.
pub(super) async fn postpone_counted(
    database: &Database,
    retry: &Retry,
    error: &str,
) -> Result<(), Error> {
    let attempts = retry.attempts.saturating_add(1);
    let mut update = Query::update();
    update
        .table(table())
        .value(Alias::new("attempts"), attempts)
        .value(
            Alias::new("next_attempt_at"),
            Timestamp::now() + crate::job::backoff::retry_delay(attempts),
        )
        .value(Alias::new("claimed_until"), Option::<Timestamp>::None)
        .value(Alias::new("last_error"), super::dispatcher::truncate(error))
        .and_where(Expr::col(Alias::new("id")).eq(retry.id));
    database.write().execute(&update).await?;
    Ok(())
}

/// Unfinished retries (pending or dead-letter) of the events of `module`, for the backlog gauges.
pub(crate) fn open_condition(module: &str) -> Condition {
    Condition::all()
        .add(Expr::col(Alias::new("module")).eq(module))
        .add(Expr::col(Alias::new("delivered_at")).is_null())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Dọn theo lô (`DELETE_BATCH` = 3 trong test): 7 event đã giao từ lâu và 1 event hỏng hẳn từ lâu đi hết qua nhiều câu;
    // event còn lượt thử lại chưa xong và event mới giao còn nguyên; bảng thử lại bỏ dòng đã giao từ lâu.
    #[tokio::test]
    async fn don_event_va_luot_thu_lai_theo_lo() {
        autoxide_testkit::TestDatabase::run(async |test| {
            let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = crate::config::ConfigReader::new(&source);
            let config = crate::config::DatabaseConfig::read(&mut reader);
            let database = crate::database::Database::connect(&reader.finish(config).unwrap().0)
                .await
                .unwrap();
            let mut observed = database.clone();
            let deletes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counter = deletes.clone();
            observed.observe_statements(std::sync::Arc::new(move |sql: &str| {
                if sql.starts_with("DELETE") {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }));
            let write = observed.write();
            for sql in [
                "CREATE TABLE demo_events (id UUID PRIMARY KEY, delivered_at TIMESTAMP WITH TIME ZONE NULL, \
                 failed_at TIMESTAMP WITH TIME ZONE NULL)",
                "CREATE TABLE kernel_event_deliveries (id UUID PRIMARY KEY, module VARCHAR(64) NOT NULL, \
                 event_id UUID NOT NULL, delivered_at TIMESTAMP WITH TIME ZONE NULL, \
                 failed_at TIMESTAMP WITH TIME ZONE NULL)",
            ] {
                write.execute_unprepared(sql).await.unwrap();
            }
            let now = Timestamp::now();
            let old = now - SignedDuration::from_hours(24 * 30);
            let event = |delivered: Option<Timestamp>, failed: Option<Timestamp>| {
                let id = Uuid::now_v7();
                let insert = Query::insert()
                    .into_table(Alias::new("demo_events"))
                    .columns([Alias::new("id"), Alias::new("delivered_at"), Alias::new("failed_at")])
                    .values_panic([id.into(), delivered.into(), failed.into()])
                    .to_owned();
                (id, insert)
            };
            let retry = |event_id: Uuid, delivered: Option<Timestamp>| {
                Query::insert()
                    .into_table(table())
                    .columns(["id", "module", "event_id", "delivered_at", "failed_at"].map(Alias::new))
                    .values_panic([
                        Uuid::now_v7().into(),
                        "demo".into(),
                        event_id.into(),
                        delivered.into(),
                        Option::<Timestamp>::None.into(),
                    ])
                    .to_owned()
            };
            for _ in 0..7 {
                write.execute(&event(Some(old), None).1).await.unwrap();
            }
            write.execute(&event(None, Some(old)).1).await.unwrap();
            let (waiting, insert) = event(Some(old), None);
            write.execute(&insert).await.unwrap();
            write.execute(&retry(waiting, None)).await.unwrap();
            write.execute(&event(Some(now), None).1).await.unwrap();
            write.execute(&retry(Uuid::now_v7(), Some(old))).await.unwrap();

            let before = now - SignedDuration::from_hours(24);
            deletes.store(0, std::sync::atomic::Ordering::SeqCst);
            cleanup(&observed, "demo_events", "demo", before, before).await.unwrap();
            // 8 dòng xoá được, lô 3: ba câu (3 + 3 + 2).
            assert_eq!(deletes.swap(0, std::sync::atomic::Ordering::SeqCst), 3);
            cleanup_retries(&observed, before, before).await.unwrap();

            let ids = |table: &'static str| {
                let database = &database;
                async move {
                    let select = Query::select().column(Alias::new("id")).from(Alias::new(table)).to_owned();
                    let rows = database.write().query_all(&select).await.unwrap();
                    rows.iter().map(|row| row.try_get::<Uuid>("", "id").unwrap()).collect::<Vec<_>>()
                }
            };
            let events = ids("demo_events").await;
            assert_eq!(events.len(), 2, "{events:?}");
            assert!(events.contains(&waiting));
            assert_eq!(ids(TABLE).await.len(), 1);
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
