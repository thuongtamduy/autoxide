//! Hoàn tất upload session (xem đầu `sessions.rs`), chạy nền: nối hàng GiB không vừa thời gian của một request.
//!
//! - Request (`request_completion`): kiểm đủ mọi phần, đổi phiên `pending` → `completing` và đẩy job
//!   [`COMPLETE_SESSION`] trong CÙNG transaction (có job thì mới có trạng thái, và ngược lại); trả phiên (202). Gọi
//!   lại khi đang `completing` hay đã `completed` trả phiên như đang có, không đẩy job mới. Trong `completing` phiên
//!   không nhận phần, không huỷ được: nội dung các phần đứng yên.
//! - Job (`finish`): nối phần theo thứ tự vào chỗ cuối `files/<id phiên>` (ghi đè được: chạy lại cho cùng nội dung),
//!   vừa ghi vừa băm; SHA-256 cả file khác khai báo thì phiên quay lại `pending` với `error` (client gửi lại phần
//!   đúng rồi hoàn tất lại). Đạt thì một transaction khoá dòng phiên: còn `completing` thì tạo bản ghi `files_file`
//!   (ID = ID phiên) + event `files.file_uploaded`, đánh dấu phiên `completed`, xoá dòng phần, đẩy job xoá nội dung
//!   phần; rồi xác nhận chỗ đã giữ trong hạn mức. Job chạy lại (máy chủ chết giữa chừng) thấy phiên đã xong thì thôi.
//! - Lỗi nơi lưu: job trả lỗi, hàng đợi thử lại với backoff; hết lượt thử (`gave_up`) thì phiên thành `failed`,
//!   trả chỗ giữ, xoá phần — không bao giờ kẹt ở `completing`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::{ByteStream, Storage as _, TenantStorage};
use futures_util::{StreamExt as _, TryStreamExt as _};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    SessionState, as_i64, as_u64, deadline, session_expired, session_failed, session_incomplete,
    session_mismatch, write_measured,
};
use crate::entity::{
    FileRow, MAX_MISMATCHES, PartRow, SESSION_COMPLETED, SESSION_COMPLETING, SESSION_FAILED,
    SESSION_PENDING, SessionRow, part_key,
};
use crate::events;
use crate::service::{FileService, STORAGE_LIMIT, details, now, storage_reference};
use crate::uploads::forget;

/// Job nối các phần của một phiên thành file.
pub(crate) const COMPLETE_SESSION: &str = "files.complete_upload_session";
/// Thời gian tối đa từ lúc xin hoàn tất tới lúc job phải xong (gồm mọi lượt thử lại).
const COMPLETION_DEADLINE: autoxide_kernel::time::Duration =
    autoxide_kernel::time::Duration::from_hours(48);
/// Mã lỗi ghi vào phiên khi job hoàn tất hỏng hẳn.
const FAILED_CODE: &str = "files.upload_session_failed";

/// Nội dung job [`COMPLETE_SESSION`].
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CompleteSessionJob {
    pub session_id: Uuid,
}

impl Job for CompleteSessionJob {
    const KIND: &'static str = COMPLETE_SESSION;
}

