//! Service của file: tải lên, xem, tải xuống, xoá. Handler REST (và tool MCP ở bước
//! sau) chỉ gọi vào đây.
//!
//! Nội dung nằm ở nơi lưu (`Storage`), thông tin nằm trong bảng `files_file`. Thứ tự
//! ghi để không bao giờ có dòng trỏ tới nội dung không tồn tại:
//!
//! - tải lên: ghi nội dung trước, rồi dòng (kèm event) trong một transaction; ghi dòng
//!   hỏng thì xoá nội dung vừa ghi;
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
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::trash::{Purge, Trash};
use autoxide_kernel::db::{Queries as _, TenantKey, sum};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::storage::{ByteStream, Storage, TenantStorage};
use futures_util::StreamExt as _;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::config::{Limits, normalize_type};
use crate::entity::FileRow;
use crate::events;
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};

/// Độ dài tối đa của tên file, theo ký tự.
const NAME_MAX_LENGTH: usize = 255;

/// Thông tin của một file.
pub(crate) type FileRecord = FileRow;

/// Thông tin của một file vừa ghi nội dung, chờ lưu dòng.
pub(crate) struct NewFile {
    pub id: Uuid,
    pub name: String,
    pub content_type: String,
    pub size: u64,
    pub sha256: String,
}

/// Một file đang được tải xuống.
pub(crate) struct Download {
    pub file: FileRecord,
    pub content: ByteStream,
}

// Service không giữ database: database và nơi lưu là của khách, đi theo `TenantContext`.
pub(crate) struct FileService {
    storage: Arc<dyn Storage>,
    pub(crate) outbox: Outbox,
    limits: Limits,
    /// Hạn mức dung lượng theo gói.
    pub(crate) entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    /// Tải thẳng lên S3: giới hạn và bảng `files_uploads`.
    pub(crate) direct: crate::config::Direct,
    pub(crate) uploads: autoxide_kernel::unstable::upload::DirectUploads,
    /// Upload chia phần nối lại được (`sessions.rs`).
    pub(crate) sessions: crate::config::Sessions,
    /// Hàng đợi job của module (hoàn tất upload session, xoá nội dung phần).
    pub(crate) jobs: autoxide_kernel::job::JobQueue,
    /// Thùng rác của kernel: hạn giữ và job dọn.
    pub(crate) trash: Trash,
    /// Máy quét virus; `None`: không quét (file mới mang `unscanned`).
    pub(crate) scanning: Option<crate::scan::Scanning>,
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
            direct: crate::config::Direct::default(),
            uploads: autoxide_kernel::unstable::upload::DirectUploads::new("files"),
            sessions: crate::config::Sessions::default(),
            jobs: autoxide_kernel::job::JobQueue::new("files"),
            trash: Trash::standalone(),
            scanning: None,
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

