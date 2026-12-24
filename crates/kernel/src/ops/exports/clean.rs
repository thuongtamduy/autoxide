//! The cleanup of a tenant's exports, `kernel.clean_export_files`: one job per tenant that has exported, queued with its
//! first export. It deletes the runs past `expires_at` with their files, then the files no run wants (an attempt cut off
//! while it wrote, runs dropped when the tenant was split); then it puts itself off until the next expiry, a day at most.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::files;
use super::rows::ExportRunRow;
use crate::db::Queries as _;
use crate::error::Error;
use crate::job::defer::Deferred;
use crate::job::{EnqueueOptions, Job, JobContext, JobHandler};
use crate::storage::{Storage as _, TenantStorage};
use crate::tenancy::{DatabaseRegistry, TenantContext};
use crate::time::{Duration, Timestamp};

/// The cleanup job.
pub(crate) const CLEAN_EXPORT_FILES: &str = "kernel.clean_export_files";

/// Runs deleted per pass, and passes per job; files looked at per page.
const BATCH: u64 = 200;
const PASSES: usize = 50;

/// The longest the job waits between two cleanups.
const EVERY: Duration = Duration::from_hours(24);

/// How long it waits after an error.
const AFTER_ERROR: Duration = Duration::from_hours(1);

/// Payload of `kernel.clean_export_files` (nothing: the job works on its tenant).
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct CleanExportFiles {}

impl Job for CleanExportFiles {
    const KIND: &'static str = CLEAN_EXPORT_FILES;
}

/// Queues the cleanup of the tenant (in the transaction of a new export), unless it is already waiting.
pub(crate) fn options() -> EnqueueOptions {
    EnqueueOptions::default()
        .run_at(Timestamp::now() + EVERY)
        .unique_while_pending(CLEAN_EXPORT_FILES)
        .max_attempts(i32::MAX)
}

/// The cleanup job.
pub(crate) struct CleanExports(pub(crate) DatabaseRegistry);

#[async_trait::async_trait]
impl JobHandler for CleanExports {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("an export cleanup without a tenant"))?;
        // Không bao giờ xong, cũng không bao giờ hỏng hẳn: job này sống cùng khách, lỗi tạm cộng dồn mà hết lượt thử thì file quá hạn
        // nằm lại mãi. Lỗi thì ghi log rồi hoãn; hoãn không tính lượt thử.
        let next = match clean(&self.0, tenant).await {
            Ok(next) => next,
            Err(error) => {
                tracing::error!(tenant_id = %tenant.id(), error = %error, "cannot clean the exports of a tenant");
                Timestamp::now() + AFTER_ERROR
            }
        };
        Err(Deferred::until(next).into())
    }
}

/// Deletes what is due; returns when to look again.
async fn clean(databases: &DatabaseRegistry, tenant: &TenantContext) -> Result<Timestamp, Error> {
    let now = Timestamp::now();
    // Không còn nơi lưu file (gỡ module `files`): giữ dòng, để khi có lại thì file vẫn được xoá.
    if databases.shared_storage().is_some() {
        let store = files::store(databases, tenant)?;
        expired(tenant, &store, now).await?;
        orphans(tenant, &store).await?;
    }
    let next: Option<(Timestamp,)> = tenant
        .db()
        .read_latest()
        .find::<ExportRunRow>()
        .filter(ExportRunRow::EXPIRES_AT.gt(now))
        .order_asc(ExportRunRow::EXPIRES_AT)
        .limit(1)
        .select((ExportRunRow::EXPIRES_AT,))
        .all()
        .await?
        .pop();
    let latest = now + EVERY;
    Ok(next.map_or(latest, |(at,)| at.min(latest)))
}

/// Deletes the runs that expired by `now`, each file before its row: a file that cannot be deleted now keeps its row for
/// the next cleanup.
async fn expired(
    tenant: &TenantContext,
    store: &TenantStorage,
    now: Timestamp,
) -> Result<(), Error> {
    // Đi tới theo ID: lượt nào chưa xoá được file thì bỏ qua, không gặp lại trong lần dọn này.
    let mut after = Uuid::nil();
    for _ in 0..PASSES {
        let due: Vec<(Uuid,)> = tenant
            .db()
            .read_latest()
            .find::<ExportRunRow>()
            .filter(ExportRunRow::EXPIRES_AT.lte(now))
            .filter(ExportRunRow::ID.gt(after))
            .order_asc(ExportRunRow::ID)
            .limit(BATCH)
            .select((ExportRunRow::ID,))
            .all()
            .await?;
        let Some((last,)) = due.last() else { break };
        after = *last;
        let mut done = Vec::new();
        for (id,) in due {
            match files::delete_run(store, id).await {
                Ok(()) => done.push(id),
                Err(error) => {
                    tracing::warn!(export_id = %id, error = %error, "cannot delete the file of an expired export");
                }
            }
        }
        // Kho hỏng hẳn thì dừng, không thử tới hết mọi lượt.
        if done.is_empty() {
            break;
        }
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction
            .delete::<ExportRunRow>()
            .filter(ExportRunRow::ID.is_in(done))
            .filter(ExportRunRow::EXPIRES_AT.lte(now))
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(tenant_id = %tenant.id(), deleted, "expired exports deleted");
    }
    Ok(())
}

/// Deletes the export files of the tenant that no run wants.
async fn orphans(tenant: &TenantContext, store: &TenantStorage) -> Result<(), Error> {
    let mut after: Option<String> = None;
    loop {
        let limit = usize::try_from(BATCH).unwrap_or(usize::MAX);
        let page = match store.list_keys(files::PREFIX, after.as_deref(), limit).await {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(tenant_id = %tenant.id(), error = %error, "cannot list the export files of a tenant");
                return Ok(());
            }
        };
        let found: Vec<(String, Uuid, Uuid)> = page
            .keys
            .into_iter()
            .filter_map(|key| files::parse(&key).map(|(id, attempt)| (key, id, attempt)))
            .collect();
        if !found.is_empty() {
            // Đọc SAU khi liệt kê: một lần chạy ghi `attempt` của nó vào dòng trước khi ghi file, nên file đã thấy thì
            // `attempt` của nó đã có ở đây.
            let ids: Vec<Uuid> = found.iter().map(|(_, id, _)| *id).collect();
            let wanted: HashSet<(Uuid, Option<Uuid>)> = tenant
                .db()
                .read_latest()
                .find::<ExportRunRow>()
                .filter(ExportRunRow::ID.is_in(ids))
                .filter(ExportRunRow::STATUS.is_in(["running".to_owned(), "succeeded".to_owned()]))
                .select((ExportRunRow::ID, ExportRunRow::ATTEMPT))
                .all()
                .await?
                .into_iter()
                .collect();
            for (key, id, attempt) in found {
                if wanted.contains(&(id, Some(attempt))) {
                    continue;
                }
                match store.delete(&key).await {
                    Ok(()) => tracing::info!(export_id = %id, "orphan export file deleted"),
                    Err(error) => {
                        tracing::warn!(export_id = %id, error = %error, "cannot delete an orphan export file");
                    }
                }
            }
        }
        after = page.next;
        if after.is_none() {
            return Ok(());
        }
    }
}
