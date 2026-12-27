//! Gắn file vào bản ghi của module khác (`api::Attachments`, bảng `files_attachments`).
//!
//! - Module chủ bản ghi tự kiểm quyền của người gọi trên bản ghi của nó (xem / sửa) rồi mới gọi vào đây; `files` tin
//!   bước kiểm đó cho `list` / `open` / `detach`. Riêng `attach` còn đòi người gọi được xem file theo luật của
//!   `files` (chủ file có `files.upload`, hay `files.manage`): không ai lấy được file của người khác bằng cách gắn nó
//!   vào bản ghi mình sửa được rồi đọc qua bản ghi.
//! - Không xem được file nhưng file ĐANG công khai: gắn được, liên kết là MƯỢN (`AttachmentRow::is_borrowed`) nên không
//!   thêm quyền gì trên file của người khác: đọc qua bản ghi chỉ khi file còn công khai (`AttachmentRow::reads`); chủ vẫn
//!   xoá, thôi công khai được; bản ghi bị ẩn hay xoá không đóng file (`takedown.rs`); không đánh dấu phải giữ được (`keep.rs`). Đổi lại, file còn
//!   công khai lúc tài khoản người tải bị xoá thì ở lại với bản ghi. Người xem được file gắn lại thì hết mượn.
//! - Route của `files` giữ luật cũ: `GET /files?attached_to=…` chỉ lọc trong số file người gọi vốn xem được. Biết
//!   khoá bản ghi không mở thêm quyền nào.
//! - File vào thùng rác: liên kết giữ nguyên nhưng file biến khỏi `list` / `open` (đọc mặc định bỏ dòng đã xoá);
//!   khôi phục thì hiện lại. Xoá vĩnh viễn: xoá luôn liên kết (`drop_links`, cùng transaction).
//! - Bản ghi bị xoá (module chủ gọi `RecordFiles::withdraw`, hay event vòng đời `Removed` mà module chủ khai): gỡ mọi
//!   liên kết, file không còn bản ghi nào giữ thì thôi công khai (`takedown.rs`); file vẫn thuộc người
//!   tải lên. File mà người tải lên đã bị xoá tài khoản ([`NO_OWNER`]) và không còn gắn bản ghi nào thì vào thùng rác (không ai còn "là chủ" để dọn nó), theo hạn giữ thường.

use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::{ResourceChange, ResourceEvent};
use uuid::Uuid;

