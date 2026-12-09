//! Kết thúc và dọn upload session (xem đầu `sessions.rs`): huỷ / dọn / hỏng đều xoá dòng trong một transaction và
//! đẩy job [`REMOVE_PARTS`] xoá nội dung phần theo lô (chạy lại được tới khi xong); job [`PURGE_SESSIONS`] mỗi giờ
//! dọn phiên quá hạn; tài khoản bị xoá thì phiên của người đó bị xoá cùng nội dung.

use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::entitlement::EntitlementsHandle;
use autoxide_kernel::unstable::storage::{Storage as _, TenantStorage};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{
    PartRow, SESSION_COMPLETED, SESSION_COMPLETING, SESSION_FAILED, SESSION_PENDING, SessionRow,
    parts_prefix,
};
use crate::service::{FileService, STORAGE_LIMIT, storage_reference};

/// Job dọn phiên bỏ dở (mỗi giờ, trên mọi database: bảng nằm ở database của từng khách).
pub(crate) const PURGE_SESSIONS: &str = "files.purge_upload_sessions";
/// Job xoá nội dung phần của một phiên đã kết thúc.
pub(crate) const REMOVE_PARTS: &str = "files.remove_upload_parts";
/// Dòng của phiên đã kết thúc (xong, hỏng) được giữ chừng này sau hạn của nó (hoàn tất gọi lại trả cùng file).
const KEEP_ENDED: Duration = Duration::from_hours(24 * 7);
/// Số phiên đọc mỗi lượt khi dọn; job đi tiếp tới hết.
const PURGE_BATCH: u64 = 100;
/// Số phiên xoá mỗi transaction khi xoá tài khoản.
const ERASE_BATCH: usize = 200;
/// Số khoá liệt kê mỗi lượt khi xoá nội dung phần.
const REMOVE_BATCH: usize = 500;

/// Nội dung job [`REMOVE_PARTS`].
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RemovePartsJob {
    pub session_id: Uuid,
}

impl Job for RemovePartsJob {
    const KIND: &'static str = REMOVE_PARTS;
}

impl FileService {
    /// Trong `transaction` (đã khoá dòng phiên): xoá dòng phần và dòng phiên `id`, đẩy job xoá nội dung phần.
    pub(super) async fn end_session(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        transaction.delete::<PartRow>().filter(PartRow::SESSION_ID.eq(id)).exec().await?;
        transaction.delete::<SessionRow>().filter(SessionRow::ID.eq(id)).exec().await?;
        self.remove_parts_later(transaction, tenant, id).await
    }

    /// Trong `transaction`: đẩy job xoá nội dung phần của phiên `id` (một job mỗi phiên).
    pub(super) async fn remove_parts_later(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let options = EnqueueOptions::default().unique_while_pending(format!("parts:{id}"));
        let job = RemovePartsJob { session_id: id };
        self.jobs.enqueue(transaction, tenant, &job, options).await.map(drop)
    }

    /// Trả chỗ giữ trong hạn mức của phiên `id`. Lỗi chỉ ghi log: việc đã xong, chỗ sót được job đối soát của gói sửa
    /// lại (bộ đếm chỉ cộng phiên còn sống).
    pub(super) async fn release_hold(&self, tenant: &TenantContext, id: Uuid) {
        release_hold(Some(&self.entitlements), tenant, id).await;
    }