    /// Tải lên `content` với tên `name` và loại `content_type`; người tải là chủ file.
    /// Tên và loại được kiểm TRƯỚC khi đọc nội dung.
    pub(crate) async fn upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        name: &str,
        content_type: Option<&str>,
        content: ByteStream,
    ) -> Result<FileRecord, Error> {
        principal.require(&FILES_UPLOAD)?;
        let name = check_name(name)?;
        let content_type = self.check_type(content_type)?;

        let id = Uuid::now_v7();
        let key = crate::entity::storage_key(id);
        let hasher = Arc::new(Mutex::new(Sha256::new()));
        let content = self.measure(content, hasher.clone());
        let store = self.store(tenant);
        let size = store.put(&key, content).await?;
        let sha256 = {
            let hasher = hasher.lock().map_err(|_| Error::internal("hasher lock"))?;
            hex(&hasher.clone().finalize())
        };

        // Hạn mức dung lượng: cỡ chỉ biết sau khi ghi nội dung; giữ chỗ trước khi lưu bản
        // ghi, ngoài transaction của module.
        let reference = storage_reference(id);
        let amount = i64::try_from(size).map_err(Error::internal)?;
        let reserved = if amount > 0 {
            self.entitlements.reserve(tenant.id(), &STORAGE_LIMIT, amount, &reference).await
        } else {
            Ok(())
        };
        let saved = match reserved {
            Ok(()) => {
                self.save(tenant, principal, NewFile { id, name, content_type, size, sha256 }).await
            }
            Err(error) => Err(error),
        };
        if saved.is_err() {
            // Không để nội dung không ai trỏ tới nằm lại ở nơi lưu.
            if let Err(error) = store.delete(&key).await {
                tracing::warn!(file_id = %id, error = %error, "cannot remove an unsaved upload");
            }
            self.entitlements.release(tenant.id(), &STORAGE_LIMIT, &reference).await?;
        } else if amount > 0 {
            self.entitlements.confirm(tenant.id(), &STORAGE_LIMIT, &reference).await?;
        }
        let file = saved?;
        tracing::info!(file_id = %file.id, size = file.size, "file uploaded");
        metrics::counter!("files_uploaded_total").increment(1);
        Ok(file)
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

    /// Một trang file của người gọi, mới tải trước (mặc định).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<FileRecord>, Error> {
        principal.require(&FILES_UPLOAD)?;
        tenant
            .db()
            .read()
            .find::<FileRow>()
            .filter(FileRow::OWNER_ID.eq(principal.user_id()))
            .page(FileRow::ID, page)
            .await
    }

    /// Thông tin và nội dung của file `id`. `unchanged(etag)` trả `true` (client đã có đúng bản
    /// này, `If-None-Match`) thì trả `None` mà KHÔNG mở nội dung — với S3, mở là một lần GET tính
    /// tiền rồi bỏ dở.
    pub(crate) async fn download(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        unchanged: impl FnOnce(&str) -> bool,
    ) -> Result<Option<Download>, Error> {
        // `read_latest()`: quyết định cho tải dựa trên trạng thái quét MỚI NHẤT (bản sao đọc trễ có thể còn `clean` của
        // trước một lần quét lại ra nhiễm).
        let file =
            tenant.db().read_latest().find::<FileRow>().filter(FileRow::ID.eq(id)).one().await?;
        let file = visible(principal, file, id)?;
        // Chưa quét sạch thì không ai tải được, kể cả người quản lý (trước cả 304: không xác nhận bản đã có là tốt).
        crate::scan::ensure_downloadable(&file)?;
        if unchanged(&file.etag()) {
            return Ok(None);
        }
        let stored = self.store(tenant).get(&file.storage_key()).await?.ok_or_else(|| {
            // Có dòng mà không có nội dung: nơi lưu bị đổi từ bên ngoài.
            Error::internal(format!("the content of file {id} is missing from storage"))
        })?;
        Ok(Some(Download { file, content: stored.content }))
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
        self.trashed(&transaction, principal, id).await?;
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
        let event = events::FilePurged(Change::deleted(details(&file)));
        self.outbox.record(&transaction, tenant, actor, events::file_subject(id), &event).await?;
        transaction.commit().await?;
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

    /// Loại nội dung khai trong thân JSON (tải thẳng, upload session): chuẩn hoá và kiểm có được nhận không; sai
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

    fn check_type(&self, content_type: Option<&str>) -> Result<String, Error> {
        let content_type = match content_type {
            None => "application/octet-stream".to_owned(),
            Some(raw) => normalize_type(raw).ok_or_else(|| {
                Error::bad_request(
                    "files.invalid_content_type",
                    "The `Content-Type` header must be a media type like `application/pdf`.",
                )
            })?,
        };
        if !self.limits.allows(&content_type) {
            let allowed = self.limits.allowed_types.clone().unwrap_or_default().join(", ");
            return Err(Error::new(
                ErrorKind::UnsupportedMediaType,
                "files.type_not_allowed",
                "Files of type `{type}` cannot be uploaded here. Allowed types: {allowed}.",
            )
            .with_param("type", &content_type)
            .with_param("allowed", allowed));
        }
        Ok(content_type)
    }

    /// Luồng `content` qua bộ đếm (vượt giới hạn thì dừng bằng lỗi 413) và bộ băm.
    fn measure(&self, content: ByteStream, hasher: Arc<Mutex<Sha256>>) -> ByteStream {
        let max = self.limits.max_bytes;
        let mut seen: u64 = 0;
        content
            .map(move |chunk| {
                let chunk = chunk?;
                seen += chunk.len() as u64;
                if seen > max {
                    return Err(too_large(max));
                }
                hasher.lock().map_err(|_| Error::internal("hasher lock"))?.update(&chunk);
                Ok(chunk)
            })
            .boxed()
    }

    async fn save(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        new: NewFile,
    ) -> Result<FileRecord, Error> {
        let NewFile { id, name, content_type, size, sha256 } = new;
        let transaction = tenant.db().begin_write().await?;
        let file = FileRow {
            deleted_at: None,
            deleted_by: None,
            id,
            tenant_id: TenantKey::new(tenant.id()),
            owner_id: principal.user_id(),
            name,
            content_type,
            size: i64::try_from(size).map_err(Error::internal)?,
            sha256,
            created_at: now(),
            scan_status: self.initial_scan_status(),
            scan_threat: None,
            scanned_at: None,
            scan_id: self.initial_scan_id(),
        };
        transaction.insert(file.clone()).exec().await?;
        self.queue_scan(&transaction, tenant, &file).await?;
        let event = events::FileUploaded(Change::created(details(&file)));
        let actor = Actor::from(principal);
        self.outbox.record(&transaction, tenant, actor, events::file_subject(id), &event).await?;
        transaction.commit().await?;
        Ok(file)
    }
}

fn info(file: &FileRecord) -> crate::api::FileInfo {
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
        let download = self.download(tenant, principal, id, |_| false).await?;
        let Download { file, content } = download.ok_or_else(|| file_not_found(id))?;
        Ok(crate::api::OpenedFile::new(info(&file), content))
    }
}

