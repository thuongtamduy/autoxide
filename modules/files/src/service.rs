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
use autoxide_kernel::module::Later;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::search::word_key;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_kernel::unstable::storage::{Storage, TenantStorage};
use serde_json::json;
use uuid::Uuid;

use crate::config::{Limits, normalize_type};
use crate::downloads::Copy;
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
    /// Hạn mức dung lượng của khách.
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
    /// Cài đặt theo khách (giới hạn tải lên hẹp hơn, `tenant_limits`); `None`: chỉ giới hạn của máy chủ.
    pub(crate) settings: Option<Arc<dyn autoxide_kernel::tenancy::TenantSettings>>,
    /// Module tài khoản: người tải lên mà module nêu có thật không (`stored.rs`). `None`, hay ô trống (app không có module tài
    /// khoản): không hỏi được, và khi đó cũng không ai dọn dữ liệu của người đã mất tài khoản.
    pub(crate) accounts: Option<Later<dyn AccountPresence>>,
    /// Bản sạch của các ảnh phát ra gần đây (`cleaned.rs`).
    pub(crate) plans: crate::cleaned::Plans,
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
            settings: None,
            accounts: None,
            plans: Default::default(),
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
            .set(FileRow::UPDATED_AT, Timestamp::now())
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
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng rồi mới kiểm: module đánh dấu "phải giữ" cùng lúc (`keep.rs`) thì hoặc ta thấy dấu, hoặc nó thấy file đã
        // vào thùng rác.
        let locked =
            transaction.find::<FileRow>().filter(FileRow::ID.eq(id)).for_update().one().await?;
        let file = match removable(&transaction, visible(principal, locked, id), principal).await {
            Ok(file) => file,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        let trashed =
            transaction.trash::<FileRow>(actor.user_id).filter(FileRow::ID.eq(id)).exec().await?;
        if trashed == 0 {
            // Một request khác vừa xoá trước.
            transaction.rollback().await?;
            return Err(file_not_found(id));
        }
        // Link chia sẻ chết cùng lúc file vào thùng rác (khôi phục file không làm link sống lại).
        self.close_public_access_of(&transaction, id).await?;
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
            // `require`, như `list`: khách đánh dấu quyền này nhạy cảm thì phiên cũ phải xác nhận lại.
            principal.require(&FILES_MANAGE)?;
            return find.page(FileRow::ID, page).await;
        }
        principal.require(&FILES_UPLOAD)?;
        if principal.user_id() == NO_OWNER {
            principal.require(&FILES_MANAGE)?;
        }
        find.filter(FileRow::OWNER_ID.eq(principal.user_id())).page(FileRow::ID, page).await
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
        // nào giữ sẽ để lại file sống không ai dọn. File đang bị xoá hẳn cùng tài khoản thì nội dung có thể đã mất.
        if crate::stored::is_erased(&file) {
            transaction.rollback().await?;
            return Err(file_unowned(id));
        }
        if file.owner_id == NO_OWNER {
            let held = transaction
                .find::<AttachmentRow>()
                .filter(AttachmentRow::FILE_ID.eq(id))
                // Bản ghi chỉ mượn không giữ file.
                .filter(AttachmentRow::given())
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
        let locked = transaction
            .find::<FileRow>()
            .only_deleted()
            .filter(FileRow::ID.eq(id))
            .for_update()
            .one()
            .await?;
        let file = match removable(&transaction, visible(principal, locked, id), principal).await {
            Ok(file) => file,
            Err(error) => {
                transaction.rollback().await?;
                return Err(error);
            }
        };
        if transaction.purge::<FileRow>().filter(FileRow::ID.eq(id)).exec().await? == 0 {
            transaction.rollback().await?;
            return Err(file_not_found(id));
        }
        let variants = crate::variants::drop_dependents(&transaction, &[id]).await?;
        crate::attachments::drop_links(&transaction, &[id]).await?;
        self.record_purged(&transaction, tenant, actor, &file).await?;
        transaction.commit().await?;
        self.forget_variants(tenant, &variants).await;
        self.forget_content(tenant, &file).await
    }

    // Sau khi dòng của file đã xoá vĩnh viễn (đã commit): trả hạn mức, xoá nội dung. Xoá nội dung hỏng chỉ để lại
    // một file mồ côi (job dọn mồ côi xoá sau).
    pub(crate) async fn forget_content(
        &self,
        tenant: &TenantContext,
        file: &FileRecord,
    ) -> Result<(), Error> {
        self.entitlements.release(tenant.id(), &STORAGE_LIMIT, &storage_reference(file.id)).await?;
        if let Err(error) = self.store(tenant).delete(&file.storage_key()).await {
            tracing::warn!(file_id = %file.id, error = %error, "file deleted but its content remains");
        }
        tracing::info!(file_id = %file.id, "file deleted for good");
        Ok(())
    }

    /// Loại nội dung khai khi bắt đầu một lượt tải lên: chuẩn hoá và kiểm có được nhận theo `limits` (của khách,
    /// `limits_for`) không; sai thì thêm lỗi của trường `content_type` vào `problems` (gom mọi lỗi báo một lần).
    pub(crate) fn declared_type(
        limits: &Limits,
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
            Some(kind) if !limits.allows(&kind) => {
                let allowed = limits.allowed_types.clone().unwrap_or_default().join(", ");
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

/// `file` (đã khoá trong `transaction`, đã qua luật xem) xoá được: không bị cách ly, không bản ghi nào phải giữ.
async fn removable(
    transaction: &autoxide_kernel::db::TenantTx,
    file: Result<FileRecord, Error>,
    principal: &Principal,
) -> Result<FileRecord, Error> {
    let file = file?;
    crate::scan::ensure_removable(principal, &file)?;
    crate::keep::ensure_deletable(transaction, file.id).await?;
    Ok(file)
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
        // Bản mới nhất: module khác hỏi để quyết một lần ghi (gắn file, xếp thư), bản sao trễ thì chưa thấy file vừa tải lên.
        Ok(info(&self.latest(tenant, principal, id).await?))
    }

    async fn open(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<crate::api::OpenedFile, Error> {
        let file = self.latest(tenant, principal, id).await?;
        self.open_copy(tenant, file, Copy::Original).await
    }

    async fn open_cleaned(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<crate::api::OpenedFile, Error> {
        let file = self.latest(tenant, principal, id).await?;
        self.open_copy(tenant, file, Copy::Cleaned).await
    }

    async fn cleaned_size(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<u64, Error> {
        let file = self.latest(tenant, principal, id).await?;
        match self.cleaned(tenant, &file).await? {
            Some(plan) => Ok(plan.size()),
            None => u64::try_from(file.size).map_err(Error::internal),
        }
    }

    async fn public_files(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, crate::api::PublicFile>, Error> {
        FileService::public_files(self, tenant, ids).await
    }

    async fn public_now(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<std::collections::HashSet<Uuid>, Error> {
        FileService::public_now(self, tenant, ids).await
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
    // Lệnh của agent: người duyệt cũng phải với tới file bằng quyền của riêng họ (của họ, hay `files.manage`).
    principal.each_behind(|who| {
        if who.has(&FILES_UPLOAD) || who.has(&FILES_MANAGE) {
            Ok(())
        } else {
            who.require(&FILES_UPLOAD)
        }
    })?;
    let file = file.ok_or_else(|| file_not_found(id))?;
    principal.each_behind(|who| {
        if reaches(who, file.owner_id)? { Ok(()) } else { Err(file_not_found(id)) }
    })?;
    Ok(file)
}

/// Người gọi với tới thứ của `owner` (file, lượt tải lên): của chính mình (còn `files.upload`), hay có `files.manage`.
/// Thứ của người khác thì `require` (không phải `has`): khách đánh dấu `files.manage` là nhạy cảm thì phiên cũ bị hỏi
/// xác nhận lại, kể cả khi người gọi qua cổng nhờ `files.upload`.
pub(crate) fn reaches(principal: &Principal, owner: Uuid) -> Result<bool, Error> {
    // Thứ không còn chủ (`NO_OWNER`, tài khoản người tải lên đã xoá) không bao giờ khớp người gọi nào.
    if owner != NO_OWNER && owner == principal.user_id() && principal.has(&FILES_UPLOAD) {
        return Ok(true);
    }
    if !principal.has(&FILES_MANAGE) {
        return Ok(false);
    }
    principal.require(&FILES_MANAGE)?;
    Ok(true)
}

/// Tên file: bỏ khoảng trắng hai đầu; 1 tới 255 ký tự; không phải `.` hay `..` (tên thư mục trên mọi hệ điều hành); không có `/`, `\`, ký tự điều khiển
/// hay ký tự định dạng vô hình (tên chỉ để hiển thị và đặt khi tải về, không bao giờ thành
/// đường dẫn).
pub(crate) fn check_name(name: &str) -> Result<String, Error> {
    let name = name.trim();
    let length = name.chars().count();
    let valid = (1..=NAME_MAX_LENGTH).contains(&length)
        && !matches!(name, "." | "..")
        && !name.chars().any(|c| c == '/' || c == '\\' || c.is_control() || is_invisible(c));
    if valid {
        return Ok(name.to_owned());
    }
    Err(Error::validation(vec![
        FieldError::new(
            "name",
            "invalid",
            "must be 1 to {name_max_length} characters, not `.` or `..`, without `/`, `\\`, control or \
             invisible formatting characters",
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

/// Bộ đếm thật cho job đối soát hạn mức: tổng cỡ các file của khách.
pub(crate) struct StorageCounter;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::UsageCounter for StorageCounter {
    async fn count(&self, tenant: &TenantContext) -> Result<i64, Error> {
        // `sum` của kernel ép về `BIGINT` và trả 0 khi không có dòng, như nhau trên hai database. Tính cả file trong
        // thùng rác: nội dung của nó còn chiếm nơi lưu.
        // `read_latest()`: số này dẫn tới một lần ghi (số dùng trong sổ hạn mức), bản sao đọc trễ sẽ ghi số cũ.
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
        // Chứng cứ là bản riêng, có nội dung riêng (`evidence.rs`).
        let evidence: Vec<(i64,)> = read
            .find::<crate::entity::EvidenceRow>()
            .select((sum(crate::entity::EvidenceRow::SIZE),))
            .all()
            .await?;
        let total = |rows: &[(i64,)]| rows.first().map_or(0, |(total,)| *total);
        Ok(total(&totals) + total(&held) + total(&variants) + total(&evidence))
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
        let mut files = transaction
            .find::<FileRow>()
            .only_deleted()
            .filter(FileRow::ID.is_in(ids.iter().copied()))
            .filter(due.clone())
            .order_asc(FileRow::ID)
            .for_update()
            .all()
            .await?;
        // File một bản ghi phải giữ không vào thùng rác được; có thì cũng không xoá.
        let found: Vec<Uuid> = files.iter().map(|file| file.id).collect();
        let kept = crate::keep::kept_among(&transaction, &found).await?;
        files.retain(|file| !kept.contains(&file.id));
        let purged: Vec<Uuid> = files.iter().map(|file| file.id).collect();
        let doomed = FileRow::ID.is_in(purged.iter().copied());
        transaction.purge::<FileRow>().filter(doomed).filter(due).exec().await?;
        let variants = crate::variants::drop_dependents(&transaction, &purged).await?;
        crate::attachments::drop_links(&transaction, &purged).await?;
        for file in &files {
            self.record_purged(&transaction, tenant, Actor::system(), file).await?;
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

// Dữ liệu cá nhân: xuất và xoá file của tài khoản đã xoá (cả khi module đang tắt).
mod privacy;
pub(crate) use privacy::DormantPrivacy;

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

#[cfg(test)]
mod name_tests {
    use super::check_name;

    #[test]
    fn ten_file_khong_co_ky_tu_vo_hinh() {
        assert_eq!(check_name("  bao cao.pdf ").unwrap(), "bao cao.pdf");
        assert_eq!(check_name("...").unwrap(), "...");
        for bad in
            [".", " .. ", "invoice\u{202E}fdp.exe", "a\u{200B}b.txt", "a/b", "a\u{0007}b", ""]
        {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }
}
