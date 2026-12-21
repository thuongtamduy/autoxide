//! Gắn file vào bản ghi của module khác (`api::Attachments`, bảng `files_attachments`).
//!
//! - Module chủ bản ghi tự kiểm quyền của người gọi trên bản ghi của nó (xem / sửa) rồi mới gọi vào đây; `files` tin
//!   bước kiểm đó cho `list` / `open` / `detach`. Riêng `attach` còn đòi người gọi được xem file theo luật của
//!   `files` (chủ file có `files.upload`, hay `files.manage`): không ai lấy được file của người khác bằng cách gắn nó
//!   vào bản ghi mình sửa được rồi đọc qua bản ghi.
//! - Route của `files` giữ luật cũ: `GET /files?attached_to=…` chỉ lọc trong số file người gọi vốn xem được. Biết
//!   khoá bản ghi không mở thêm quyền nào.
//! - File vào thùng rác: liên kết giữ nguyên nhưng file biến khỏi `list` / `open` (đọc mặc định bỏ dòng đã xoá);
//!   khôi phục thì hiện lại. Xoá vĩnh viễn: xoá luôn liên kết (`drop_links`, cùng transaction).
//! - Bản ghi bị xoá (module chủ gọi `detach_record`, hay event vòng đời `Removed` mà module chủ khai): gỡ mọi liên
//!   kết; file vẫn thuộc người tải lên. File mà người tải lên đã bị xoá tài khoản ([`NO_OWNER`]) và không còn gắn bản
//!   ghi nào thì vào thùng rác (không ai còn "là chủ" để dọn nó), theo hạn giữ thường.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::{ResourceChange, ResourceEvent};
use uuid::Uuid;

use crate::api::{FileInfo, OpenedFile, RecordKey};
use crate::entity::{AttachmentRow, FileRow, NO_OWNER};
use crate::events;
use crate::range::RangeRequest;
use crate::service::{FileService, details, file_not_found, info};

