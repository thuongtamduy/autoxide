//! Service của file: xem, tải xuống, xoá (tải lên ở `uploads.rs`). Handler REST và tool MCP chỉ gọi vào đây.
//!
//! Nội dung nằm ở nơi lưu (`Storage`), thông tin nằm trong bảng `files_file`. Thứ tự
//! ghi để không bao giờ có dòng trỏ tới nội dung không tồn tại:
//!
//! - tải lên (hoàn tất một lượt): chép nội dung đã kiểm vào chỗ cuối trước, rồi dòng (kèm event) trong một
//!   transaction; ghi dòng hỏng thì xoá nội dung vừa chép;
//! - xoá: đưa dòng vào thùng rác (kèm event), nội dung giữ nguyên — khôi phục được;
//! - xoá vĩnh viễn (từ thùng rác, hay job dọn sau hạn giữ): xoá dòng (kèm event) trước, rồi nội dung; xoá nội dung
//!   hỏng thì chỉ còn một file mồ côi ở nơi lưu (ghi log, job dọn mồ côi xoá sau), người dùng không thấy gì sai.
//!
//! Hạn mức dung lượng tính CẢ file trong thùng rác: nội dung của nó vẫn chiếm nơi lưu tới khi xoá vĩnh viễn; xoá
//! vĩnh viễn mới trả hạn mức.
//!
//! Theo khách: mọi hàm nhận `&TenantContext`; dòng ở database của khách, lọc `.scoped`;
//! nội dung ở nơi lưu của khách (`TenantStorage`: khoá có tiền tố khách).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::trash::{Purge, Trash};
use autoxide_kernel::db::{Queries as _, sum};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::search::word_key;
use autoxide_kernel::unstable::storage::{Storage, TenantStorage};
use serde_json::json;
use uuid::Uuid;

use crate::config::{Limits, normalize_type};
use crate::entity::{AttachmentRow, FileRow, NO_OWNER};
use crate::events;
use crate::filter::{FileFilter, NAME_SEARCH};
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};

/// Độ dài tối đa của tên file, theo ký tự.
const NAME_MAX_LENGTH: usize = 255;

/// Thông tin của một file.
pub(crate) type FileRecord = FileRow;

// Service không giữ database: database và nơi lưu là của khách, đi theo `TenantContext`.
pub(crate) struct FileService {
    storage: Arc<dyn Storage>,
    pub(crate) outbox: Outbox,
    limits: Limits,
    /// Hạn mức dung lượng theo gói.
    pub(crate) entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    /// Lượt tải lên (`uploads.rs`): cỡ phần, hạn.
    pub(crate) uploads: crate::config::Uploads,
    /// Ký và kiểm link tải về máy chủ (nơi lưu là ổ đĩa).
    pub(crate) links: crate::uploads::Links,
    /// Hàng đợi job của module (hoàn tất lượt tải lên, xoá nội dung tạm, quét virus).
    pub(crate) jobs: autoxide_kernel::job::JobQueue,
    /// Thùng rác của kernel: hạn giữ và job dọn.
    pub(crate) trash: Trash,
    /// Máy quét virus; `None`: không quét (file mới mang `unscanned`).
    pub(crate) scanning: Option<crate::scan::Scanning>,
    /// Hạn link tải xuống ký sẵn, trần hạn link chia sẻ.
    pub(crate) link_limits: crate::config::LinkLimits,
    /// Ảnh thu nhỏ (cỡ rỗng: tắt).
    pub(crate) thumbnails: crate::config::Thumbnails,
}

/// Hạn mức dung lượng lưu file của một khách, theo byte.
pub(crate) const STORAGE_LIMIT: autoxide_kernel::unstable::entitlement::Limit =
    autoxide_kernel::unstable::entitlement::Limit::amount(
        "files.storage_bytes",
        "Bytes of uploaded files a tenant can keep.",
        "bytes",
    );

/// Mã giữ chỗ hạn mức của file `id`.
pub(crate) fn storage_reference(id: Uuid) -> String {
    format!("files.file:{id}")
}

impl FileService {
    pub(crate) fn new(storage: Arc<dyn Storage>, outbox: Outbox, limits: Limits) -> Self {
        FileService {
            storage,
            outbox,
            limits,
            entitlements: Default::default(),
            uploads: crate::config::Uploads::default(),
            links: crate::uploads::Links::default(),
            jobs: autoxide_kernel::job::JobQueue::new("files"),
            trash: Trash::standalone(),
            scanning: None,
            link_limits: crate::config::LinkLimits::default(),
            thumbnails: crate::config::Thumbnails::default(),
        }
    }

    pub(crate) fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Nơi lưu chung (mọi khách); chỉ job dọn mồ côi dùng trực tiếp.
    pub(crate) fn storage(&self) -> &Arc<dyn Storage> {
        &self.storage
    }

    /// Nơi lưu của khách `tenant`.
    pub(crate) fn store(&self, tenant: &TenantContext) -> TenantStorage {
        TenantStorage::new(self.storage.clone(), tenant)
    }

