//! User-trackable jobs: long imports, rebuilds… A module writes a
//! `kernel_job_runs` row (tenant-level, present in every data database) when it queues a job whose progress
//! the user needs to see; the worker marks it done / failed itself when the module's job finishes. Internal
//! jobs (sending mail, periodic schedules) have no row so they do not show up.
//!
//! - `GET /api/v1/kernel/jobs` - the caller's own jobs, or every job of the tenant with `kernel.jobs.read`;
//!   `GET /api/v1/kernel/jobs/{id}` - status, progress, result.
//! - `POST /api/v1/kernel/jobs/{id}/retry` (`kernel.jobs.manage`) - puts a permanently failed job back on
//!   the queue, with event `kernel.job_retried` (audit).
//!
//! The handlers (`rest`) and the MCP tools (`tools`) call the same [`JobRuns`] service; it reads and writes
//! through `tenant.db()`, so every statement is filtered by the caller's tenant.

use crate::time::Timestamp;

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::ExprTrait as _;
use sea_orm::sea_query::{Alias, Expr, Query as SqlQuery};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::access::Permission;
use crate::db::TenantKey;
use crate::error::Error;
use crate::event::{Actor, EventInfo};
use crate::tenancy::TenantContext;

mod rest;
mod service;
mod tools;

pub(crate) use rest::routes;
pub(crate) use service::{JobRuns, job_not_failed, may_see, requested_by, requeue};
pub(crate) use tools::tools;

pub(crate) const TABLE: &str = "kernel_job_runs";

/// View every trackable job of the tenant (not only one's own jobs).
pub(crate) const JOBS_READ: Permission = Permission::new(
    "kernel.jobs.read",
    "See every tracked background job of the tenant, and its jobs and event deliveries that failed for good.",
);
/// Re-run a failed job.
pub(crate) const JOBS_MANAGE: Permission = Permission::new(
    "kernel.jobs.manage",
    "Run a failed background job or event delivery of the tenant again.",
);

/// Event: a staff member re-runs a failed job.
pub(crate) const JOB_RETRIED: EventInfo =
    EventInfo::of::<JobRetried>("A failed background job was put back in the queue.");

/// Payload of `kernel.job_retried`: the job's module and kind.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub(crate) struct JobRetried {
    pub(crate) module: String,
    pub(crate) kind: String,
}

impl crate::event::Event for JobRetried {
    const NAME: &'static str = "kernel.job_retried";
}

/// Records the tracking row for job `id` of module `module` that was just queued (in the same transaction
/// as `enqueue`). A job queued hidden from the tenant's staff (`EnqueueOptions::hidden`) cannot be tracked: the
/// call fails. `label`: an English sentence for the viewer (e.g. "Export of the submissions of
/// “Contact”").
#[allow(clippy::too_many_arguments)]
pub async fn track<C: crate::db::Executor>(
    connection: &C,
    tenant: &TenantContext,
    module: &str,
    id: Uuid,
    kind: &str,
    label: &str,
    requested_by: Option<Uuid>,
    org_id: Option<Uuid>,
) -> Result<(), Error> {
    let connection = &crate::db::Via::of(connection);
    // Job ẩn khỏi nhân sự của khách (`EnqueueOptions::hidden`) không có dòng theo dõi: dòng đó hiện ở
    // `GET /api/v1/kernel/jobs` và chạy lại được qua `POST /jobs/{id}/retry`, trong khi dead-letter giấu nó.
    let table = crate::job::table_name(module);
    if crate::job::migration::has_hidden(connection, &table).await? {
        let select = SqlQuery::select()
            .column(Alias::new(crate::job::migration::HIDDEN))
            .from(Alias::new(&table))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        let hidden = match connection.query_one(&select).await? {
            Some(row) => row.try_get::<Option<bool>>("", crate::job::migration::HIDDEN)?,
            None => None,
        };
        if hidden == Some(true) {
            return Err(Error::internal(format!(
                "job {id} of `{module}` is hidden from the tenant's staff, so it cannot be tracked"
            )));
        }
    }
    let now = crate::job::queue::now();
    let insert = SqlQuery::insert()
        .into_table(Alias::new(TABLE))
        .columns([
            "id",
            "tenant_id",
            "module",
            "kind",
            "label",
            "requested_by",
            "org_id",
            "status",
            "created_at",
            "updated_at",
        ])
        .values_panic([
            id.into(),
            tenant.id().as_uuid().into(),
            module.into(),
            kind.into(),
            label.chars().take(500).collect::<String>().into(),
            requested_by.into(),
            org_id.into(),
            "queued".into(),
            now.into(),
            now.into(),
        ])
        .to_owned();
    connection.execute(&insert).await?;
    Ok(())
}