use crate::api::{FileInfo, OpenedFile, RecordKey, Which};
use crate::entity::{AttachmentRow, FileRow, NO_OWNER};
use crate::events;
use crate::range::RangeRequest;
use crate::service::{FileService, details, file_not_found, info};
use crate::takedown::{
    Cause, Writing, after_loss, hidden_snapshot, hold_from, links_of, set_withheld, settle,
};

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
        // Luật xem của `files`: không gắn được file mình không xem được, trừ file ai cũng tải được — chỉ là mượn. Lỗi vẫn là
        // lỗi của luật xem: không lộ file riêng tư có tồn tại. Phiên phải xác nhận lại (`step_up_required`) thì báo, không lặng
        // lẽ gắn thành mượn: xác nhận xong người này được gắn thật.
        let public = locked.clone().filter(crate::public::served_publicly);
        let (file, borrowed) = match (crate::service::visible(principal, locked, file_id), public) {
            (Ok(file), _) => (file, false),
            (Err(error), Some(file)) if error.code() != "step_up_required" => (file, true),
            (Err(error), _) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        // File đang bị giữ lại (`takedown.rs`): liên kết này là gắn SAU, kể cả khi đồng hồ máy này chạy chậm hơn máy đã ẩn.
        let now = Timestamp::now();
        let created_at = file.withheld_at.map_or(now, |since| since.max(now));
        let row = AttachmentRow {
            tenant_id: TenantKey::new(tenant.id()),
            record: record.as_str().to_owned(),
            file_id,
            created_at,
            hidden: None,
            kept: None,
            borrowed: borrowed.then_some(true),
            lent_elsewhere: None,
            stored_key: None,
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
            tracing::info!(file_id = %file_id, record = %record, borrowed, "file attached");
        } else if !borrowed {
            // Đã gắn từ trước, có thể chỉ là mượn: người này xem được file nên từ nay là gắn thật. Cố ý để nguyên
            // `lent_elsewhere`: ở khách mới sau lượt tách, người này xem được BẢN CHÉP của khách mình, không vì thế mà có quyền
            // trên file gốc của người tải lên ở khách cũ. Xoá dấu đó thì gộp về bản ghi giữ được file gốc: người tải lên không
            // xoá, không rút lại được, và file họ đã bỏ vào thùng rác bị khôi phục. Muốn gắn thật vào file gốc thì gắn lại sau
            // khi gộp, bởi người xem được nó ở đó.
            let mut update =
                transaction.update::<AttachmentRow>().set(AttachmentRow::BORROWED, None);
            if file.owner_id != NO_OWNER {
                // Đây là file gốc: gắn thật vào nó.
                update = update.set(AttachmentRow::LENT_ELSEWHERE, None);
            }
            update
                .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
                .filter(AttachmentRow::FILE_ID.eq(file_id))
                .filter(AttachmentRow::BORROWED.is_not_null())
                .exec()
                .await?;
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
        let outbox = Some(&self.outbox);
        let which = Which::Only(&[file_id]);
        let lost = unlink(&transaction, tenant, outbox, actor, record, which).await?;
        // Gỡ một file là sửa bản ghi: file công khai vẫn công khai — trừ khi bản ghi này đang ẩn nó (`takedown.rs`).
        let writing = Writing { transaction: &transaction, tenant, outbox, actor };
        settle(&writing, &lost, Cause::Record(record), false).await?;
        if !lost.is_empty() {
            trash_unowned(&transaction, tenant, outbox, &[file_id]).await?;
        }
        transaction.commit().await
    }

    /// Một trang file (còn sống) gắn vào `record`, theo ID file.
    pub(crate) async fn attached(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        page: &PageRequest,
    ) -> Result<Page<FileInfo>, Error> {
        let read = tenant.db().read();
        let linked = || {
            read.sub(AttachmentRow::FILE_ID)
                .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
        };
        // Cùng luật với `AttachmentRow::reads`, viết bằng SQL: file mượn chỉ hiện khi còn công khai.
        let own = linked().filter(
            Cond::any()
                .with(AttachmentRow::BORROWED.is_null())
                .with(AttachmentRow::LENT_ELSEWHERE.eq(Some(true))),
        );
        let open = Cond::all()
            .with(FileRow::PUBLISHED_AT.is_not_null())
            .with(FileRow::WITHHELD_AT.is_null());
        let readable = Cond::any().with(FileRow::ID.in_sub(own)).with(open);
        let files = read.find::<FileRow>().filter(FileRow::ID.in_sub(linked())).filter(readable);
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
        let link = read
            .find::<AttachmentRow>()
            .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
            .filter(AttachmentRow::FILE_ID.eq(file_id))
            .one()
            .await?;
        let file = read.find::<FileRow>().filter(FileRow::ID.eq(file_id)).one().await?;
        let file = file
            .filter(|file| link.is_some_and(|link| link.reads(file)))
            .ok_or_else(|| file_not_found(file_id))?;
        let whole = RangeRequest::default();
        let download = self.serve(tenant, file, None, &whole, |_| false).await?;
        let download = download.ok_or_else(|| file_not_found(file_id))?;
        let content = download.content.ok_or_else(|| file_not_found(file_id))?;
        Ok(OpenedFile::new(info(&download.file), content))
    }
}

/// Xoá liên kết của `record` tới `files` trong `transaction`, mỗi liên kết một event; trả các liên kết vừa
/// mất, đúng như lúc bị xoá.
pub(crate) async fn unlink(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    actor: Actor,
    record: &RecordKey,
    files: Which<'_>,
) -> Result<Vec<AttachmentRow>, Error> {
    let matching = || {
        transaction
            .find::<AttachmentRow>()
            .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
    };
    // Khoá dòng file TRƯỚC dòng liên kết, theo ID: cùng thứ tự với `attach_file` (khoá file rồi chèn liên kết), nên
    // gỡ và gắn lại cùng cặp (bản ghi, file) không khoá chéo nhau trên Postgres.
    let candidates: Vec<Uuid> = matching()
        .all()
        .await?
        .into_iter()
        .map(|row| row.file_id)
        .filter(|id| files.includes(*id))
        .collect();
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
    transaction
        .delete::<AttachmentRow>()
        .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
        .filter(AttachmentRow::FILE_ID.is_in(candidates))
        .exec()
        .await?;
    if let Some(outbox) = outbox {
        for row in &rows {
            let event = events::FileDetached(snapshot(&row.record, row.file_id));
            let subject = events::file_subject(row.file_id);
            outbox.record(transaction, tenant, actor, subject, &event).await?;
        }
    }
    Ok(rows)
}