    /// Dọn phiên `pending` quá hạn trên database của `sweep` (mọi khách), từng lô tới hết: xoá dòng, trả chỗ giữ,
    /// đẩy job xoá nội dung. Một phiên lỗi (khách không mở được, database bận) không chặn phiên khác: đi tiếp theo
    /// con trỏ (`expires_at`, `id`), lần chạy sau thử lại. Xoá dòng của phiên đã kết thúc cũ. Chạy lại được. Trả số
    /// phiên bỏ dở đã dọn.
    pub(crate) async fn purge_sessions(
        &self,
        databases: &DatabaseRegistry,
        sweep: AllTenants<'_>,
        now: Timestamp,
    ) -> Result<u64, Error> {
        let mut removed = 0;
        let mut failed = 0;
        let mut after: Option<(Timestamp, Uuid)> = None;
        // Handle đọc sống suốt vòng lặp: câu truy vấn mượn nó.
        let read = sweep.read_latest();
        loop {
            let mut page = read
                .find::<SessionRow>()
                .filter(
                    SessionRow::STATUS
                        .is_in([SESSION_PENDING.to_owned(), SESSION_COMPLETING.to_owned()]),
                )
                .filter(SessionRow::EXPIRES_AT.lt(now));
            if let Some((expires_at, id)) = after {
                page = page.filter(
                    Cond::any().with(SessionRow::EXPIRES_AT.gt(expires_at)).with(
                        Cond::all()
                            .with(SessionRow::EXPIRES_AT.eq(expires_at))
                            .with(SessionRow::ID.gt(id)),
                    ),
                );
            }
            // tenant-scope: job dọn quét phiên quá hạn của mọi khách trên database này.
            let expired: Vec<(TenantKey, Uuid, Timestamp, String)> = page
                .order_asc(SessionRow::EXPIRES_AT)
                .order_asc(SessionRow::ID)
                .select((
                    SessionRow::TENANT_ID,
                    SessionRow::ID,
                    SessionRow::EXPIRES_AT,
                    SessionRow::STATUS,
                ))
                .limit(PURGE_BATCH)
                .all()
                .await?;
            let full = expired.len() as u64 == PURGE_BATCH;
            for (tenant_id, id, expires_at, status) in expired {
                after = Some((expires_at, id));
                let tenant = TenantId::from_uuid(tenant_id.as_uuid());
                let stuck = status == SESSION_COMPLETING;
                match self.purge_one(databases, tenant, id, stuck, now).await {
                    Ok(true) => removed += 1,
                    Ok(false) => {}
                    Err(error) => {
                        failed += 1;
                        tracing::warn!(session_id = %id, error = %error, "cannot remove an expired upload session");
                    }
                }
            }
            if !full {
                break;
            }
        }
        let transaction = sweep.begin_write().await?;
        transaction
            .delete::<SessionRow>()
            .filter(
                SessionRow::STATUS.is_in([SESSION_COMPLETED.to_owned(), SESSION_FAILED.to_owned()]),
            )
            .filter(SessionRow::EXPIRES_AT.lt(now - KEEP_ENDED))
            .exec()
            .await?;
        transaction.commit().await?;
        if removed > 0 || failed > 0 {
            tracing::info!(sessions = removed, failed, "abandoned upload sessions removed");
        }
        Ok(removed)
    }

    /// Dọn phiên `id` của khách `tenant_id` nếu nó vẫn `pending` và quá hạn (một phần vừa tới có thể đã gia hạn);
    /// `stuck`: phiên `completing` quá hạn hoàn tất, đánh dấu `failed`.
    async fn purge_one(
        &self,
        databases: &DatabaseRegistry,
        tenant_id: TenantId,
        id: Uuid,
        stuck: bool,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let tenant = databases.tenant(tenant_id).await?;
        if stuck {
            // `completing` quá hạn hoàn tất: job đã bỏ cuộc mà không kịp đánh dấu.
            self.fail_session(&tenant, id).await?;
            return Ok(true);
        }
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<SessionRow>()
            .for_update()
            .filter(SessionRow::ID.eq(id))
            .one()
            .await?;
        if !locked
            .is_some_and(|session| session.status == SESSION_PENDING && session.expires_at < now)
        {
            transaction.rollback().await?;
            return Ok(false);
        }
        self.end_session(&transaction, &tenant, id).await?;
        transaction.commit().await?;
        self.release_hold(&tenant, id).await;
        Ok(true)
    }
}

/// Trả chỗ giữ của phiên `id` qua `entitlements` (không có: module đang tắt, job đối soát sửa sau).
async fn release_hold(entitlements: Option<&EntitlementsHandle>, tenant: &TenantContext, id: Uuid) {
    let Some(entitlements) = entitlements else { return };
    if let Err(error) =
        entitlements.release(tenant.id(), &STORAGE_LIMIT, &storage_reference(id)).await
    {
        tracing::warn!(session_id = %id, error = %error, "cannot release the storage held by an upload session");
    }
}

/// Xoá nội dung mọi phần của phiên `session` ở nơi lưu `store`, từng trang khoá (cả phần không còn dòng nào trỏ
/// tới). Chạy lại được.
pub(super) async fn remove_parts(store: &TenantStorage, session: Uuid) -> Result<u64, Error> {
    let prefix = parts_prefix(session);
    let mut removed = 0;
    let mut after: Option<String> = None;
    loop {
        let page = store.list_keys(&prefix, after.as_deref(), REMOVE_BATCH).await?;
        for key in &page.keys {
            store.delete(key).await?;
            removed += 1;
        }
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(removed),
        }
    }
}