/// Event: a user-tracked job finished or failed permanently - the notifications module
/// notifies the requester ("the import is done").
pub(crate) const JOB_FINISHED: EventInfo =
    EventInfo::of::<JobFinished>("A background job someone asked for finished or failed for good.");

/// Payload of `kernel.job_finished`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
struct JobFinished {
    job_id: Uuid,
    kind: String,
    /// The English sentence of the job, e.g. "Import of the contacts file".
    label: String,
    /// `succeeded` or `failed`.
    status: String,
    requested_by: Uuid,
}

impl crate::event::Event for JobFinished {
    const NAME: &'static str = "kernel.job_finished";
}

/// Emits `kernel.job_finished` for job `id` of tenant `tenant`, if it is a job someone requested.
pub(crate) async fn announce(tenant: &TenantContext, id: Uuid, failed: bool) -> Result<(), Error> {
    let select = SqlQuery::select()
        .columns(["kind", "label", "requested_by"])
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .to_owned();
    // Đọc ngay sau khi ghi kết quả job: `fresh_connection` thấy bản vừa commit; pool đọc có thể là bản sao đọc còn trễ
    // (không thấy dòng → bỏ lỡ thông báo cho người yêu cầu).
    let Some(row) = tenant.database().fresh_connection().query_one(&select).await? else {
        return Ok(());
    };
    let Some(requested_by) = row.try_get::<Option<Uuid>>("", "requested_by")? else {
        return Ok(());
    };
    let event = JobFinished {
        job_id: id,
        kind: row.try_get("", "kind")?,
        label: row.try_get("", "label")?,
        status: if failed { "failed" } else { "succeeded" }.to_owned(),
        requested_by,
    };
    // Outbox của kernel ghi thẳng vào bảng event của kernel; bộ phát đọc nó ở lượt hỏi kế tiếp.
    let outbox = crate::event::Outbox::of_kernel();
    let transaction = tenant.database().begin_write().await?;
    outbox
        .record(
            &crate::db::Raw::of(&transaction),
            tenant,
            Actor::system(),
            Some(format!("kernel.job:{id}")),
            &event,
        )
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// Called by the worker when job `id` finishes (`error` is `None`) or fails permanently; a job that is not
/// tracked has no row and the call changes nothing.
pub(crate) async fn finish<C: ConnectionTrait>(
    connection: &C,
    id: Uuid,
    error: Option<&str>,
) -> Result<(), Error> {
    let now = crate::job::queue::now();
    let update = SqlQuery::update()
        .table(Alias::new(TABLE))
        .value(Alias::new("status"), if error.is_some() { "failed" } else { "succeeded" })
        .value(Alias::new("error"), error.map(str::to_owned))
        .value(Alias::new("finished_at"), now)
        .value(Alias::new("updated_at"), now)
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    connection.execute(&update).await?;
    Ok(())
}

/// A tracked background job.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct JobRunView {
    pub id: Uuid,
    /// Module that runs it.
    pub module: String,
    pub kind: String,
    /// What it does, in English.
    pub label: String,
    pub requested_by: Option<Uuid>,
    pub org_id: Option<Uuid>,
    /// `queued`, `running`, `succeeded` or `failed`.
    #[schema(example = "running")]
    pub status: String,
    /// `{done, total}` once the job reports it.
    pub progress: Option<JobProgress>,
    /// What the job produced (counts, ids, per-record results…), once it reports it.
    pub result: Option<Value>,
    /// Why it failed, when `failed`.
    pub error: Option<String>,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// How far a job is.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct JobProgress {
    pub done: i64,
    pub total: i64,
}