/// Các file không còn chủ ([`NO_OWNER`]) trong `ids`, sau khi mất chủ hay mất vài liên kết: đưa về đúng luật
/// ([`settle_unowned`]), trong cùng `transaction` — nên không bao giờ còn lại một file không chủ, không bản ghi nào giữ (tiến
/// trình chết giữa hai bước thì cả hai không xảy ra). Khoá file theo ID tăng dần. `outbox`: ghi event; `None` khi module tắt
/// (chế độ nghỉ không ghi event).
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
    let links = links_of(transaction, ids).await?;
    let writing = Writing { transaction, tenant, outbox, actor: Actor::system() };
    for file in files {
        let links = links.get(&file.id).cloned().unwrap_or_default();
        match settle_unowned(transaction, &file, links).await? {
            Unowned::Held => {}
            Unowned::Hidden(record) => {
                let event = events::FileHidden(hidden_snapshot(file.id, &record, true));
                writing.record(file.id, &event).await?;
            }
            Unowned::Trashed => {
                let event = events::FileDeleted(Change::deleted(details(&file)));
                writing.record(file.id, &event).await?;
                tracing::info!(file_id = %file.id, "file of a deleted account no record holds moved to the trash");
            }
        }
    }
    Ok(())
}

/// Kết quả của [`settle_unowned`].
pub(crate) enum Unowned {
    /// Còn bản ghi giữ nó, không có gì phải báo.
    Held,
    /// Các bản ghi vừa được giao file đều đang ẩn (một trong số đó): file bị giữ lại.
    Hidden(String),
    /// Vào thùng rác, mọi đường công khai đã đóng.
    Trashed,
}

/// Luật của một file không còn chủ (dòng đã khoá, còn sống) mà còn các liên kết `links`:
///
/// - còn bản ghi được giao file: để nguyên;
/// - chỉ còn bản ghi mượn, file đang để công khai: chúng thành được giao (hết mượn); mọi bản ghi ấy đang ẩn thì file bị giữ
///   lại, vì trước đó nó mở chỉ do là của người khác;
/// - không còn bản ghi nào, hay chỉ còn bản ghi mượn mà file đã thôi công khai: vào thùng rác theo hạn giữ thường, thu hồi
///   link chia sẻ. Không ai còn "là chủ" để dọn nó, và liên kết mượn không cho khôi phục.
pub(crate) async fn settle_unowned(
    transaction: &TenantTx,
    file: &FileRow,
    mut links: Vec<AttachmentRow>,
) -> Result<Unowned, Error> {
    if links.iter().any(|link| !link.is_borrowed()) {
        return Ok(Unowned::Held);
    }
    if links.is_empty() || file.published_at.is_none() {
        transaction.trash::<FileRow>(None).filter(FileRow::ID.eq(file.id)).exec().await?;
        crate::share::close_public_access(transaction, file.id).await?;
        return Ok(Unowned::Trashed);
    }
    // Bản chép lúc tách: khách kia có thể còn người tải lên, gộp về thì các bản ghi này lại chỉ là mượn (`relocation.rs`).
    let lent = file.copied_from.is_some().then_some(true);
    transaction
        .update::<AttachmentRow>()
        .set(AttachmentRow::BORROWED, None)
        .set(AttachmentRow::LENT_ELSEWHERE, lent)
        .filter(AttachmentRow::FILE_ID.eq(file.id))
        .exec()
        .await?;
    links.iter_mut().for_each(|link| (link.borrowed, link.lent_elsewhere) = (None, lent));
    let Some(hidden) = after_loss(file, &links, &[]).withhold.map(|link| link.record.clone())
    else {
        return Ok(Unowned::Held);
    };
    let from = hold_from(&HashMap::from([(file.id, links)]));
    set_withheld(transaction, &[file.id], Some(from)).await?;
    Ok(Unowned::Hidden(hidden))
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

pub(crate) fn snapshot(record: &str, file_id: Uuid) -> events::AttachmentSnapshot {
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
            // Như module chủ gọi `RecordFiles::withdraw`: file không còn bản ghi nào giữ thì thôi công khai luôn. Gỡ mà
            // không đóng ở đây thì lệnh `withdraw` module chủ gọi SAU khi xoá không còn thấy file nào để đóng.
            let outbox = Some(&self.service.outbox);
            let system = Actor::system();
            crate::takedown::withdraw(&event.tenant, outbox, system, &record, Which::All).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "attachments_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "attachments_race_tests.rs"]
mod race_tests;

#[cfg(test)]
#[path = "attachments_borrowed_tests.rs"]
mod borrowed_tests;