pub(crate) struct PurgeSessions {
    pub service: Arc<FileService>,
    pub databases: DatabaseRegistry,
}

#[autoxide_kernel::async_trait]
impl JobHandler for PurgeSessions {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.service
            .purge_sessions(
                &self.databases,
                job.all_tenants("abandoned upload sessions of every tenant"),
                Timestamp::now(),
            )
            .await
            .map(drop)
    }
}

/// Chạy job [`REMOVE_PARTS`].
pub(crate) struct RemoveParts {
    pub service: Arc<FileService>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for RemoveParts {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: RemovePartsJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant =
            job.tenant.as_ref().ok_or_else(|| Error::internal("a parts job without tenant"))?;
        // Phòng hờ: phiên còn sống (không bao giờ có job cho nó) thì không đụng tới phần của nó.
        let live = tenant
            .db()
            .read_latest()
            .find::<SessionRow>()
            .filter(SessionRow::ID.eq(payload.session_id))
            .filter(
                SessionRow::STATUS
                    .is_in([SESSION_PENDING.to_owned(), SESSION_COMPLETING.to_owned()]),
            )
            .one()
            .await?;
        if live.is_some() {
            return Ok(());
        }
        let removed = remove_parts(&self.service.store(tenant), payload.session_id).await?;
        tracing::debug!(session_id = %payload.session_id, removed, "upload parts removed");
        Ok(())
    }
}

/// Phiên tải lên của người dùng `user_id` cho bản xuất dữ liệu cá nhân (không kèm nội dung phần).
pub(crate) async fn export_sessions(
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<Vec<serde_json::Value>, Error> {
    let sessions = tenant
        .db()
        .read()
        .find::<SessionRow>()
        .filter(SessionRow::OWNER_ID.eq(user_id))
        .order_asc(SessionRow::ID)
        .all()
        .await?;
    Ok(sessions
        .iter()
        .map(|session| {
            serde_json::json!({
                "id": session.id,
                "name": session.name,
                "content_type": session.content_type,
                "size": session.size,
                "status": session.status,
                "file_id": session.file_id,
                "created_at": session.created_at,
                "expires_at": session.expires_at,
            })
        })
        .collect())
}

/// Tài khoản `user_id` bị xoá: xoá mọi phiên của người đó — nội dung phần (và file đang nối dở) TRƯỚC, dòng sau,
/// trả chỗ giữ. Lỗi xoá nội dung thì trả lỗi khi dòng còn nguyên: event được thử lại. File đã tạo từ phiên do phần
/// xoá file của người dùng lo (chạy sau, nên file một job hoàn tất vừa tạo cũng bị xoá).
pub(crate) async fn erase_user_sessions(
    tenant: &TenantContext,
    store: &TenantStorage,
    entitlements: Option<&EntitlementsHandle>,
    user_id: Uuid,
) -> Result<u64, Error> {
    let sessions = tenant
        .db()
        .read_latest()
        .find::<SessionRow>()
        .filter(SessionRow::OWNER_ID.eq(user_id))
        .all()
        .await?;
    for session in &sessions {
        if session.status != SESSION_COMPLETED {
            remove_parts(store, session.id).await?;
        }
    }
    // Từng lô, mỗi lô một transaction ngắn: một người có thể có rất nhiều phiên; danh sách `IN` dài vượt giới hạn
    // tham số của một câu.
    for batch in sessions.chunks(ERASE_BATCH) {
        let ids: Vec<Uuid> = batch.iter().map(|session| session.id).collect();
        let transaction = tenant.db().begin_write().await?;
        transaction
            .delete::<PartRow>()
            .filter(PartRow::SESSION_ID.is_in(ids.clone()))
            .exec()
            .await?;
        transaction.delete::<SessionRow>().filter(SessionRow::ID.is_in(ids)).exec().await?;
        transaction.commit().await?;
    }
    for session in &sessions {
        if matches!(session.status.as_str(), SESSION_PENDING | SESSION_COMPLETING) {
            release_hold(entitlements, tenant, session.id).await;
        }
    }
    Ok(sessions.len() as u64)
}

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod tests;