impl FileService {
    /// Gắn file `file_id` vào `record` (xem đầu file). Gắn lại: không lỗi, không event.
    pub(crate) async fn attach_file(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<FileInfo, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Đọc file trong transaction ghi, có khoá (dữ liệu dẫn tới một lần ghi: không đọc bản sao có thể trễ). Khoá dòng:
        // một lệnh xoá vĩnh viễn hay dọn tài khoản chạy song song xếp hàng, nên không để lại liên kết trỏ tới file đã
        // mất. File trong thùng rác thì không gắn được.
        let locked = transaction
            .find::<FileRow>()
            .filter(FileRow::ID.eq(file_id))
            .for_update()
            .one()
            .await?;
        // Luật xem của `files`: không gắn được file mình không xem được.
        let file = match crate::service::visible(principal, locked, file_id) {
            Ok(file) => file,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        let row = AttachmentRow {
            tenant_id: TenantKey::new(tenant.id()),
            record: record.as_str().to_owned(),
            file_id,
            created_at: Timestamp::now(),
        };
        let inserted = transaction
            .insert(row)
            .on_conflict_do_nothing([
                AttachmentRow::TENANT_ID.key(),
                AttachmentRow::RECORD.key(),
                AttachmentRow::FILE_ID.key(),
            ])
            .exec()
            .await?;
        if inserted > 0 {
            let event = events::FileAttached(snapshot(record.as_str(), file_id));
            let actor = Actor::from(principal);
            self.outbox
                .record(&transaction, tenant, actor, events::file_subject(file_id), &event)
                .await?;
            tracing::info!(file_id = %file_id, record = %record, "file attached");
        }
        transaction.commit().await?;
        Ok(info(&file))
    }

    /// Gỡ liên kết giữa `record` và file `file_id`. Không có liên kết: không lỗi.
    pub(crate) async fn detach_file(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let removed = self.unlink(&transaction, tenant, actor, record, Some(file_id)).await?;
        trash_unowned(&transaction, tenant, Some(&self.outbox), &removed).await?;
        transaction.commit().await
    }

    /// Gỡ mọi liên kết của `record`; trả số liên kết đã gỡ.
    pub(crate) async fn detach_record(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
    ) -> Result<u64, Error> {
        let transaction = tenant.db().begin_write().await?;
        let removed = self.unlink(&transaction, tenant, actor, record, None).await?;
        trash_unowned(&transaction, tenant, Some(&self.outbox), &removed).await?;
        transaction.commit().await?;
        Ok(removed.len() as u64)
    }

    /// Xoá liên kết của `record` (một file, hay mọi file) trong `transaction`, mỗi liên kết một event; trả ID các file
    /// vừa mất liên kết.
    async fn unlink(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        file_id: Option<Uuid>,
    ) -> Result<Vec<Uuid>, Error> {
        let matching = || {
            let find = transaction
                .find::<AttachmentRow>()
                .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()));
            match file_id {
                Some(file_id) => find.filter(AttachmentRow::FILE_ID.eq(file_id)),
                None => find,
            }
        };
        let mut delete = transaction
            .delete::<AttachmentRow>()
            .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()));
        if let Some(file_id) = file_id {
            delete = delete.filter(AttachmentRow::FILE_ID.eq(file_id));
        }
        // Khoá dòng file TRƯỚC dòng liên kết, theo ID: cùng thứ tự với `attach_file` (khoá file rồi chèn liên kết), nên
        // gỡ và gắn lại cùng cặp (bản ghi, file) không khoá chéo nhau trên Postgres.
        let candidates: Vec<Uuid> =
            matching().all().await?.into_iter().map(|row| row.file_id).collect();
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        transaction
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::ID.is_in(candidates.clone()))
            .order_asc(FileRow::ID)
            .for_update()
            .all()
            .await?;
        // Đọc có khoá rồi xoá: hai lệnh gỡ chạy song song không ghi hai event cho cùng một liên kết. Chỉ liên kết của
        // file đã khoá ở trên: liên kết của file vừa gắn sau lần đọc `candidates` để lệnh sau gỡ (không khoá file ngoài
        // thứ tự ID).
        let rows = matching()
            .filter(AttachmentRow::FILE_ID.is_in(candidates.clone()))
            .for_update()
            .all()
            .await?;
        delete.filter(AttachmentRow::FILE_ID.is_in(candidates)).exec().await?;
        for row in &rows {
            let event = events::FileDetached(snapshot(&row.record, row.file_id));
            self.outbox
                .record(transaction, tenant, actor, events::file_subject(row.file_id), &event)
                .await?;
        }
        Ok(rows.into_iter().map(|row| row.file_id).collect())
    }

    /// Một trang file (còn sống) gắn vào `record`, theo ID file.
    pub(crate) async fn attached(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        page: &PageRequest,
    ) -> Result<Page<FileInfo>, Error> {
        let read = tenant.db().read();
        let linked = read
            .sub(AttachmentRow::FILE_ID)
            .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()));
        let files = read.find::<FileRow>().filter(FileRow::ID.in_sub(linked));
        Ok(files.page(FileRow::ID, page).await?.map(|file| info(&file)))
    }

    /// File `file_id` kèm nội dung, nếu gắn vào `record` (và tải được: quét sạch hay không quét).
    pub(crate) async fn open_attached(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<OpenedFile, Error> {
        // `read_latest()`: vừa gỡ liên kết (hay vừa cách ly file) thì không còn mở được, kể cả khi bản sao đọc trễ.
        let read = tenant.db().read_latest();
        let linked = read
            .find::<AttachmentRow>()
            .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
            .filter(AttachmentRow::FILE_ID.eq(file_id))
            .exists()
            .await?;
        let file = read.find::<FileRow>().filter(FileRow::ID.eq(file_id)).one().await?;
        let file = file.filter(|_| linked).ok_or_else(|| file_not_found(file_id))?;
        let whole = RangeRequest::default();
        let download = self.serve(tenant, file, None, &whole, |_| false).await?;
        let download = download.ok_or_else(|| file_not_found(file_id))?;
        let content = download.content.ok_or_else(|| file_not_found(file_id))?;
        Ok(OpenedFile::new(info(&download.file), content))
    }
}