/// A row of `kernel_job_runs` (tenant level): one tracked job.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_job_runs", scope = tenant)]
pub(crate) struct JobRunRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub module: String,
    pub kind: String,
    pub label: String,
    pub requested_by: Option<Uuid>,
    pub org_id: Option<Uuid>,
    /// `queued`, `running`, `succeeded` or `failed`.
    pub status: String,
    pub progress_done: Option<i64>,
    pub progress_total: Option<i64>,
    /// JSON text.
    pub result: Option<String>,
    pub error: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

impl From<JobRunRow> for JobRunView {
    fn from(row: JobRunRow) -> Self {
        JobRunView {
            id: row.id,
            module: row.module,
            kind: row.kind,
            label: row.label,
            requested_by: row.requested_by,
            org_id: row.org_id,
            status: row.status,
            progress: row
                .progress_done
                .zip(row.progress_total)
                .map(|(done, total)| JobProgress { done, total }),
            result: row.result.and_then(|text| serde_json::from_str(&text).ok()),
            error: row.error,
            created_at: row.created_at,
            finished_at: row.finished_at,
        }
    }
}

/// Finished tracked jobs are kept this long (the requester's history), then deleted.
const KEEP_FINISHED: jiff::SignedDuration = jiff::SignedDuration::from_hours(24 * 90);