/// Người gọi xem được file nếu là chủ (và còn `files.upload`) hoặc có `files.manage`.
/// Không được xem thì báo "không có" — không để lộ file của người khác có tồn tại.
fn visible(principal: &Principal, file: Option<FileRecord>, id: Uuid) -> Result<FileRecord, Error> {
    if !principal.has(&FILES_UPLOAD) && !principal.has(&FILES_MANAGE) {
        principal.require(&FILES_UPLOAD)?;
    }
    file.filter(|file| {
        principal.has(&FILES_MANAGE)
            || (file.owner_id == principal.user_id() && principal.has(&FILES_UPLOAD))
    })
    .ok_or_else(|| file_not_found(id))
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
        erase_deleted_user(event, Some(&self.storage), Some(&self.entitlements)).await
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
        erase_deleted_user(event, self.storage.as_ref(), None).await
    }
}

/// Thông tin mọi file của người dùng (không kèm nội dung) và các phiên tải lên của họ, cho bản xuất dữ liệu cá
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
    let upload_sessions = crate::sessions::export_sessions(tenant, user_id).await?;
    Ok(json!({"files": files, "upload_sessions": upload_sessions}))
}

/// Tài khoản bị xoá thì xoá mọi file của người đó, từng lượt: nội dung trước, dòng sau; xoá nội dung lỗi thì
/// trả lỗi khi dòng còn nguyên. Nhận lại event thì làm tiếp phần còn lại. Không có kho (`storage` là `None`,
/// module tắt không mở được kho): trả lỗi, không xoá gì — event được thử lại.
async fn erase_deleted_user(
    event: &Delivered,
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
    // Phiên tải lên TRƯỚC file: một job hoàn tất chạy song song thì hoặc thấy phiên đã mất (bỏ file nối dở), hoặc đã
    // tạo file trước đó — file ấy bị xoá ở vòng dưới.
    let sessions =
        crate::sessions::erase_user_sessions(tenant, &store, entitlements, user_id).await?;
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
        // Xoá nội dung TRƯỚC, dòng sau: xoá nội dung lỗi thì trả lỗi khi dòng còn nguyên, event được thử lại và
        // lần sau xoá trọn (nội dung đã mất thì `delete` coi là xong). Xoá dòng trước thì lỗi giữa chừng để lại
        // nội dung không còn ai trỏ tới — khi module tắt không có job dọn file mồ côi.
        for file in &files {
            store.delete(&file.storage_key()).await?;
        }
        let ids: Vec<Uuid> = files.iter().map(|file| file.id).collect();
        let transaction = tenant.db().begin_write().await?;
        transaction.delete::<FileRow>().filter(FileRow::ID.is_in(ids)).exec().await?;
        transaction.commit().await?;
        removed += files.len() as u64;
    }
    tracing::info!(user_id = %user_id, files = removed, sessions, "files of a deleted user removed");
    Ok(())
}

pub(crate) fn details(file: &FileRecord) -> crate::events::FileSnapshot {
    crate::events::FileSnapshot {
        name: file.name.clone(),
        content_type: file.content_type.clone(),
        size: file.size,
        sha256: file.sha256.clone(),
        owner_id: file.owner_id,
    }
}

pub(crate) fn too_large(max: u64) -> Error {
    Error::new(
        ErrorKind::PayloadTooLarge,
        "files.too_large",
        "The file is larger than {max} bytes, the most this server accepts.",
    )
    .with_param("max", max)
}

pub(crate) fn file_not_found(id: Uuid) -> Error {
    Error::not_found("files.file_not_found", "File `{id}` does not exist.").with_param("id", id)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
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
        let read = tenant.db().read();
        let totals: Vec<(i64,)> =
            read.find::<FileRow>().with_deleted().select((sum(FileRow::SIZE),)).all().await?;
        // Phiên tải lên chưa xong giữ chỗ theo cỡ khai (`sessions.rs`): phần tải dở cũng chiếm nơi lưu.
        let held: Vec<(i64,)> = tenant
            .db()
            .read()
            .find::<crate::entity::SessionRow>()
            .filter(crate::entity::SessionRow::STATUS.is_in([
                crate::entity::SESSION_PENDING.to_owned(),
                crate::entity::SESSION_COMPLETING.to_owned(),
            ]))
            .select((sum(crate::entity::SessionRow::SIZE),))
            .all()
            .await?;
        let total = |rows: &[(i64,)]| rows.first().map_or(0, |(total,)| *total);
        Ok(total(&totals) + total(&held))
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
            .for_update()
            .all()
            .await?;
        transaction.purge::<FileRow>().filter(ids).filter(due).exec().await?;
        for file in &files {
            let event = events::FilePurged(Change::deleted(details(file)));
            let subject = events::file_subject(file.id);
            self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
        }
        transaction.commit().await?;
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