/// File không còn chủ ([`NO_OWNER`]) trong `ids` mà không còn gắn bản ghi nào: đưa vào thùng rác (người làm là hệ
/// thống), thu hồi link chia sẻ của nó — trong cùng `transaction` gỡ liên kết, nên không bao giờ còn lại một file không
/// chủ, không bản ghi nào giữ (tiến trình chết giữa hai bước thì cả hai không xảy ra). Khoá file theo ID tăng dần.
/// `outbox`: ghi event `files.file_deleted`; `None` khi module tắt (chế độ nghỉ không ghi event).
pub(crate) async fn trash_unowned(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    ids: &[Uuid],
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    let files = transaction
        .find::<FileRow>()
        .filter(FileRow::ID.is_in(ids.iter().copied()))
        .filter(FileRow::OWNER_ID.eq(NO_OWNER))
        .order_asc(FileRow::ID)
        .for_update()
        .all()
        .await?;
    for file in files {
        let held = transaction
            .find::<AttachmentRow>()
            .filter(AttachmentRow::FILE_ID.eq(file.id))
            .exists()
            .await?;
        if held {
            continue;
        }
        transaction.trash::<FileRow>(None).filter(FileRow::ID.eq(file.id)).exec().await?;
        crate::share::close_public_access(transaction, file.id).await?;
        if let Some(outbox) = outbox {
            let event = events::FileDeleted(Change::deleted(details(&file)));
            let subject = events::file_subject(file.id);
            outbox.record(transaction, tenant, Actor::system(), subject, &event).await?;
        }
        tracing::info!(file_id = %file.id, "file of a deleted account no record holds moved to the trash");
    }
    Ok(())
}

/// Điều kiện "liên kết tới bản ghi mang chính ID người dùng `user_id`" (`auth.user:<id>`, `hr.employee:<id>`…).
/// `RecordKey` lưu id dạng UUID ở một dạng chuẩn (chữ thường, có gạch nối), nên chỉ cần khớp một dạng.
pub(crate) fn own_record(user_id: Uuid) -> Cond<AttachmentRow> {
    AttachmentRow::RECORD.ends_with_verbatim(&format!(":{}", user_id.hyphenated()))
}

/// Xoá mọi liên kết của các file `ids` (đang bị xoá vĩnh viễn), trong `transaction` xoá dòng file.
pub(crate) async fn drop_links(transaction: &TenantTx, ids: &[Uuid]) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    transaction
        .delete::<AttachmentRow>()
        .filter(AttachmentRow::FILE_ID.is_in(ids.iter().copied()))
        .exec()
        .await?;
    Ok(())
}

fn snapshot(record: &str, file_id: Uuid) -> events::AttachmentSnapshot {
    events::AttachmentSnapshot { file_id, record: record.to_owned() }
}

#[autoxide_kernel::async_trait]
impl crate::api::Attachments for FileService {
    async fn attach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<FileInfo, Error> {
        self.attach_file(tenant, principal, record, file_id).await
    }

    async fn detach(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<(), Error> {
        self.detach_file(tenant, Actor::from(principal), record, file_id).await
    }

    async fn detach_record(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
    ) -> Result<u64, Error> {
        self.detach_record(tenant, Actor::from(principal), record).await
    }

    async fn list(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        page: &PageRequest,
    ) -> Result<Page<FileInfo>, Error> {
        self.attached(tenant, record, page).await
    }

    async fn open(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        file_id: Uuid,
    ) -> Result<OpenedFile, Error> {
        self.open_attached(tenant, record, file_id).await
    }
}

/// Bên nghe event vòng đời `Removed` của mọi loại bản ghi (module chủ khai `Manifest::resource_events`): gỡ mọi file
/// gắn vào bản ghi vừa bị xoá. Nhận lại event: không còn liên kết nào, không làm gì.
pub(crate) struct RecordRemoved {
    pub(crate) service: Arc<FileService>,
    pub(crate) events: Vec<ResourceEvent>,
}

impl RecordRemoved {
    /// Các event `Removed` trong `all` (mọi event vòng đời đã khai).
    pub(crate) fn removals(all: &[ResourceEvent]) -> Vec<ResourceEvent> {
        all.iter().filter(|event| event.change == ResourceChange::Removed).copied().collect()
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for RecordRemoved {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(subject) = event.subject.as_deref() else { return Ok(()) };
        for declared in self.events.iter().filter(|declared| declared.event == event.name) {
            let Some(id) = declared.id_in(subject) else { continue };
            // Khoá không hợp lệ (id lạ): không thể có liên kết nào mang nó.
            let Ok(record) = RecordKey::new(declared.kind, id) else { continue };
            self.service.detach_record(&event.tenant, Actor::system(), &record).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "attachments_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "attachments_race_tests.rs"]
mod race_tests;