/// Deletes on `database` the tracked jobs finished more than [`KEEP_FINISHED`] ago, in batches; returns how many.
/// Run by the worker's hourly cleanup.
pub(crate) async fn purge(database: &crate::database::Database) -> Result<u64, Error> {
    let before = crate::job::queue::now() - KEEP_FINISHED;
    // tenant-scope: dọn theo hạn mọi khách của database, không đọc dữ liệu nào ra.
    let expired =
        sea_orm::sea_query::Condition::all().add(Expr::col(Alias::new("finished_at")).lt(before));
    crate::db::delete_in_batches(database.write(), TABLE, &["id"], expired).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigReader, ConfigSource, DatabaseConfig};
    use crate::database::Database;
    use crate::job::EnqueueOptions;
    use crate::migration::{Migrator, ModuleMigrations};
    use autoxide_testkit::TestDatabase;

    async fn migrated(url: &str) {
        let database = connect(&[("DATABASE_URL", url)]).await;
        let migrations = crate::ops::builtin::migrations();
        Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
    }

    async fn connect(pairs: &[(&str, &str)]) -> Database {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
    }

    // Job vừa tạo đọc lại được ngay cả khi pool đọc là bản sao đọc còn trễ (Postgres; ở đây: một database khác chưa
    // có dòng nào — trễ mãi). Trước đây `find` đọc trên pool đọc nên trả 404 cho chính job vừa tạo.
    #[tokio::test]
    async fn job_vua_tao_doc_lai_duoc_khi_ban_sao_doc_tre() {
        TestDatabase::run(async |test| {
            migrated(test.url()).await;
            let database = if test.url().starts_with("postgres") {
                let replica = test.extra_database().await.unwrap();
                migrated(&replica).await;
                connect(&[("DATABASE_URL", test.url()), ("DATABASE_READ_URL", &replica)]).await
            } else {
                connect(&[("DATABASE_URL", test.url())]).await
            };
            let tenant = TenantContext::default_on(database.clone());
            let user = Uuid::now_v7();
            let id = Uuid::now_v7();
            let transaction = tenant.db().begin_write().await.unwrap();
            track(&transaction, &tenant, "notes", id, "notes.export", "Export", Some(user), None)
                .await
                .unwrap();
            transaction.commit().await.unwrap();

            let runs = JobRuns::new(crate::event::Outbox::of_kernel());
            let found =
                runs.get(&tenant, &crate::access::Principal::new(user, []), id).await.unwrap();
            assert_eq!(found.id, id);
        })
        .await
        .unwrap();
    }

    // Job ẩn khỏi nhân sự của khách không có dòng theo dõi (dòng đó hiện ở `GET /kernel/jobs` và chạy lại được ở
    // đó): `track` từ chối; job thường thì theo dõi được.
    #[tokio::test]
    async fn job_an_khong_theo_doi_duoc() {
        TestDatabase::run(async |test| {
            migrated(test.url()).await;
            let database = connect(&[("DATABASE_URL", test.url())]).await;
            let tenant = TenantContext::default_on(database.clone());
            let queue = crate::job::JobQueue::new("kernel");
            let transaction = tenant.db().begin_write().await.unwrap();
            let via = crate::db::Via::of(&transaction);
            let mut ids = Vec::new();
            for options in [EnqueueOptions::default(), EnqueueOptions::default().hidden()] {
                let id = queue
                    .enqueue_value(
                        &via,
                        tenant.id(),
                        "kernel.test_job",
                        serde_json::json!({}),
                        options,
                    )
                    .await
                    .unwrap()
                    .unwrap();
                ids.push(id);
            }
            let shown = track(
                &transaction,
                &tenant,
                "kernel",
                ids[0],
                "kernel.test_job",
                "Shown",
                None,
                None,
            );
            shown.await.unwrap();
            let hidden = track(
                &transaction,
                &tenant,
                "kernel",
                ids[1],
                "kernel.test_job",
                "Hidden",
                None,
                None,
            );
            let refused = hidden.await.unwrap_err();
            assert!(format!("{refused:?}").contains("hidden"), "{refused:?}");
            transaction.rollback().await.unwrap();
        })
        .await
        .unwrap();
    }

    // Job đã xong quá hạn lưu thì bị dọn; còn hạn hay chưa xong thì giữ.
    #[tokio::test]
    async fn job_xong_qua_han_bi_don() {
        TestDatabase::run(async |test| {
            migrated(test.url()).await;
            let database = connect(&[("DATABASE_URL", test.url())]).await;
            let tenant = TenantContext::default_on(database.clone());
            let day = jiff::SignedDuration::from_hours(24);
            let now = crate::job::queue::now();
            let mut ids = Vec::new();
            for finished in [Some(now - day * 91), Some(now - day * 89), None] {
                let id = Uuid::now_v7();
                let transaction = tenant.db().begin_write().await.unwrap();
                track(&transaction, &tenant, "notes", id, "notes.export", "Export", None, None)
                    .await
                    .unwrap();
                let update = SqlQuery::update()
                    .table(Alias::new(TABLE))
                    .value(Alias::new("finished_at"), finished)
                    .and_where(Expr::col(Alias::new("id")).eq(id))
                    .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
                    .to_owned();
                crate::db::Via::of(&transaction).execute(&update).await.unwrap();
                transaction.commit().await.unwrap();
                ids.push(id);
            }
            assert_eq!(purge(&database).await.unwrap(), 1);
            let select =
                SqlQuery::select().column(Alias::new("id")).from(Alias::new(TABLE)).to_owned();
            let mut left: Vec<Uuid> = database
                .read()
                .query_all(&select)
                .await
                .unwrap()
                .iter()
                .map(|row| row.try_get("", "id").unwrap())
                .collect();
            left.sort();
            assert_eq!(left, ids[1..]);
        })
        .await
        .unwrap();
    }
}