impl FileService {
    /// Xin hoàn tất phiên `id`: đủ phần thì đổi sang `completing` và đẩy job. `files.upload` (phiên của mình) hay
    /// `files.manage`. Trả phiên như đang có.
    pub(crate) async fn request_completion(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<SessionState, Error> {
        let session = self.visible_session(tenant, principal, id).await?;
        if session.status == SESSION_PENDING {
            self.start_completion(tenant, id).await?;
        } else if session.status == SESSION_FAILED {
            return Err(session_failed(id));
        }
        self.session(tenant, principal, id).await
    }

    /// Transaction khoá dòng phiên: còn `pending`, chưa hết hạn, đủ phần thì đổi sang `completing` và đẩy job.
    async fn start_completion(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<SessionRow>()
            .for_update()
            .filter(SessionRow::ID.eq(id))
            .one()
            .await?;
        // Bị huỷ hay dọn giữa lúc đọc và lúc khoá: như không có; lệnh khác vừa đổi trạng thái: trả phiên như đang có.
        let Some(session) = locked else {
            transaction.rollback().await?;
            return Err(super::session_not_found(id));
        };
        let problem = if session.status != SESSION_PENDING {
            None
        } else if Timestamp::now() > session.expires_at {
            Some(session_expired(id))
        } else {
            let numbers: Vec<(i64,)> = transaction
                .find::<PartRow>()
                .filter(PartRow::SESSION_ID.eq(id))
                .order_asc(PartRow::NUMBER)
                .select((PartRow::NUMBER,))
                .all()
                .await?;
            let count = as_u64(session.part_count);
            (numbers.len() as u64 != count).then(|| {
                let first = (1..=count)
                    .zip(
                        numbers.iter().map(|(number,)| as_u64(*number)).chain(std::iter::repeat(0)),
                    )
                    .find(|(want, have)| want != have)
                    .map_or(1, |(want, _)| want);
                session_incomplete(id, count - numbers.len() as u64, first)
            })
        };
        if session.status != SESSION_PENDING || problem.is_some() {
            transaction.rollback().await?;
            return problem.map_or(Ok(()), Err);
        }
        transaction
            .update::<SessionRow>()
            .set(SessionRow::STATUS, SESSION_COMPLETING.to_owned())
            .set(SessionRow::ERROR, None)
            // Hạn hoàn tất: job (kể cả các lượt thử lại) xong trước đó rất lâu; quá hạn mà vẫn `completing` (máy chủ
            // chết đúng lúc job bỏ cuộc) thì job dọn đánh dấu `failed` — không bao giờ kẹt.
            .set(SessionRow::EXPIRES_AT, Timestamp::now() + COMPLETION_DEADLINE)
            .filter(SessionRow::ID.eq(id))
            .exec()
            .await?;
        let options = EnqueueOptions::default().unique_while_pending(format!("complete:{id}"));
        self.jobs
            .enqueue(&transaction, tenant, &CompleteSessionJob { session_id: id }, options)
            .await?;
        transaction.commit().await?;
        tracing::info!(session_id = %id, "upload session completing");
        Ok(())
    }

    /// Việc của job hoàn tất phiên `id` (xem đầu file). Chạy lại được.
    pub(crate) async fn finish_session(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let session = tenant
            .db()
            .read_latest()
            .find::<SessionRow>()
            .filter(SessionRow::ID.eq(id))
            .one()
            .await?;
        // Đã xong (lần chạy trước commit rồi mới chết), bị xoá cùng tài khoản: không còn gì để làm.
        let Some(session) = session.filter(|session| session.status == SESSION_COMPLETING) else {
            return Ok(());
        };
        let parts = tenant
            .db()
            .read_latest()
            .find::<PartRow>()
            .filter(PartRow::SESSION_ID.eq(id))
            .order_asc(PartRow::NUMBER)
            .all()
            .await?;
        let size = as_u64(session.size);
        if parts.len() as u64 != as_u64(session.part_count) {
            // Không xảy ra (đủ phần mới sang `completing`, rồi phần đứng yên); phòng hờ: trả về `pending`.
            return self.reopen(tenant, id, "files.upload_session_incomplete").await;
        }

        let key = crate::entity::storage_key(id);
        let store = Arc::new(self.store(tenant));
        let joined = join_parts(store.clone(), id, &parts);
        let (written, written_size, sha256) = write_measured(&store, &key, joined, size).await;
        if let Err(error) = written {
            // Lỗi nơi lưu (hay phần mất): hàng đợi thử lại; hết lượt thì `gave_up`.
            self.forget_unsaved(tenant, &store, id).await;
            return Err(error);
        }
        if written_size != size {
            self.forget_unsaved(tenant, &store, id).await;
            return Err(Error::internal(format!(
                "the parts of upload session {id} add up to {written_size} bytes, not {size}"
            )));
        }
        if let Some(declared) = session.sha256.as_deref().filter(|declared| *declared != sha256) {
            self.forget_unsaved(tenant, &store, id).await;
            let mismatch = session_mismatch(declared, &sha256);
            tracing::info!(session_id = %id, error = %mismatch, "upload session did not match its SHA-256");
            return self.reopen(tenant, id, mismatch.code()).await;
        }

        let file = FileRow {
            deleted_at: None,
            deleted_by: None,
            id,
            tenant_id: TenantKey::new(tenant.id()),
            owner_id: session.owner_id,
            name: session.name.clone(),
            content_type: session.content_type.clone(),
            size: as_i64(size)?,
            sha256,
            created_at: now(),
            scan_status: self.initial_scan_status(),
            scan_threat: None,
            scanned_at: None,
            scan_id: self.initial_scan_id(),
        };
        if !self.save_session_file(tenant, &session, &file).await? {
            // Phiên đã đổi (bị xoá cùng tài khoản): không để lại nội dung không ai trỏ tới.
            self.forget_unsaved(tenant, &store, id).await;
            return Ok(());
        }
        let reference = storage_reference(id);
        if let Err(error) = self.entitlements.confirm(tenant.id(), &STORAGE_LIMIT, &reference).await
        {
            // File đã có; chỗ giữ chưa xác nhận được thì job đối soát của gói sửa lại.
            tracing::warn!(file_id = %id, error = %error, "cannot confirm the storage of a completed upload session");
        }
        tracing::info!(file_id = %id, size, "upload session completed");
        metrics::counter!("files_uploaded_total").increment(1);
        Ok(())
    }

    /// Một transaction khoá dòng phiên: còn `completing` thì tạo bản ghi `file` (+ event), đánh dấu phiên xong, xoá
    /// dòng phần, đẩy job xoá nội dung phần. `false`: phiên không còn `completing`.
    async fn save_session_file(
        &self,
        tenant: &TenantContext,
        session: &SessionRow,
        file: &FileRow,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<SessionRow>()
            .for_update()
            .filter(SessionRow::ID.eq(session.id))
            .one()
            .await?;
        if !locked.is_some_and(|locked| locked.status == SESSION_COMPLETING) {
            transaction.rollback().await?;
            return Ok(false);
        }
        transaction.insert(file.clone()).exec().await?;
        self.queue_scan(&transaction, tenant, file).await?;
        transaction
            .update::<SessionRow>()
            .set(SessionRow::STATUS, SESSION_COMPLETED.to_owned())
            .set(SessionRow::FILE_ID, Some(file.id))
            .set(SessionRow::COMPLETED_AT, Some(now()))
            .filter(SessionRow::ID.eq(session.id))
            .exec()
            .await?;
        transaction.delete::<PartRow>().filter(PartRow::SESSION_ID.eq(session.id)).exec().await?;
        self.remove_parts_later(&transaction, tenant, session.id).await?;
        let event = events::FileUploaded(Change::created(details(file)));
        // Người làm là người bắt đầu phiên (job chạy thay họ).
        let actor = Actor::user(session.owner_id);
        let subject = events::file_subject(file.id);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Đưa phiên `id` đang `completing` về `pending` với lỗi `code` (client sửa được: gửi lại phần, hoàn tất lại).
    /// Hạn chờ phần tính lại như khi nhận một phần (không quá trần sống của phiên), không giữ hạn hoàn tất 48 giờ.
    /// Lần sai thứ [`MAX_MISMATCHES`] thì phiên thành `failed` (mỗi lần sai server nối lại cả file).
    async fn reopen(&self, tenant: &TenantContext, id: Uuid, code: &str) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<SessionRow>()
            .for_update()
            .filter(SessionRow::ID.eq(id))
            .one()
            .await?;
        let Some(session) = locked.filter(|session| session.status == SESSION_COMPLETING) else {
            transaction.rollback().await?;
            return Ok(());
        };
        let mismatches = session.mismatches + 1;
        if mismatches >= MAX_MISMATCHES {
            self.mark_failed(&transaction, tenant, id, code).await?;
            transaction.commit().await?;
            self.release_hold(tenant, id).await;
            tracing::info!(session_id = %id, mismatches, "upload session failed: completed wrong too often");
            return Ok(());
        }
        transaction
            .update::<SessionRow>()
            .set(SessionRow::STATUS, SESSION_PENDING.to_owned())
            .set(SessionRow::ERROR, Some(code.to_owned()))
            .set(SessionRow::MISMATCHES, mismatches)
            .set(SessionRow::EXPIRES_AT, deadline(session.created_at, now(), self.sessions.ttl))
            .filter(SessionRow::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Job hoàn tất phiên `id` hỏng hẳn: phiên `completing` thành `failed`, xoá dòng phần, đẩy job xoá nội dung, trả
    /// chỗ giữ, bỏ file nối dở.
    pub(crate) async fn fail_session(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<SessionRow>()
            .for_update()
            .filter(SessionRow::ID.eq(id))
            .one()
            .await?;
        if !locked.is_some_and(|session| session.status == SESSION_COMPLETING) {
            transaction.rollback().await?;
            return Ok(());
        }
        self.mark_failed(&transaction, tenant, id, FAILED_CODE).await?;
        transaction.commit().await?;
        self.release_hold(tenant, id).await;
        let store = self.store(tenant);
        self.forget_unsaved(tenant, &store, id).await;
        tracing::warn!(session_id = %id, "upload session failed: the storage kept failing");
        Ok(())
    }

    /// Trong `transaction` (đã khoá dòng phiên): phiên `id` thành `failed` với lỗi `code`, xoá dòng phần, đẩy job xoá
    /// nội dung phần. Người gọi trả chỗ giữ sau khi commit.
    async fn mark_failed(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        id: Uuid,
        code: &str,
    ) -> Result<(), Error> {
        transaction
            .update::<SessionRow>()
            .set(SessionRow::STATUS, SESSION_FAILED.to_owned())
            .set(SessionRow::ERROR, Some(code.to_owned()))
            .filter(SessionRow::ID.eq(id))
            .exec()
            .await?;
        transaction.delete::<PartRow>().filter(PartRow::SESSION_ID.eq(id)).exec().await?;
        self.remove_parts_later(transaction, tenant, id).await
    }

    /// Xoá nội dung `files/<id>` nối dở — chỉ khi chưa có bản ghi file nào trỏ tới nó (kể cả file trong thùng rác).
    async fn forget_unsaved(&self, tenant: &TenantContext, store: &TenantStorage, id: Uuid) {
        let latest = tenant.db().read_latest();
        let saved = latest.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(id)).one().await;
        if matches!(saved, Ok(None)) {
            forget(store, &crate::entity::storage_key(id)).await;
        }
    }
}

/// Nội dung các phần `parts` (đã theo số thứ tự) nối thành một luồng; mở từng phần khi tới lượt.
fn join_parts(store: Arc<TenantStorage>, session: Uuid, parts: &[PartRow]) -> ByteStream {
    let keys: Vec<String> = parts.iter().map(|part| part_key(session, part.id)).collect();
    futures_util::stream::iter(keys)
        .then(move |key| {
            let store = store.clone();
            async move {
                match store.get(&key).await? {
                    Some(stored) => Ok(stored.content),
                    None => Err(Error::internal(format!("upload part `{key}` is missing"))),
                }
            }
        })
        .try_flatten()
        .boxed()
}

/// Chạy job [`COMPLETE_SESSION`].
pub(crate) struct CompleteSession {
    pub service: Arc<FileService>,
}

impl CompleteSession {
    fn target(job: &JobContext) -> Result<(&TenantContext, Uuid), Error> {
        let payload: CompleteSessionJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a completion job without tenant"))?;
        Ok((tenant, payload.session_id))
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for CompleteSession {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (tenant, id) = Self::target(job)?;
        self.service.finish_session(tenant, id).await
    }

    async fn gave_up(&self, job: &JobContext, error: &str) {
        let Ok((tenant, id)) = Self::target(job) else { return };
        tracing::warn!(session_id = %id, error, "upload session completion gave up");
        if let Err(error) = self.service.fail_session(tenant, id).await {
            // Phiên còn `completing`: lần chạy tay (`autoxide jobs retry`) hay chính job chạy lại xử lý tiếp.
            tracing::warn!(session_id = %id, error = %error, "cannot mark an upload session as failed");
        }
    }
}
