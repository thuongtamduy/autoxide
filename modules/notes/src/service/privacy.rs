//! Dữ liệu cá nhân của `notes`: xuất ghi chú của một người, xoá dấu vết của tài khoản đã xoá — khi module bật (service) và
//! khi module tắt (`DormantNotes`).

use autoxide_kernel::access::OrgTarget;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, deleted_user};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::access::Shares;
use autoxide_kernel::unstable::sync::SyncLog;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{NOTES_LIMIT, NOTES_SYNC, Note, NoteService, note_reference};
use crate::permissions::NOTE_SHARES;

/// Mọi ghi chú của người dùng, cho bản xuất dữ liệu cá nhân.
#[autoxide_kernel::async_trait]
impl PersonalData for NoteService {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export_notes(tenant, user_id).await
    }

    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        people(tenant, page).await
    }
}

/// Tài khoản bị xoá thì xoá mọi ghi chú của người đó.
#[autoxide_kernel::async_trait]
impl EventHandler for NoteService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let removed = forget_user(&self.sync, event).await?;
        // Trả lại hạn mức như xoá từng ghi chú (không chờ job đối soát `NoteCounter`).
        for id in removed {
            self.entitlements.release(event.tenant.id(), &NOTES_LIMIT, &note_reference(id)).await?;
        }
        Ok(())
    }
}

/// Phần dữ liệu cá nhân của module khi nó đang tắt (chế độ "nghỉ"): cùng bản xuất và cùng
/// việc xoá như khi bật, chỉ cần luồng thay đổi — không cần cả service.
pub(crate) struct DormantNotes {
    pub sync: SyncLog,
}

#[autoxide_kernel::async_trait]
impl PersonalData for DormantNotes {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export_notes(tenant, user_id).await
    }

    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        people(tenant, page).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for DormantNotes {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Module tắt: không có sổ hạn mức; job đối soát đếm lại khi bật.
        forget_user(&self.sync, event).await.map(|_| ())
    }
}

/// Mọi ghi chú của người dùng, KỂ CẢ ghi chú trong thùng rác (vẫn là dữ liệu đang lưu về họ; `deleted_at` cho biết).
async fn export_notes(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let notes = tenant
        .db()
        .read()
        .find::<Note>()
        .with_deleted()
        .filter(Note::OWNER_ID.eq(user_id))
        .order_asc(Note::ID)
        .all()
        .await?;
    let notes: Vec<Value> = notes
        .iter()
        .map(|note| {
            json!({
                "id": note.id,
                "title": note.title,
                "body": note.body,
                "created_at": note.created_at,
                "updated_at": note.updated_at,
                "deleted_at": note.deleted_at,
            })
        })
        .collect();
    Ok(Value::Array(notes))
}

/// Một trang ID những người [`forget_user`] còn thứ để xoá: chủ ghi chú, và người đưa ghi chú vào thùng rác. Ghi chú còn sống và trong thùng
/// rác hỏi riêng: mỗi bên một index từng phần.
async fn people(tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
    let read = tenant.db().read_latest();
    let trash = || read.find::<Note>().only_deleted();
    Ok(page.merge([
        page.read(read.find::<Note>(), Note::OWNER_ID).await?,
        page.read(trash(), Note::OWNER_ID).await?,
        page.read(trash(), Note::DELETED_BY).await?,
    ]))
}

/// Xoá vĩnh viễn mọi ghi chú của người bị xoá tài khoản, kể cả ghi chú trong thùng rác, và bỏ ID của họ ở ghi chú người
/// khác — trong khách của event (cùng
/// người ở khách khác là tài khoản khác). Nhận lại event cũng không sao: lần sau không còn gì để xoá. Trả ID các ghi
/// chú đã xoá (để trả hạn mức: ghi chú trong thùng rác cũng đang được tính).
async fn forget_user(sync: &SyncLog, event: &Delivered) -> Result<Vec<Uuid>, Error> {
    let Some(user_id) = deleted_user(event) else {
        return Ok(Vec::new());
    };
    let tenant = &event.tenant;
    let transaction = tenant.db().begin_write().await?;
    let notes =
        transaction.find::<Note>().with_deleted().filter(Note::OWNER_ID.eq(user_id)).all().await?;
    // `delete` xoá mọi dòng khớp, cả dòng trong thùng rác.
    let deleted = transaction.delete::<Note>().filter(Note::OWNER_ID.eq(user_id)).exec().await?;
    // Ghi chú của người khác mà người này đã đưa vào thùng rác: giữ ghi chú, bỏ ID người xoá. Module có cột khác giữ ID
    // người dùng (người duyệt, người sửa cuối) cũng bỏ ở đây.
    transaction
        .update::<Note>()
        .only_deleted()
        .set(Note::DELETED_BY, None::<Uuid>)
        .filter(Note::DELETED_BY.eq(Some(user_id)))
        .exec()
        .await?;
    for note in &notes {
        // App ngoại tuyến của người khác (vd quản lý thấy ghi chú cả nút) nhận dấu xoá; ghi chú trong thùng rác đã
        // có dấu xoá lúc vào thùng rác. Dấu xoá ghi theo nút, không mang id người đã xoá.
        if note.deleted_at.is_none() {
            let at = OrgTarget::unowned(OrgId::from_uuid(note.org_id));
            sync.deleted(&transaction, tenant, &NOTES_SYNC, note.id, at).await?;
        }
    }
    // Chia sẻ của các ghi chú đi cùng ghi chú, như xoá vĩnh viễn: một lần cho mọi ghi chú.
    let ids: Vec<Uuid> = notes.iter().map(|note| note.id).collect();
    Shares::forget_objects(&transaction, tenant, &NOTE_SHARES, &ids).await?;
    // Dòng thay đổi cũ của ghi chú họ (và dòng của ghi chú họ từng sở hữu) không giữ id người đã xoá.
    sync.forget_owner(&transaction, tenant, user_id).await?;
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, notes = deleted, "notes of a deleted user removed");
    Ok(notes.into_iter().map(|note| note.id).collect())
}
