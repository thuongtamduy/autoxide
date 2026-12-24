//! File mà bản ghi của module phải giữ (`api::RecordFiles::keep` / `unkeep`): dấu `kept` trên liên kết. Còn dấu thì không
//! ai xoá được file, kể cả người tải lên và `files.manage`.
//!
//! Mọi đường làm mất một file, và chỗ chặn:
//!
//! - Đưa vào thùng rác (`DELETE /files/{id}`, tool `delete_file`) và xoá hẳn (`DELETE /files/trash/{id}`, tool
//!   `purge_file`): [`ensure_deletable`], 409 nêu loại bản ghi. Dấu đặt dưới khoá dòng file và chỉ trên file còn sống, nên
//!   file mang dấu không bao giờ nằm trong thùng rác; job dọn thùng rác vẫn bỏ qua file mang dấu ([`kept_among`]) cho chắc.
//! - Xoá tài khoản người tải lên: liên kết đã giữ file (`service/privacy.rs`). Riêng liên kết tới bản ghi mang chính ID người
//!   đó bị gỡ cả dấu: đó là dữ liệu về họ, quyền xoá của họ thắng (hợp đồng nói rõ cho module).
//! - Module chủ gỡ liên kết hay bản ghi bị xoá: dấu mất cùng liên kết, theo ý module chủ.
//! - Tách / gộp khách: dấu đi cùng liên kết, file đi (hay được chép) theo; gộp hai bản thì dấu của bên nào cũng còn.
//! - Ẩn / thôi công khai / cách ly virus không xoá file: không liên quan.
//!
//! File chỉ MƯỢN (`AttachmentRow::borrowed_from`) thì không đánh dấu được: không ai giữ mãi file của người khác bằng cách
//! gắn nó lúc nó đang công khai.

use std::collections::{BTreeSet, HashSet};

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::{Kept, RecordFiles, RecordKey, Which};
use crate::attachments::snapshot;
use crate::entity::AttachmentRow;
use crate::events;
use crate::takedown::{Writing, linked_to, links_of, lock, missing, named};

impl RecordFiles {
    /// Marks `files` of `record` as files the record must keep: until [`unkeep`](Self::unkeep), or until the file is
    /// detached from the record, nobody moves them to the trash or deletes them, their uploader and `files.manage`
    /// included (`409 files.file_kept`, which names the kind of the record). Marking again changes nothing.
    ///
    /// Only files the record holds in its own right: one [`borrowed`](Kept::borrowed) from its uploader, or already in the
    /// trash, is not kept. Read the answer before relying on it.
    pub async fn keep(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        files: Which<'_>,
    ) -> Result<Kept, Error> {
        let running = self.files.get()?;
        if !self.ready(tenant, record, running.is_some()).await? {
            return Ok(Kept { not_attached: named(files), ..Kept::default() });
        }
        let outbox = running.as_ref().map(|files| &files.0.outbox);
        keep(tenant, outbox, actor, record, files).await
    }

    /// Ends [`keep`](Self::keep) for `files` of `record`: they can be deleted again, unless another record must keep them.
    /// Not kept: changes nothing.
    pub async fn unkeep(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        files: Which<'_>,
    ) -> Result<(), Error> {
        let running = self.files.get()?;
        if !self.ready(tenant, record, running.is_some()).await? {
            return Ok(());
        }
        let outbox = running.as_ref().map(|files| &files.0.outbox);
        unkeep(tenant, outbox, actor, record, files).await
    }
}