    /// Thông tin file `id`, nếu người gọi được xem.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FileRecord, Error> {
        let file = tenant.db().read().find::<FileRow>().filter(FileRow::ID.eq(id)).one().await?;
        visible(principal, file, id)
    }

    /// Một trang file, mới tải trước (mặc định): của người gọi; với `files.manage`: của mọi người trong khách, thu
    /// hẹp được về một người bằng `filter.owner_id`, và theo tên, loại, ngày tạo, trạng thái quét (`filter.rs`).
    /// Không có `files.manage` mà đòi `owner_id` của người khác thì 403. Có `q` thì tầng khớp tên tốt nhất trước.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &FileFilter,
        page: &PageRequest,
    ) -> Result<Page<FileRecord>, Error> {
        let manager = principal.has(&FILES_MANAGE);
        if !manager {
            principal.require(&FILES_UPLOAD)?;
        }
        // `None` = mọi người trong khách (chỉ người quản lý); còn lại lọc theo một chủ. Xem rộng hơn file của mình thì
        // `require` (không phải `has`): khách đánh dấu `files.manage` là nhạy cảm thì phiên cũ bị hỏi xác nhận lại, kể cả
        // khi người gọi qua cổng REST nhờ `files.upload`.
        let owner = match filter.owner_id {
            Some(owner) if owner != principal.user_id() => {
                principal.require(&FILES_MANAGE)?;
                Some(owner)
            }
            Some(owner) => Some(owner),
            None if manager => {
                principal.require(&FILES_MANAGE)?;
                None
            }
            None => Some(principal.user_id()),
        };
        // `NO_OWNER` không phải người dùng: chỉ người quản lý xem các file đó (lọc `owner_id` = 0 cần `files.manage`).
        if owner == Some(NO_OWNER) {
            principal.require(&FILES_MANAGE)?;
        }
        let checked = filter.check()?;
        let read = tenant.db().read();
        let mut find = read.find::<FileRow>();
        if let Some(owner) = owner {
            find = find.filter(FileRow::OWNER_ID.eq(owner));
        }
        if let Some(record) = checked.attached_to() {
            let linked = read
                .sub(AttachmentRow::FILE_ID)
                .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()));
            find = find.filter(FileRow::ID.in_sub(linked));
        }
        NAME_SEARCH.page(checked.apply(find), checked.q(), page).await
    }

    /// Đổi tên file `id` (làm sạch như lúc tải lên). `expected`: `updated_at` người gọi đã đọc (`If-Match`); lệch thì
    /// 412. Cùng tên thì không đổi gì (không event). Ai xem được file (`visible`) thì đổi tên được.
    pub(crate) async fn rename(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        name: &str,
        expected: Option<Timestamp>,
    ) -> Result<FileRecord, Error> {
        let name = check_name(name)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng: hai lần đổi tên không `If-Match` chạy đồng thời xếp hàng, nên `before` của event luôn là tên thật
        // trước lần đổi đó (Postgres read committed không tự bảo đảm).
        let before =
            transaction.find::<FileRow>().filter(FileRow::ID.eq(id)).for_update().one().await?;
        let before = visible(principal, before, id)?;
        // 412 kèm bản hiện tại (đã khoá, nên đúng là bản vừa đọc) để client tự gộp.
        let stale = |current: &FileRecord| {
            autoxide_kernel::version::changed_with(
                &crate::http::FileResponse::from(current.clone()),
                current.updated_at,
            )
        };
        if expected.is_some_and(|version| version != before.updated_at) {
            return Err(stale(&before));
        }
        if before.name == name {
            return Ok(before);
        }
        let update = transaction
            .update::<FileRow>()
            .set(FileRow::NAME, name.clone())
            .set(FileRow::SEARCH_TEXT, word_key(&name))
            .set(FileRow::UPDATED_AT, now())
            .filter(FileRow::ID.eq(id))
            .filter(FileRow::UPDATED_AT.eq(before.updated_at));
        let after = update.returning().await?.into_iter().next();
        let after = after.ok_or_else(|| stale(&before))?;
        let event = events::FileUpdated(Change::updated(details(&before), details(&after)));
        self.outbox.record(&transaction, tenant, actor, events::file_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(file_id = %id, "file renamed");
        Ok(after)
    }

    /// Đưa file `id` vào thùng rác: không còn tải xuống hay liệt kê được, khôi phục được tới khi xoá vĩnh viễn.
    /// Nội dung và hạn mức giữ nguyên.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let file = self.get(tenant, principal, id).await?;
        crate::scan::ensure_removable(principal, &file)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let trashed =
            transaction.trash::<FileRow>(actor.user_id).filter(FileRow::ID.eq(id)).exec().await?;
        if trashed == 0 {
            // Một request khác vừa xoá trước.
            transaction.rollback().await?;
            return Err(file_not_found(id));
        }
        // Link chia sẻ chết cùng lúc file vào thùng rác (khôi phục file không làm link sống lại).
        self.revoke_links_of(&transaction, id).await?;
        let event = events::FileDeleted(Change::deleted(details(&file)));
        self.outbox.record(&transaction, tenant, actor, events::file_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(file_id = %id, "file moved to the trash");
        Ok(())
    }

    /// Một trang thùng rác: file của người gọi (`files.manage`: của mọi người), mới tải trước (mặc định).
    pub(crate) async fn list_trash(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<FileRecord>, Error> {
        let read = tenant.db().read();
        let find = read.find::<FileRow>().only_deleted();
        if principal.has(&FILES_MANAGE) {
            return find.page(FileRow::ID, page).await;
        }
        principal.require(&FILES_UPLOAD)?;
        if principal.user_id() == NO_OWNER {
            principal.require(&FILES_MANAGE)?;
        }
        find.filter(FileRow::OWNER_ID.eq(principal.user_id())).page(FileRow::ID, page).await
    }

    /// File `id` trong thùng rác, nếu người gọi được xem (như [`get`](Self::get)); đọc trong `transaction`.
    async fn trashed(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FileRecord, Error> {
        let file =
            transaction.find::<FileRow>().only_deleted().filter(FileRow::ID.eq(id)).one().await?;
        visible(principal, file, id)
    }

    /// Khôi phục file `id` từ thùng rác (nội dung chưa từng bị xoá; hạn mức vẫn đang tính).
    pub(crate) async fn restore(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<FileRecord, Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng (cùng thứ tự với gắn / gỡ: file trước liên kết) rồi mới hỏi liên kết.
        let locked = transaction
            .find::<FileRow>()
            .only_deleted()
            .filter(FileRow::ID.eq(id))
            .for_update()
            .one()
            .await?;
        let file = match visible(principal, locked, id) {
            Ok(file) => file,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        // File không còn chủ (tài khoản người tải đã xoá) chỉ sống khi một bản ghi giữ nó: khôi phục khi không bản ghi
        // nào giữ sẽ để lại file sống không ai dọn.
        if file.owner_id == NO_OWNER {
            let held = transaction
                .find::<AttachmentRow>()
                .filter(AttachmentRow::FILE_ID.eq(id))
                .exists()
                .await?;
            if !held {
                transaction.rollback().await?;
                return Err(file_unowned(id));
            }
        }
        let restored = transaction.restore::<FileRow>().filter(FileRow::ID.eq(id)).returning();
        let Some(file) = restored.await?.into_iter().next() else {
            transaction.rollback().await?;
            return Err(file_not_found(id));
        };
        let event = events::FileRestored(Change::created(details(&file)));
        self.outbox.record(&transaction, tenant, actor, events::file_subject(id), &event).await?;
        transaction.commit().await?;
        Ok(file)
    }

    /// Xoá vĩnh viễn file `id` đang ở thùng rác: dòng (kèm event) trước, nội dung sau, rồi trả hạn mức. File còn
    /// sống thì `files.file_not_found` (đưa vào thùng rác trước).
    pub(crate) async fn purge(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let file = self.trashed(&transaction, principal, id).await?;
        if let Err(error) = crate::scan::ensure_removable(principal, &file) {
            transaction.rollback().await?;
            return Err(error);
        }
        if transaction.purge::<FileRow>().filter(FileRow::ID.eq(id)).exec().await? == 0 {
            transaction.rollback().await?;
            return Err(file_not_found(id));
        }
        let variants = crate::variants::drop_dependents(&transaction, &[id]).await?;
        crate::attachments::drop_links(&transaction, &[id]).await?;
        let event = events::FilePurged(Change::deleted(details(&file)));
        self.outbox.record(&transaction, tenant, actor, events::file_subject(id), &event).await?;
        transaction.commit().await?;
        self.forget_variants(tenant, &variants).await;
        self.forget_content(tenant, &file).await
    }

    // Sau khi dòng của file đã xoá vĩnh viễn (đã commit): trả hạn mức, xoá nội dung. Xoá nội dung hỏng chỉ để lại
    // một file mồ côi (job dọn mồ côi xoá sau).
    async fn forget_content(&self, tenant: &TenantContext, file: &FileRecord) -> Result<(), Error> {
        self.entitlements.release(tenant.id(), &STORAGE_LIMIT, &storage_reference(file.id)).await?;
        if let Err(error) = self.store(tenant).delete(&file.storage_key()).await {
            tracing::warn!(file_id = %file.id, error = %error, "file deleted but its content remains");
        }
        tracing::info!(file_id = %file.id, "file deleted for good");
        Ok(())
    }

    /// Loại nội dung khai khi bắt đầu một lượt tải lên: chuẩn hoá và kiểm có được nhận không; sai
    /// thì thêm lỗi của trường `content_type` vào `problems` (gom mọi lỗi báo một lần).
    pub(crate) fn declared_type(
        &self,
        raw: &str,
        problems: &mut Vec<FieldError>,
    ) -> Option<String> {
        match normalize_type(raw) {
            None => {
                problems.push(FieldError::new(
                    "content_type",
                    "invalid",
                    "must be a media type like `application/pdf`",
                ));
                None
            }
            Some(kind) if !self.limits.allows(&kind) => {
                let allowed = self.limits.allowed_types.clone().unwrap_or_default().join(", ");
                problems.push(
                    FieldError::new(
                        "content_type",
                        "not_allowed",
                        "files of this type cannot be uploaded here; allowed types: {allowed}",
                    )
                    .with_param("allowed", allowed),
                );
                None
            }
            Some(kind) => Some(kind),
        }
    }
}

pub(crate) fn info(file: &FileRecord) -> crate::api::FileInfo {
    crate::api::FileInfo::new(
        file.id,
        file.name.clone(),
        file.content_type.clone(),
        u64::try_from(file.size).unwrap_or_default(),
        file.sha256.clone(),
        file.created_at,
    )
}

#[autoxide_kernel::async_trait]
impl crate::api::Files for FileService {
    async fn find(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<crate::api::FileInfo, Error> {
        Ok(info(&self.get(tenant, principal, id).await?))
    }

    async fn open(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<crate::api::OpenedFile, Error> {
        let whole = crate::range::RangeRequest::default();
        let download = self.download(tenant, principal, id, None, &whole, |_| false).await?;
        let download = download.ok_or_else(|| file_not_found(id))?;
        let content = download.content.ok_or_else(|| file_not_found(id))?;
        Ok(crate::api::OpenedFile::new(info(&download.file), content))
    }
}

/// Người gọi xem được file nếu là chủ (và còn `files.upload`) hoặc có `files.manage`. File gắn vào bản ghi của module
/// khác không đổi luật này (module chủ bản ghi cho xem qua `api::Attachments`).
/// Không được xem thì báo "không có" — không để lộ file của người khác có tồn tại.
pub(crate) fn visible(
    principal: &Principal,
    file: Option<FileRecord>,
    id: Uuid,
) -> Result<FileRecord, Error> {
    if !principal.has(&FILES_UPLOAD) && !principal.has(&FILES_MANAGE) {
        principal.require(&FILES_UPLOAD)?;
    }
    let file = file.ok_or_else(|| file_not_found(id))?;
    // File không còn chủ (`NO_OWNER`, tài khoản người tải lên đã xoá) không bao giờ khớp người gọi nào.
    if file.owner_id != NO_OWNER
        && file.owner_id == principal.user_id()
        && principal.has(&FILES_UPLOAD)
    {
        return Ok(file);
    }
    if principal.has(&FILES_MANAGE) {
        // File của người khác: `require` (không phải `has`) — khách đánh dấu `files.manage` là nhạy cảm thì phiên cũ bị
        // hỏi xác nhận lại, kể cả khi người gọi qua cổng nhờ `files.upload`.
        principal.require(&FILES_MANAGE)?;
        return Ok(file);
    }
    Err(file_not_found(id))
}

/// Tên file: bỏ khoảng trắng hai đầu; 1 tới 255 ký tự; không có `/`, `\`, ký tự điều khiển
/// hay ký tự định dạng vô hình (tên chỉ để hiển thị và đặt khi tải về, không bao giờ thành
/// đường dẫn).
pub(crate) fn check_name(name: &str) -> Result<String, Error> {
    let name = name.trim();
    let length = name.chars().count();
    let valid = (1..=NAME_MAX_LENGTH).contains(&length)
        && !name.chars().any(|c| c == '/' || c == '\\' || c.is_control() || is_invisible(c));
    if valid {
        return Ok(name.to_owned());
    }
    Err(Error::validation(vec![
        FieldError::new(
            "name",
            "invalid",
            "must be 1 to {name_max_length} characters, without `/`, `\\`, control or invisible \
             formatting characters",
        )
        .with_param("name_max_length", NAME_MAX_LENGTH),
    ]))
}

/// Ký tự định dạng vô hình đổi cách tên hiện ra: đảo chiều chữ (`invoice\u{202E}fdp.exe` hiện
/// thành `invoiceexe.pdf`), chữ rộng 0, gạch nối mềm.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// Số file xoá mỗi lượt khi dọn file của một tài khoản đã xoá.
const ERASE_BATCH: u64 = 100;

#[autoxide_kernel::async_trait]
impl PersonalData for FileService {
    async fn export(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<serde_json::Value, Error> {
        export_of_user(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for FileService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        erase_deleted_user(event, Some(&self.outbox), Some(&self.storage), Some(&self.entitlements))
            .await
    }
}

/// Phần dữ liệu cá nhân của `files` khi module đang tắt (chế độ nghỉ): cùng hàm với
/// lúc bật, không cần service. Kho mở từ cấu hình của chính module (`Module::dormant`); không có kho thì bên
/// nghe trả lỗi và event xoá tài khoản được thử lại — không xoá dòng khi nội dung còn nằm lại.
pub(crate) struct DormantPrivacy {
    pub(crate) storage: Option<Arc<dyn Storage>>,
}

#[autoxide_kernel::async_trait]
impl PersonalData for DormantPrivacy {
    async fn export(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<serde_json::Value, Error> {
        export_of_user(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for DormantPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        erase_deleted_user(event, None, self.storage.as_ref(), None).await
    }
}

/// Thông tin mọi file của người dùng (không kèm nội dung) và các lượt tải lên của họ, cho bản xuất dữ liệu cá
/// nhân. Nội dung tải từng file bằng `GET /api/v1/files/{id}/content`.
async fn export_of_user(tenant: &TenantContext, user_id: Uuid) -> Result<serde_json::Value, Error> {
    // Kể cả file trong thùng rác: vẫn là dữ liệu đang lưu về người dùng (`deleted_at` cho biết).
    let files = tenant
        .db()
        .read()
        .find::<FileRow>()
        .with_deleted()
        .filter(FileRow::OWNER_ID.eq(user_id))
        .order_asc(FileRow::ID)
        .all()
        .await?;
    let files: Vec<serde_json::Value> = files
        .iter()
        .map(|file| {
            json!({
                "id": file.id,
                "name": file.name,
                "content_type": file.content_type,
                "size": file.size,
                "sha256": file.sha256,
                "created_at": file.created_at,
                "deleted_at": file.deleted_at,
            })
        })
        .collect();
    let uploads = crate::uploads::export_uploads(tenant, user_id).await?;
    let links = tenant
        .db()
        .read()
        .find::<crate::entity::ShareLinkRow>()
        .filter(crate::entity::ShareLinkRow::CREATED_BY.eq(user_id))
        .order_asc(crate::entity::ShareLinkRow::ID)
        .all()
        .await?;
    let links: Vec<serde_json::Value> = links
        .iter()
        .map(|link| {
            json!({
                "id": link.id,
                "file_id": link.file_id,
                "created_at": link.created_at,
                "expires_at": (!crate::share::is_permanent(link)).then_some(link.expires_at),
                "max_downloads": link.max_downloads,
                "downloads": link.downloads,
                "revoked_at": link.revoked_at,
            })
        })
        .collect();
    Ok(json!({"files": files, "uploads": uploads, "share_links": links}))
}

/// Tài khoản bị xoá thì giữ file gắn vào bản ghi của module khác (bỏ dấu người tải, `claim_erasable`) và xoá
/// mọi file còn lại của người đó, từng lượt: nội dung trước, dòng sau; xoá nội dung lỗi thì
/// trả lỗi khi dòng còn nguyên. Nhận lại event thì làm tiếp phần còn lại. Không có kho (`storage` là `None`,
/// module tắt không mở được kho): trả lỗi, không xoá gì — event được thử lại.
async fn erase_deleted_user(
    event: &Delivered,
    outbox: Option<&Outbox>,
    storage: Option<&Arc<dyn Storage>>,
    entitlements: Option<&autoxide_kernel::unstable::entitlement::EntitlementsHandle>,
) -> Result<(), Error> {
    let Some(user_id) = deleted_user(event) else {
        return Ok(());
    };
    let tenant = &event.tenant;
    // Không có kho (module tắt mà không mở được kho từ cấu hình): không xoá dở — báo lỗi để event được thử
    // lại khi kho dùng được; dòng file còn nguyên nên lần sau xoá được cả nội dung.
    let Some(storage) = storage else {
        return Err(Error::internal(
            "module `files` is turned off and cannot open its storage (check AUTOXIDE_FILES_*): the files \
             of a deleted account are kept until it can delete their content too",
        ));
    };
    let store = TenantStorage::new(storage.clone(), tenant);
    forget_user_marks(tenant, outbox, user_id).await?;
    let mut kept: u64 = 0;
    // Lượt tải lên TRƯỚC file: một lệnh hoàn tất chạy song song thì hoặc thấy lượt đã mất (bỏ file chép dở), hoặc đã
    // tạo file trước đó — file ấy bị xoá ở vòng dưới.
    let uploads = crate::uploads::erase_user_uploads(tenant, &store, entitlements, user_id).await?;
    let mut removed: u64 = 0;
    loop {
        // `read_latest()`: thấy ngay lượt xoá trước (không qua bản sao đọc) mà không chiếm khoá ghi. Kể cả file
        // trong thùng rác: nội dung của nó còn ở nơi lưu.
        let files = tenant
            .db()
            .read_latest()
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::OWNER_ID.eq(user_id))
            .order_asc(FileRow::ID)
            .limit(ERASE_BATCH)
            .all()
            .await?;
        if files.is_empty() {
            break;
        }
        // Giữ chỗ lô này trong một transaction có khoá: file vừa được gắn vào bản ghi (lệnh gắn chạy song song, đã
        // commit trước khi ta khoá) thì giữ lại và bỏ dấu người tải (`owner_id` = `NO_OWNER`); file còn lại đưa vào
        // thùng rác (nếu chưa), nên từ đây không lệnh gắn nào nhận nó nữa (gắn chỉ nhận file còn sống). Lệnh gắn tới
        // sau chờ khoá rồi thấy file đã vào thùng rác.
        let (ids, held) = claim_erasable(tenant, &files).await?;
        kept += held;
        if ids.is_empty() {
            continue;
        }
        let files: Vec<FileRecord> =
            files.into_iter().filter(|file| ids.contains(&file.id)).collect();
        // Xoá nội dung TRƯỚC, dòng sau: xoá nội dung lỗi thì trả lỗi khi dòng còn nguyên, event được thử lại và
        // lần sau xoá trọn (nội dung đã mất thì `delete` coi là xong). Xoá dòng trước thì lỗi giữa chừng để lại
        // nội dung không còn ai trỏ tới — khi module tắt không có job dọn file mồ côi.
        let variants = tenant
            .db()
            .read_latest()
            .find::<crate::entity::VariantRow>()
            .filter(crate::entity::VariantRow::FILE_ID.is_in(ids.clone()))
            .all()
            .await?;
        for key in variants.iter().map(crate::entity::VariantRow::storage_key) {
            store.delete(&key).await?;
        }
        for file in &files {
            store.delete(&file.storage_key()).await?;
        }
        let transaction = tenant.db().begin_write().await?;
        // Mọi dòng của lô còn mang người đó làm chủ, trong hay ngoài thùng rác: nội dung đã xoá ở trên, nên một file
        // người quản lý vừa khôi phục (và có thể vừa gắn vào bản ghi) cũng xoá dòng — không để lại dòng không nội dung,
        // không giữ dữ liệu của người đã xoá. Khoá theo ID tăng dần như mọi đường khác.
        let still = transaction
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::ID.is_in(ids.clone()))
            .filter(FileRow::OWNER_ID.eq(user_id))
            .order_asc(FileRow::ID)
            .for_update()
            .all()
            .await?;
        let ids: Vec<Uuid> = still.iter().map(|file| file.id).collect();
        let dropped = crate::variants::drop_dependents(&transaction, &ids).await?;
        // `delete` xoá cả dòng trong thùng rác (khác `update` / `find`).
        transaction.delete::<FileRow>().filter(FileRow::ID.is_in(ids.clone())).exec().await?;
        // Sau dòng file (như `purge`): liên kết không bao giờ trỏ tới file đã mất.
        crate::attachments::drop_links(&transaction, &ids).await?;
        transaction.commit().await?;
        // Ảnh thu nhỏ một job vừa lưu giữa lần đọc trên và transaction này: xoá nội dung sau commit (lỗi chỉ ghi log —
        // dòng đã mất, job dọn mồ côi xoá sau). Trả hạn mức của mọi ảnh đã xoá; lỗi chỉ ghi log (bộ đếm đối soát sửa).
        for variant in dropped.iter().filter(|row| !variants.iter().any(|seen| seen.id == row.id)) {
            if let Err(error) = store.delete(&variant.storage_key()).await {
                tracing::warn!(file_id = %variant.file_id, error = %error, "thumbnail deleted but its content remains");
            }
        }
        if let Some(entitlements) = entitlements {
            for variant in &dropped {
                let reference = crate::variants::variant_reference(variant);
                if let Err(error) =
                    entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await
                {
                    tracing::warn!(file_id = %variant.file_id, error = %error, "cannot release a thumbnail's quota");
                }
            }
        }
        removed += ids.len() as u64;
    }
    // Link chia sẻ người đó tạo cho file của người khác: cũng là dữ liệu về họ. Khoá file của các link đó theo ID
    // trước (như mọi đường chạm file rồi link), rồi mới xoá link.
    let transaction = tenant.db().begin_write().await?;
    let mut shared: Vec<Uuid> = transaction
        .find::<crate::entity::ShareLinkRow>()
        .filter(crate::entity::ShareLinkRow::CREATED_BY.eq(user_id))
        .all()
        .await?
        .into_iter()
        .map(|link| link.file_id)
        .collect();
    shared.sort_unstable();
    shared.dedup();
    if !shared.is_empty() {
        transaction
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::ID.is_in(shared.clone()))
            .order_asc(FileRow::ID)
            .for_update()
            .all()
            .await?;
        transaction
            .delete::<crate::entity::ShareLinkRow>()
            .filter(crate::entity::ShareLinkRow::CREATED_BY.eq(user_id))
            .filter(crate::entity::ShareLinkRow::FILE_ID.is_in(shared))
            .exec()
            .await?;
    }
    transaction.commit().await?;
    // Lần cuối: liên kết tới bản ghi mang ID người đó mà một lệnh gắn thêm trong lúc xoá (sau lần đầu) — gỡ, và đưa file
    // không còn ai giữ vào thùng rác. Lệnh gắn tới SAU khi xoá xong thì `files` không chặn được: module chủ không gắn
    // vào bản ghi của người đã xoá (xem `api::Attachments`).
    forget_user_marks(tenant, outbox, user_id).await?;
    tracing::info!(user_id = %user_id, files = removed, kept, uploads, "files of a deleted user removed");
    Ok(())
}

/// Bước đầu khi xoá tài khoản `user_id`: gỡ liên kết tới mọi bản ghi mang chính ID người đó (bất kể loại:
/// `auth.user:<id>`, `hr.employee:<id>`… — bản ghi định danh bằng người đó là dữ liệu về họ; không event: payload sẽ
/// mang lại ID); file không còn chủ mà không còn bản ghi nào giữ sau đó thì vào thùng rác (`trash_unowned`). Cùng lúc
/// xoá dấu người đó ở chỗ khác của module: người đưa file vào thùng rác (`deleted_by`), người thu hồi link
/// (`revoked_by`). Khoá các file chạm tới theo ID tăng dần TRƯỚC khi chạm liên kết, cùng thứ tự với gắn / gỡ. Giữ /
/// xoá file của chính người đó làm từng lô sau (`claim_erasable`). Gọi lại: không còn gì khớp.
async fn forget_user_marks(
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    user_id: Uuid,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    let mut linked: Vec<Uuid> = transaction
        .find::<AttachmentRow>()
        .filter(crate::attachments::own_record(user_id))
        .all()
        .await?
        .into_iter()
        .map(|row| row.file_id)
        .collect();
    linked.sort_unstable();
    linked.dedup();
    let marked: Vec<Uuid> = transaction
        .find::<FileRow>()
        .with_deleted()
        .filter(FileRow::DELETED_BY.eq(Some(user_id)))
        .all()
        .await?
        .into_iter()
        .map(|file| file.id)
        .collect();
    // File của các link người đó đã thu hồi: khoá cùng lượt (theo ID) trước khi đổi `revoked_by` của link.
    let revoked: Vec<Uuid> = transaction
        .find::<crate::entity::ShareLinkRow>()
        .filter(crate::entity::ShareLinkRow::REVOKED_BY.eq(Some(user_id)))
        .all()
        .await?
        .into_iter()
        .map(|link| link.file_id)
        .collect();
    let mut touched: Vec<Uuid> =
        linked.iter().chain(marked.iter()).chain(revoked.iter()).copied().collect();
    touched.sort_unstable();
    touched.dedup();
    if !touched.is_empty() {
        transaction
            .find::<FileRow>()
            .with_deleted()
            .filter(FileRow::ID.is_in(touched))
            .order_asc(FileRow::ID)
            .for_update()
            .all()
            .await?;
    }
    if !linked.is_empty() {
        transaction
            .delete::<AttachmentRow>()
            .filter(crate::attachments::own_record(user_id))
            .filter(AttachmentRow::FILE_ID.is_in(linked.clone()))
            .exec()
            .await?;
    }
    if !marked.is_empty() {
        transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::DELETED_BY, None)
            .filter(FileRow::ID.is_in(marked))
            .filter(FileRow::DELETED_BY.eq(Some(user_id)))
            .exec()
            .await?;
    }
    if !revoked.is_empty() {
        transaction
            .update::<crate::entity::ShareLinkRow>()
            .set(crate::entity::ShareLinkRow::REVOKED_BY, None)
            .filter(crate::entity::ShareLinkRow::REVOKED_BY.eq(Some(user_id)))
            .filter(crate::entity::ShareLinkRow::FILE_ID.is_in(revoked))
            .exec()
            .await?;
    }
    // File (của người khác, đã bỏ dấu chủ) chỉ còn gắn vào bản ghi của người này: không ai giữ nữa — vào thùng rác.
    crate::attachments::trash_unowned(&transaction, tenant, outbox, &linked).await?;
    transaction.commit().await
}

/// Giữ chỗ lô `files` của người vừa xoá tài khoản (xem vòng trong `erase_deleted_user`): khoá các dòng theo ID, đọc
/// lại liên kết bằng câu mới; file đang gắn bản ghi của module khác thì giữ (thuộc chủ bản ghi; kể cả trong thùng
/// rác) và bỏ dấu người tải (`owner_id` = [`NO_OWNER`]); file còn lại vào thùng rác nếu chưa. Trả ID các file sẽ xoá
/// và số file được giữ.
async fn claim_erasable(
    tenant: &TenantContext,
    files: &[FileRecord],
) -> Result<(Vec<Uuid>, u64), Error> {
    let ids: Vec<Uuid> = files.iter().map(|file| file.id).collect();
    let owner = files.first().map(|file| file.owner_id).unwrap_or(NO_OWNER);
    let transaction = tenant.db().begin_write().await?;
    let locked = transaction
        .find::<FileRow>()
        .with_deleted()
        .filter(FileRow::ID.is_in(ids.clone()))
        .filter(FileRow::OWNER_ID.eq(owner))
        .order_asc(FileRow::ID)
        .for_update()
        .all()
        .await?;
    // Liên kết tới bản ghi mang chính ID người đó mà một lệnh gắn vừa thêm sau `forget_user_marks`: cũng là dữ liệu
    // về người đó — gỡ, không coi là bản ghi giữ file.
    let locked_ids: Vec<Uuid> = locked.iter().map(|file| file.id).collect();
    if !locked_ids.is_empty() {
        transaction
            .delete::<AttachmentRow>()
            .filter(crate::attachments::own_record(owner))
            .filter(AttachmentRow::FILE_ID.is_in(locked_ids))
            .exec()
            .await?;
    }
    // Câu đọc mới sau khi khoá: thấy cả liên kết một lệnh gắn vừa commit trong lúc ta chờ khoá.
    let attached: Vec<Uuid> = transaction
        .find::<AttachmentRow>()
        .filter(AttachmentRow::FILE_ID.is_in(ids.clone()))
        .all()
        .await?
        .into_iter()
        .map(|row| row.file_id)
        .collect();
    let (kept, erasable): (Vec<Uuid>, Vec<Uuid>) =
        locked.iter().map(|file| file.id).partition(|id| attached.contains(id));
    let held = kept.len() as u64;
    if !kept.is_empty() {
        transaction
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::OWNER_ID, NO_OWNER)
            .set(FileRow::UPDATED_AT, now())
            .filter(FileRow::ID.is_in(kept))
            .exec()
            .await?;
    }
    if !erasable.is_empty() {
        transaction
            .trash::<FileRow>(None)
            .filter(FileRow::ID.is_in(erasable.clone()))
            .exec()
            .await?;
    }
    transaction.commit().await?;
    Ok((erasable, held))
}

pub(crate) fn details(file: &FileRecord) -> crate::events::FileSnapshot {
    crate::events::FileSnapshot {
        name: file.name.clone(),
        content_type: file.content_type.clone(),
        size: file.size,
        sha256: file.sha256.clone(),
        owner_id: owner_of(file),
    }
}

/// Người tải lên của file; `None` khi tài khoản đó đã xoá mà file được giữ ([`NO_OWNER`]).
pub(crate) fn owner_of(file: &FileRecord) -> Option<Uuid> {
    (file.owner_id != NO_OWNER).then_some(file.owner_id)
}

fn file_unowned(id: Uuid) -> Error {
    Error::conflict(
        "files.file_unowned",
        "File `{id}` cannot be restored: its uploader's account was deleted and no record holds it any more. It \
         stays in the trash until it is deleted for good.",
    )
    .with_param("id", id)
}

pub(crate) fn file_not_found(id: Uuid) -> Error {
    Error::not_found("files.file_not_found", "File `{id}` does not exist.").with_param("id", id)
}

/// Bây giờ, cắt tới micro giây để hai database trả cùng giá trị.
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Bộ đếm thật cho job đối soát của `plans`: tổng cỡ các file của khách.
pub(crate) struct StorageCounter;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::UsageCounter for StorageCounter {
    async fn count(&self, tenant: &TenantContext) -> Result<i64, Error> {
        // `sum` của kernel ép về `BIGINT` và trả 0 khi không có dòng, như nhau trên hai database. Tính cả file trong
        // thùng rác: nội dung của nó còn chiếm nơi lưu.
        // `read_latest()`: số này dẫn tới một lần ghi (số dùng của `plans`), bản sao đọc trễ sẽ ghi số cũ.
        let read = tenant.db().read_latest();
        let totals: Vec<(i64,)> =
            read.find::<FileRow>().with_deleted().select((sum(FileRow::SIZE),)).all().await?;
        // Lượt tải lên chưa xong giữ chỗ theo cỡ khai (`uploads.rs`): nội dung tải dở cũng chiếm nơi lưu.
        let held: Vec<(i64,)> = read
            .find::<crate::entity::UploadRow>()
            .filter(crate::entity::UploadRow::STATUS.is_in([
                crate::entity::UPLOAD_PENDING.to_owned(),
                crate::entity::UPLOAD_COMPLETING.to_owned(),
            ]))
            .select((sum(crate::entity::UploadRow::SIZE),))
            .all()
            .await?;
        // Ảnh thu nhỏ cũng chiếm nơi lưu (`variants.rs`).
        let variants: Vec<(i64,)> = read
            .find::<crate::entity::VariantRow>()
            .select((sum(crate::entity::VariantRow::BYTES),))
            .all()
            .await?;
        let total = |rows: &[(i64,)]| rows.first().map_or(0, |(total,)| *total);
        Ok(total(&totals) + total(&held) + total(&variants))
    }
}

/// Job dọn thùng rác của kernel (`files.purge_trash`) gọi vào đây, ở khách của từng file: xoá vĩnh viễn như
/// `DELETE /trash/{id}`, người làm là hệ thống. Nhận lại cùng ID cũng không sao: file đã xoá không còn khớp, nội dung
/// đã mất thì `delete` của nơi lưu coi là xong.
#[autoxide_kernel::async_trait]
impl Purge for FileService {
    async fn purge(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        trashed_before: Timestamp,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Kiểm lại trong transaction ghi: file có thể vừa được khôi phục, hay xoá lại (mốc mới). `for_update`: khoá dòng
        // ngay lúc đọc — trên Postgres (READ COMMITTED) một lệnh khôi phục commit xen giữa câu đọc và câu xoá thì dòng
        // đó bị loại khỏi kết quả đọc, nên không bao giờ xoá nội dung hay trả hạn mức của một file đang sống.
        let due = FileRow::DELETED_AT.lt(Some(trashed_before));
        let ids = FileRow::ID.is_in(ids.iter().copied());
        let files = transaction
            .find::<FileRow>()
            .only_deleted()
            .filter(ids.clone())
            .filter(due.clone())
            .order_asc(FileRow::ID)
            .for_update()
            .all()
            .await?;
        transaction.purge::<FileRow>().filter(ids).filter(due).exec().await?;
        let purged: Vec<Uuid> = files.iter().map(|file| file.id).collect();
        let variants = crate::variants::drop_dependents(&transaction, &purged).await?;
        crate::attachments::drop_links(&transaction, &purged).await?;
        for file in &files {
            let event = events::FilePurged(Change::deleted(details(file)));
            let subject = events::file_subject(file.id);
            self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
        }
        transaction.commit().await?;
        self.forget_variants(tenant, &variants).await;
        // Dòng đã xoá: xử lý hết nội dung của mọi file rồi mới báo lỗi đầu tiên (dừng giữa chừng thì nội dung của các
        // file sau nằm lại tới lượt dọn mồ côi).
        let mut failure = None;
        for file in &files {
            if let Err(error) = self.forget_content(tenant, file).await {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

#[cfg(test)]
mod name_tests {
    use super::check_name;

    #[test]
    fn ten_file_khong_co_ky_tu_vo_hinh() {
        assert_eq!(check_name("  bao cao.pdf ").unwrap(), "bao cao.pdf");
        for bad in ["invoice\u{202E}fdp.exe", "a\u{200B}b.txt", "a/b", "a\u{0007}b", ""] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }
}
