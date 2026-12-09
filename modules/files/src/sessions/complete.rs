//! Hoàn tất upload session: nối các phần thành một file mới (xem đầu `sessions.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::storage::{ByteStream, Storage as _, TenantStorage};
use futures_util::{StreamExt as _, TryStreamExt as _};
use uuid::Uuid;

use super::{
    as_i64, as_u64, session_changed, session_expired, session_incomplete, session_mismatch,
    write_measured,
};
use crate::entity::{FileRow, PartRow, SESSION_COMPLETED, SESSION_PENDING, SessionRow, part_key};
use crate::events;
use crate::service::{FileService, STORAGE_LIMIT, details, now, storage_reference};
use crate::uploads::{Completed, forget};

impl FileService {
    /// Hoàn tất phiên `id`: nối các phần thành file. `files.upload` (phiên của mình) hay `files.manage`.
    pub(crate) async fn complete_session(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Completed, Error> {
        let session = self.visible_session(tenant, principal, id).await?;
        if let Some(file_id) = session.file_id {
            return self.existing(tenant, principal, file_id).await.map(Completed::Existing);
        }
        if Timestamp::now() > session.expires_at {
            return Err(session_expired(id));
        }
        // `read_latest()`: phần vừa nhận chưa tới bản sao đọc vẫn thấy.
        let parts = tenant
            .db()
            .read_latest()
            .find::<PartRow>()
            .filter(PartRow::SESSION_ID.eq(id))
            .order_asc(PartRow::NUMBER)
            .all()
            .await?;
        let count = as_u64(session.part_count);
        if parts.len() as u64 != count {
            // Lệnh hoàn tất khác có thể vừa xong giữa lúc ta đọc phiên và đọc phần (nó xoá dòng phần).
            if let Some(file) = self.finished(tenant, principal, id).await? {
                return Ok(Completed::Existing(file));
            }
            let first = (1..=count)
                .zip(parts.iter().map(|part| as_u64(part.number)).chain(std::iter::repeat(0)))
                .find(|(want, have)| want != have)
                .map_or(1, |(want, _)| want);
            return Err(session_incomplete(id, count - parts.len() as u64, first));
        }

        // Nối các phần vào chỗ cuối của một file MỚI (của riêng lệnh này), vừa ghi vừa băm.
        let file_id = Uuid::now_v7();
        let final_key = crate::entity::storage_key(file_id);
        let store = Arc::new(self.store(tenant));
        let joined = join_parts(store.clone(), id, &parts);
        let size = as_u64(session.size);
        let (written, written_size, sha256) =
            write_measured(&store, &final_key, joined, size).await;
        let outcome = match written {
            Ok(()) if written_size != size => Err(Error::internal(format!(
                "the parts of upload session {id} add up to {written_size} bytes, not {size}"
            ))),
            Ok(()) => match &session.sha256 {
                Some(declared) if *declared != sha256 => Err(session_mismatch(declared, &sha256)),
                _ => Ok(()),
            },
            Err(error) => Err(error),
        };
        if let Err(error) = outcome {
            forget(&*store, &final_key).await;
            // Phần biến mất giữa lúc đọc: thường là một lệnh hoàn tất khác vừa xong (nó xoá phần).
            return match self.finished(tenant, principal, id).await? {
                Some(file) => Ok(Completed::Existing(file)),
                None => Err(error),
            };
        }

        // Hạn mức dung lượng: theo cỡ thật, giữ chỗ trước khi lưu bản ghi (như upload thường).
        let reference = storage_reference(file_id);
        let amount = as_i64(size)?;
        if let Err(error) =
            self.entitlements.reserve(tenant.id(), &STORAGE_LIMIT, amount, &reference).await
        {
            forget(&*store, &final_key).await;
            return Err(error);
        }
        let file = FileRow {
            id: file_id,
            tenant_id: TenantKey::new(tenant.id()),
            owner_id: session.owner_id,
            name: session.name.clone(),
            content_type: session.content_type.clone(),
            size: amount,
            sha256,
            created_at: now(),
        };
        let parts: Vec<Uuid> = parts.iter().map(|part| part.id).collect();
        let saved = self.save_session_file(tenant, principal, id, &file, &parts).await;
        if !matches!(saved, Ok(true)) {
            forget(&*store, &final_key).await;
            self.entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await?;
            saved?;
            // Lệnh hoàn tất khác commit trước, hay phần bị gửi lại giữa chừng.
            return match self.finished(tenant, principal, id).await? {
                Some(file) => Ok(Completed::Existing(file)),
                None => Err(session_changed(id)),
            };
        }
        self.entitlements.confirm(tenant.id(), &STORAGE_LIMIT, &reference).await?;
        for part in parts {
            forget(&*store, &part_key(id, part)).await;
        }
        tracing::info!(session_id = %id, file_id = %file_id, size, "upload session completed");
        metrics::counter!("files_uploaded_total").increment(1);
        Ok(Completed::Created(file))
    }

    /// Một transaction khoá dòng phiên `session_id`: còn `pending` và danh sách phần đúng là `parts` thì tạo bản
    /// ghi `file` (+ event), đánh dấu phiên xong, xoá dòng phần. `false`: phiên đã đổi (xong, huỷ, hay phần bị gửi
    /// lại giữa chừng).
    async fn save_session_file(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        session_id: Uuid,
        file: &FileRow,
        parts: &[Uuid],
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<SessionRow>()
            .for_update()
            .filter(SessionRow::ID.eq(session_id))
            .one()
            .await?;
        let mut current: Vec<Uuid> = transaction
            .find::<PartRow>()
            .filter(PartRow::SESSION_ID.eq(session_id))
            .select((PartRow::ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        current.sort_unstable();
        let mut expected = parts.to_vec();
        expected.sort_unstable();
        if !locked.is_some_and(|session| session.status == SESSION_PENDING) || current != expected {
            transaction.rollback().await?;
            return Ok(false);
        }
        transaction.insert(file.clone()).exec().await?;
        transaction
            .update::<SessionRow>()
            .set(SessionRow::STATUS, SESSION_COMPLETED.to_owned())
            .set(SessionRow::FILE_ID, Some(file.id))
            .set(SessionRow::COMPLETED_AT, Some(now()))
            .filter(SessionRow::ID.eq(session_id))
            .exec()
            .await?;
        transaction.delete::<PartRow>().filter(PartRow::SESSION_ID.eq(session_id)).exec().await?;
        let event = events::FileUploaded(Change::created(details(file)));
        let actor = Actor::from(principal);
        let subject = events::file_subject(file.id);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// File của phiên `id` nếu phiên đã xong (lệnh hoàn tất khác vừa thắng).
    async fn finished(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Option<crate::service::FileRecord>, Error> {
        let session = tenant
            .db()
            .read_latest()
            .find::<SessionRow>()
            .filter(SessionRow::ID.eq(id))
            .one()
            .await?;
        match session.and_then(|session| session.file_id) {
            Some(file_id) => self.existing(tenant, principal, file_id).await.map(Some),
            None => Ok(None),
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
                    // Phần bị gửi lại (nội dung cũ đã xoá) giữa lúc ta nối: client hoàn tất lại là xong.
                    None => Err(session_changed(session)),
                }
            }
        })
        .try_flatten()
        .boxed()
}