async fn keep(
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    actor: Actor,
    record: &RecordKey,
    files: Which<'_>,
) -> Result<Kept, Error> {
    let transaction = tenant.db().begin_write().await?;
    let writing = Writing { transaction: &transaction, tenant, outbox, actor };
    let wanted = linked_to(&transaction, record, files).await?;
    // Khoá dòng file rồi đọc lại liên kết, như mọi đường khác: lệnh xoá chạy song song hoặc xong trước (file đã vào thùng
    // rác, ta không đánh dấu), hoặc chờ ta rồi thấy dấu.
    let rows = lock(&transaction, &wanted).await?;
    let holders = links_of(&transaction, &wanted).await?;
    let mut kept = Kept::default();
    let (mut linked, mut marked) = (Vec::new(), Vec::new());
    for file in &rows {
        let links = holders.get(&file.id).map(Vec::as_slice).unwrap_or_default();
        let Some(own) = links.iter().find(|link| link.record == record.as_str()) else { continue };
        linked.push(file.id);
        if own.kept == Some(true) {
            kept.kept.push(file.id);
        } else if own.borrowed_from(file) {
            kept.borrowed.push(file.id);
        } else if file.deleted_at.is_some() {
            kept.in_trash.push(file.id);
        } else {
            kept.kept.push(file.id);
            marked.push(file.id);
            let event = events::FileKept(snapshot(record.as_str(), file.id));
            writing.record(file.id, &event).await?;
        }
    }
    set_kept(&transaction, record, &marked, Some(true)).await?;
    transaction.commit().await?;
    kept.not_attached = missing(files, &linked);
    Ok(kept)
}

async fn unkeep(
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    actor: Actor,
    record: &RecordKey,
    files: Which<'_>,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    let writing = Writing { transaction: &transaction, tenant, outbox, actor };
    let wanted = linked_to(&transaction, record, files).await?;
    lock(&transaction, &wanted).await?;
    let mut ended: Vec<Uuid> = links_of(&transaction, &wanted)
        .await?
        .into_values()
        .flatten()
        .filter(|link| link.record == record.as_str() && link.kept == Some(true))
        .map(|link| link.file_id)
        .collect();
    ended.sort_unstable();
    for file in &ended {
        let event = events::FileUnkept(snapshot(record.as_str(), *file));
        writing.record(*file, &event).await?;
    }
    set_kept(&transaction, record, &ended, None).await?;
    transaction.commit().await
}

async fn set_kept(
    transaction: &TenantTx,
    record: &RecordKey,
    ids: &[Uuid],
    kept: Option<bool>,
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    transaction
        .update::<AttachmentRow>()
        .set(AttachmentRow::KEPT, kept)
        .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
        .filter(AttachmentRow::FILE_ID.is_in(ids.iter().copied()))
        .exec()
        .await
        .map(drop)
}

/// Các liên kết mang dấu phải giữ của các file `ids`.
async fn keepers(transaction: &TenantTx, ids: &[Uuid]) -> Result<Vec<AttachmentRow>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    transaction
        .find::<AttachmentRow>()
        .filter(AttachmentRow::FILE_ID.is_in(ids.iter().copied()))
        .filter(AttachmentRow::KEPT.eq(Some(true)))
        .all()
        .await
}

/// Trong `transaction` đã khoá dòng file `id`: không bản ghi nào phải giữ nó, không thì 409 nêu các loại bản ghi. Chỉ nêu
/// loại, không nêu ID: người xoá file có thể không được biết bản ghi nào.
pub(crate) async fn ensure_deletable(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    let kinds: BTreeSet<String> = keepers(transaction, &[id])
        .await?
        .iter()
        .map(|link| link.record.split(':').next().unwrap_or_default().to_owned())
        .collect();
    if kinds.is_empty() {
        return Ok(());
    }
    let kinds: Vec<String> = kinds.into_iter().collect();
    Err(Error::conflict(
        "files.file_kept",
        "File `{id}` cannot be deleted: it is needed by a record of kind {kinds}. It can be deleted once that record no \
         longer needs it.",
    )
    .with_param("id", id)
    .with_param("kinds", kinds.join(", ")))
}

/// Những file trong `ids` mà một bản ghi phải giữ.
pub(crate) async fn kept_among(
    transaction: &TenantTx,
    ids: &[Uuid],
) -> Result<HashSet<Uuid>, Error> {
    Ok(keepers(transaction, ids).await?.into_iter().map(|link| link.file_id).collect())
}

#[cfg(test)]
mod tests;
