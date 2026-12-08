//! Nhận nội dung: tải lên item mới và thay nội dung của item có sẵn.
//!
//! Nội dung đi theo luồng thẳng tới nơi lưu, không nằm trọn trong bộ nhớ. Trên đường đi
//! nó được đếm (vượt giới hạn thì dừng, 413), băm SHA-256, và giữ lại phần đầu
//! (`sniff::HEAD_BYTES`) để nhận loại thật và đọc kích thước ảnh. Loại khai sai thì dừng
//! ngay khi đủ byte để nhận ra, không chờ hết file.

use autoxide_kernel::time::Timestamp;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::unstable::storage::{ByteStream, Storage as _};
use futures_util::StreamExt as _;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::config::{Limits, normalize_type};
use crate::entity::item::{self, storage_key};
use crate::entity::stored_folder;
use crate::events::{self, ItemSnapshot};
use crate::library::sniff;
use crate::permissions::MEDIA_WRITE;
use crate::service::{
    Item, MediaService, Visibility, check_name, folder_gone, in_trash, item_not_found, item_target,
    now, snapshot, too_large, touch_folder,
};

/// Một lần tải lên.
#[derive(Debug, Clone, Default)]
pub(crate) struct NewUpload {
    pub name: String,
    /// `None`: thư mục gốc.
    pub folder_id: Option<Uuid>,
    /// Header `Content-Type` như client gửi; `None` hay `application/octet-stream`: máy
    /// chủ tự nhận loại.
    pub content_type: Option<String>,
    /// Nhãn gắn ngay khi tải lên.
    pub tags: Vec<String>,
    /// Nút sở hữu item; `None`: nút duy nhất của người tải (gốc khi có quyền cho cả khách).
    pub org_id: Option<Uuid>,
}

/// Kết quả tải lên: item mới, và các item đã có cùng nội dung.
#[derive(Debug, Clone)]
pub(crate) struct Uploaded {
    pub item: Item,
    pub duplicates: Vec<Item>,
}

/// Nội dung đã nhận xong và đã kiểm.
pub(crate) struct Received {
    pub content_type: String,
    pub size: i64,
    pub sha256: String,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

/// Trạng thái của luồng đang nhận, chung giữa luồng và bên đọc kết quả.
#[derive(Default)]
struct Intake {
    hasher: Sha256,
    size: u64,
    head: Vec<u8>,
    /// Loại đã kiểm xong (khi đã đủ byte).
    verdict: Option<String>,
    /// Quét nội dung chạy được, khi file có thể là SVG.
    markup: sniff::ActiveMarkup,
}

/// Nút của item mới: nút người tải nêu, không thì nút mặc định của họ với `media.write` (`default_unit`). Người làm
/// việc ở nhiều nút mà không nêu: thêm lỗi ô `org_id` vào `problems` (báo cùng các lỗi khác của đầu vào), trả `None`.
pub(crate) fn unit_of_new_item(
    principal: &Principal,
    org_id: Option<Uuid>,
    problems: &mut Vec<FieldError>,
) -> Result<Option<OrgId>, Error> {
    if let Some(org) = org_id {
        return Ok(Some(OrgId::from_uuid(org)));
    }
    match principal.default_unit(&MEDIA_WRITE) {
        Ok(org) => Ok(Some(org)),
        Err(error) if error.code() == "org_required" => {
            problems.push(FieldError::new(
                "org_id",
                "required",
                "you work in several organization units: choose the unit of the item",
            ));
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

impl MediaService {
    /// Tải lên item mới. Cần `media.write`. Tên và thư mục kiểm TRƯỚC khi đọc nội dung,
    /// mọi lỗi báo một lần.
    pub(crate) async fn upload(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewUpload,
        content: ByteStream,
    ) -> Result<Uploaded, Error> {
        principal.may_attempt(&MEDIA_WRITE)?;
        let mut problems = Vec::new();
        let name = check_name(&input.name, &mut problems);
        let org = unit_of_new_item(principal, input.org_id, &mut problems)?;
        if let Some(folder) = input.folder_id {
            self.check_folder_exists(tenant, folder, "folder_id", &mut problems).await?;
        }
        let tags = crate::library::tags::check_tags(&input.tags, "tags", &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let declared = declared_type(input.content_type.as_deref(), &self.config.limits)?;

        let (id, version_id) = (Uuid::now_v7(), Uuid::now_v7());
        let key = storage_key(id, version_id);
        let received = self.receive(tenant, &key, declared, content).await?;
        let saved = self
            .save_new(
                tenant,
                principal,
                (id, version_id),
                NewUpload { name, tags, org_id: org.map(|org| org.as_uuid()), ..input },
                received,
            )
            .await;
        if saved.is_err() {
            self.discard(tenant, &key).await;
        }
        let item = saved?;
        let duplicates = self.duplicates(tenant, principal, &item).await?;
        tracing::info!(media_item_id = %item.id, size = item.size, "media item uploaded");
        metrics::counter!("media_items_uploaded_total").increment(1);
        Ok(Uploaded { item, duplicates })
    }

    /// Thay nội dung của item `id`, GIỮ ID (link và chỗ dùng item vẫn đúng); `url` và
    /// `ETag` đổi. Cần `media.write`. `expected`: phiên bản người gọi đã đọc (`If-Match`).
    ///
    /// Thứ tự: ghi nội dung mới dưới `version_id` mới; cập nhật dòng + event trong một
    /// transaction (điều kiện phiên bản ngay trong câu `UPDATE`); rồi xoá nội dung cũ.
    pub(crate) async fn replace(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        content_type: Option<&str>,
        content: ByteStream,
        expected: Option<Timestamp>,
    ) -> Result<Item, Error> {
        principal.may_attempt(&MEDIA_WRITE)?;
        let current = tenant
            .db()
            .read()
            .find::<Item>()
            .filter(item::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| item_not_found(id))?;
        self.check_item(tenant, principal, &current).await?;
        if current.trashed_at.is_some() {
            return Err(in_trash(id));
        }
        if expected.is_some_and(|expected| expected != current.updated_at) {
            // Biết trước là sẽ 412: khỏi nhận cả file.
            return Err(autoxide_kernel::version::changed());
        }
        let declared = declared_type(content_type, &self.config.limits)?;
        let version_id = Uuid::now_v7();
        let key = storage_key(id, version_id);
        let received = self.receive(tenant, &key, declared, content).await?;

        let replaced =
            self.save_replacement(tenant, principal, id, version_id, received, expected).await;
        let (before, after, old_copies) = match replaced {
            Ok(changed) => changed,
            Err(error) => {
                self.discard(tenant, &key).await;
                return Err(error);
            }
        };
        // Nội dung cũ (và ảnh thu nhỏ của nó) không còn ai trỏ tới; xoá hỏng thì job dọn mồ
        // côi xoá sau.
        self.discard(tenant, &before.storage_key()).await;
        for copy in &old_copies {
            self.discard(tenant, &copy.storage_key()).await;
        }
        tracing::info!(media_item_id = %id, size = after.size, "media item content replaced");
        Ok(after)
    }

    async fn save_new(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: (Uuid, Uuid),
        checked: NewUpload,
        received: Received,
    ) -> Result<Item, Error> {
        let transaction = tenant.db().begin_write().await?;
        let item = self.insert_new(&transaction, tenant, principal, ids, checked, received).await?;
        transaction.commit().await?;
        Ok(item)
    }

    /// Như [`save_new`](Self::save_new), cho lượt tải thẳng `ids.0` (bước 40 P4): trong cùng
    /// transaction khoá dòng lượt và đánh dấu xong. `None`: lệnh xác nhận khác vừa xong trước.
    pub(crate) async fn save_direct(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: (Uuid, Uuid),
        checked: NewUpload,
        received: Received,
    ) -> Result<Option<Item>, Error> {
        use autoxide_kernel::unstable::upload::UploadStatus;
        let transaction = tenant.db().begin_write().await?;
        let locked = self.uploads.lock(&transaction, tenant, ids.0).await?;
        if !locked.is_some_and(|upload| upload.status == UploadStatus::Pending) {
            transaction.rollback().await?;
            return Ok(None);
        }
        let item = self.insert_new(&transaction, tenant, principal, ids, checked, received).await?;
        self.uploads.complete(&transaction, tenant, ids.0).await?;
        transaction.commit().await?;
        Ok(Some(item))
    }

    /// Dòng item mới, nhãn, việc tạo ảnh thu nhỏ và event, trong `transaction` của bên gọi.
    async fn insert_new(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        (id, version_id): (Uuid, Uuid),
        checked: NewUpload,
        received: Received,
    ) -> Result<Item, Error> {
        // `checked`: tên đã chuẩn hoá, nhãn đã kiểm (`upload`).
        let NewUpload { name, folder_id, tags, org_id, .. } = checked;
        let org = org_id.map_or(root_of(tenant.id()), OrgId::from_uuid);
        let now = now();
        let folder = stored_folder(folder_id);
        // Nút do người tải nêu (hay nút mặc định): ngoài phạm vi → 403; nút đang khoá → `org_frozen`.
        let at = OrgTarget::owned(org, Some(principal.user_id()));
        principal.require_write_at(transaction, &MEDIA_WRITE, at).await?;
        if !touch_folder(transaction, folder).await? {
            // Thư mục vừa bị xoá giữa lúc kiểm và lúc ghi.
            return Err(folder_gone("folder_id"));
        }
        let item = item::Model {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            folder_id: folder,
            name_key: autoxide_kernel::unstable::search::fold(&name),
            name,
            content_type: received.content_type,
            size: received.size,
            sha256: received.sha256,
            width: received.width,
            height: received.height,
            alt: String::new(),
            title: String::new(),
            caption: String::new(),
            decorative: false,
            alt_ai_assisted: false,
            visibility: Visibility::Private.as_str().to_owned(),
            version_id,
            uploaded_by: Some(principal.user_id()),
            org_id: Some(org.as_uuid()),
            created_at: now,
            updated_at: now,
            trashed_at: None,
        };
        transaction.insert(item.clone()).exec().await?;
        let tags = if tags.is_empty() {
            Vec::new()
        } else {
            crate::library::tags::set_item_tags(transaction, tenant, id, &tags).await?
        };
        self.enqueue_variants(transaction, tenant, &item).await?;
        let after = ItemSnapshot { tags: Some(tags), ..snapshot(&item) };
        let event = events::ItemUploaded(Change::created(after));
        let actor = Actor::from(principal);
        self.outbox.record(transaction, tenant, actor, events::item_subject(id), &event).await?;
        Ok(item)
    }

    async fn save_replacement(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        version_id: Uuid,
        received: Received,
        expected: Option<Timestamp>,
    ) -> Result<(Item, Item, Vec<crate::images::variants::Variant>), Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<Item>()
            .filter(item::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| item_not_found(id))?;
        principal
            .require_write_at(&transaction, &MEDIA_WRITE, item_target(tenant, &before))
            .await?;
        // Chỉ các cột của nội dung: lệnh sửa thông tin chạy cùng lúc không bị ghi đè.
        let mut update = transaction
            .update::<Item>()
            .set(item::Model::CONTENT_TYPE, received.content_type)
            .set(item::Model::SIZE, received.size)
            .set(item::Model::SHA256, received.sha256)
            .set(item::Model::WIDTH, received.width)
            .set(item::Model::HEIGHT, received.height)
            .set(item::Model::VERSION_ID, version_id)
            .set(item::Model::UPDATED_AT, now())
            .filter(item::Model::ID.eq(id))
            .filter(item::Model::TRASHED_AT.is_null());
        // Điều kiện "phiên bản đã đọc" (`If-Match`), hay ít nhất "chưa ai thay nội dung từ
        // lúc đọc ở trên" — hai lệnh thay cùng lúc thì đúng một lệnh thắng.
        update = match expected {
            Some(expected) => update.filter(item::Model::UPDATED_AT.eq(expected)),
            None => update.filter(item::Model::VERSION_ID.eq(before.version_id)),
        };
        // Không dòng nào đổi (như `RecordNotUpdated` cũ): báo vì sao.
        let Some(after) = update.returning().await?.into_iter().next() else {
            return Err(self.why_not_changed(tenant, id, &transaction).await);
        };
        use crate::entity::variant;
        let old_copies = transaction
            .find::<variant::Model>()
            .filter(variant::Model::ITEM_ID.eq(id))
            .all()
            .await?;
        transaction
            .delete::<variant::Model>()
            .filter(variant::Model::ITEM_ID.eq(id))
            .exec()
            .await?;
        self.enqueue_variants(&transaction, tenant, &after).await?;
        let change = Change::updated(snapshot(&before), snapshot(&after));
        let event = events::ItemContentReplaced(change);
        let actor = Actor::from(principal);
        self.outbox.record(&transaction, tenant, actor, events::item_subject(id), &event).await?;
        transaction.commit().await?;
        Ok((before, after, old_copies))
    }

    /// Ghi `content` vào `key`, kiểm trên đường đi; lỗi thì không để lại gì ở nơi lưu.
    async fn receive(
        &self,
        tenant: &TenantContext,
        key: &str,
        declared: Option<String>,
        content: ByteStream,
    ) -> Result<Received, Error> {
        let (checked, intake) =
            self.checked(declared.clone(), content, self.config.limits.max_bytes);
        self.store(tenant).put(key, checked).await?;
        let finished = self.finished(&intake, declared.as_deref());
        if finished.is_err() {
            self.discard(tenant, key).await;
        }
        finished
    }

    /// Đọc lại nội dung đã có ở `key` (tải thẳng, bước 40 P4) qua cùng bộ kiểm như khi tải qua
    /// máy chủ: loại thật, SVG chạy được, kích thước ảnh, cỡ, SHA-256. `None`: chưa có nội dung.
    /// Không xoá gì — bên gọi quyết.
    pub(crate) async fn inspect_stored(
        &self,
        tenant: &TenantContext,
        key: &str,
        declared: Option<String>,
        max: u64,
    ) -> Result<Option<Received>, Error> {
        use futures_util::TryStreamExt as _;
        let Some(file) = self.store(tenant).get(key).await? else {
            return Ok(None);
        };
        let (checked, intake) = self.checked(declared.clone(), file.content, max);
        checked.try_for_each(|_| std::future::ready(Ok(()))).await?;
        self.finished(&intake, declared.as_deref()).map(Some)
    }

    /// Luồng `content` qua bộ kiểm (đếm tới `max`, băm, giữ phần đầu, nhận loại, quét SVG), và
    /// trạng thái để đọc kết quả sau khi luồng chạy hết.
    fn checked(
        &self,
        declared: Option<String>,
        content: ByteStream,
        max: u64,
    ) -> (ByteStream, Arc<Mutex<Intake>>) {
        let limits = self.config.limits.clone();
        let intake = Arc::new(Mutex::new(Intake::default()));
        let state = intake.clone();
        let expected_type = declared;
        let checked: ByteStream = content
            .map(move |chunk| {
                let chunk = chunk?;
                let mut state = state.lock().map_err(|_| Error::internal("media intake lock"))?;
                state.size += chunk.len() as u64;
                if state.size > max {
                    return Err(too_large(max));
                }
                state.hasher.update(&chunk);
                let room = sniff::HEAD_BYTES.saturating_sub(state.head.len());
                state.head.extend_from_slice(&chunk[..chunk.len().min(room)]);
                if state.verdict.is_none() && state.head.len() >= sniff::SNIFF_BYTES {
                    // Đủ byte để nhận loại: khai sai thì dừng ngay, không nhận tiếp.
                    let verdict = verify(expected_type.as_deref(), &state.head, &limits)?;
                    state.verdict = Some(verdict);
                }
                // Chưa biết loại hay là SVG: quét cả file (loại khác thì thôi, khỏi tốn CPU).
                if state.verdict.as_deref().is_none_or(|verdict| verdict == SVG) {
                    state.markup.feed(&chunk);
                    if state.verdict.is_some() && state.markup.found {
                        return Err(active_svg());
                    }
                }
                Ok(chunk)
            })
            .boxed();
        (checked, intake)
    }

    /// Kết quả của bộ kiểm sau khi luồng chạy hết.
    fn finished(
        &self,
        intake: &Arc<Mutex<Intake>>,
        declared: Option<&str>,
    ) -> Result<Received, Error> {
        let mut state = intake.lock().map_err(|_| Error::internal("media intake lock"))?;
        let state = std::mem::take(&mut *state);
        finish(state, declared, &self.config.limits)
    }

    /// Xoá nội dung ở `key`; hỏng thì chỉ ghi log (job dọn mồ côi xoá sau).
    pub(crate) async fn discard(&self, tenant: &TenantContext, key: &str) {
        if let Err(error) = self.store(tenant).delete(key).await {
            tracing::warn!(key, error = %error, "cannot remove unused media content");
        }
    }
}

/// Kiểm phần còn lại sau khi nhận hết: file nhỏ hơn `SNIFF_BYTES` chưa được kiểm loại,
/// file rỗng, kích thước ảnh.
fn finish(state: Intake, declared: Option<&str>, limits: &Limits) -> Result<Received, Error> {
    if state.size == 0 {
        return Err(Error::validation(vec![FieldError::new(
            "content",
            "empty",
            "the body is empty; send the content of the file",
        )]));
    }
    let content_type = match state.verdict {
        Some(verdict) => verdict,
        None => verify(declared, &state.head, limits)?,
    };
    if content_type == SVG && state.markup.found {
        return Err(active_svg());
    }
    let (width, height) = if sniff::is_raster_image(&content_type) {
        let (width, height) = sniff::dimensions(&state.head).ok_or_else(|| {
            Error::new(
                ErrorKind::UnsupportedMediaType,
                "media.invalid_image",
                "The image could not be read: it is damaged, or not a `{type}` file.",
            )
            .with_param("type", &content_type)
        })?;
        (Some(width), Some(height))
    } else {
        (None, None)
    };
    Ok(Received {
        content_type,
        size: i64::try_from(state.size).map_err(Error::internal)?,
        sha256: state.hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect(),
        width,
        height,
    })
}

/// Loại client khai (header `Content-Type`), đã chuẩn hoá và đã kiểm là được phép —
/// trước khi đọc nội dung. `None`: không khai (hay `application/octet-stream`), máy chủ
/// tự nhận loại.
pub(crate) fn declared_type(raw: Option<&str>, limits: &Limits) -> Result<Option<String>, Error> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let declared = normalize_type(raw).ok_or_else(|| {
        Error::bad_request(
            "media.invalid_content_type",
            "The `Content-Type` header must be a media type like `image/png`.",
        )
    })?;
    if declared == "application/octet-stream" {
        return Ok(None);
    }
    let declared = sniff::canonical(&declared).to_owned();
    check_allowed(&declared, limits)?;
    Ok(Some(declared))
}

/// Loại cuối cùng của nội dung có phần đầu `head`: loại khai nếu khớp loại thật, hay loại
/// thật nếu không khai.
fn verify(declared: Option<&str>, head: &[u8], limits: &Limits) -> Result<String, Error> {
    let detected = sniff::detect(head);
    match (declared, detected) {
        (None, Some(detected)) => {
            check_allowed(detected, limits)?;
            Ok(detected.to_owned())
        }
        (None, None) => Err(Error::new(
            ErrorKind::UnsupportedMediaType,
            "media.unknown_type",
            "The type of the content could not be recognised. Send its media type in \
             `Content-Type`.",
        )),
        (Some(declared), Some(detected)) if sniff::compatible(declared, detected) => {
            Ok(declared.to_owned())
        }
        (Some(declared), None) if !sniff::has_signature(declared) => Ok(declared.to_owned()),
        (Some(declared), detected) => Err(Error::new(
            ErrorKind::UnsupportedMediaType,
            "media.content_mismatch",
            "The content is not a `{declared}` file (it looks like `{detected}`). Send the \
             real media type in `Content-Type`.",
        )
        .with_param("declared", declared)
        .with_param("detected", detected.unwrap_or("unknown"))),
    }
}

const SVG: &str = "image/svg+xml";

fn active_svg() -> Error {
    Error::new(
        ErrorKind::UnsupportedMediaType,
        "media.svg_active_content",
        "The SVG contains content that can run in a browser (`<script>`, `on…=` event \
         attributes, `javascript:` links or embedded HTML). Remove it and upload again.",
    )
}

fn check_allowed(content_type: &str, limits: &Limits) -> Result<(), Error> {
    if limits.allows(content_type) {
        return Ok(());
    }
    Err(Error::new(
        ErrorKind::UnsupportedMediaType,
        "media.type_not_allowed",
        "Media of type `{type}` cannot be uploaded here. Allowed types: {allowed}.",
    )
    .with_param("type", content_type)
    .with_param("allowed", limits.allowed_types.join(", ")))
}
