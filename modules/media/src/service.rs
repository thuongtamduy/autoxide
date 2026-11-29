//! Service của thư viện media: MỌI logic nằm ở đây và ở các file theo tính năng — `library/`
//! (tải lên, loại thật, thư mục, nhãn), `images/` (ảnh thu nhỏ, alt), `jobs.rs` (dọn định kỳ).
//! Handler REST và tool MCP chỉ lấy dữ liệu vào rồi gọi service — hai đường cho cùng kết
//! quả, cùng permission (luật kiến trúc 8). Mỗi lệnh ghi đi cùng một event trong CÙNG
//! transaction (luật kiến trúc 3).
//!
//! Nội dung nằm ở nơi lưu chung (`Storage`, khoá `media/<id>/<version_id>`), thông tin nằm
//! trong `media_item`. Thứ tự ghi để không bao giờ có dòng trỏ tới nội dung không có:
//! ghi nội dung trước, rồi dòng; xoá dòng trước, rồi nội dung. Nội dung còn sót lại (xoá
//! hỏng, máy chủ tắt giữa chừng) do job dọn mồ côi xoá sau (`jobs.rs`).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Delivered, EventHandler, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::pagination::{Page, PageRequest, Pagination};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::storage::{Storage, StoredFile, TenantStorage};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::config::MediaConfig;
use crate::entity::item;
use crate::entity::{api_folder, folder, stored_folder};
use crate::events::{self, Change};
use crate::permissions::{MEDIA_PURGE, MEDIA_READ, MEDIA_WRITE};

/// Một item của thư viện.
pub(crate) type Item = item::Model;

/// Độ dài tối đa, theo ký tự.
pub(crate) const NAME_MAX_LENGTH: usize = 255;
pub(crate) const ALT_MAX_LENGTH: usize = 1000;
const TITLE_MAX_LENGTH: usize = 255;
const CAPTION_MAX_LENGTH: usize = 2000;
/// Số item trùng nội dung báo lại khi tải lên.
const DUPLICATES_SHOWN: u64 = 20;

/// Who may load the content without signing in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Visibility {
    /// Only users with `media.read`.
    Private,
    /// Anyone with the link, signed in or not (while the item is not in the trash).
    Public,
}

impl Visibility {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Visibility::Private => "private",
            Visibility::Public => "public",
        }
    }

    pub(crate) fn of(item: &Item) -> Visibility {
        if item.visibility == "public" { Visibility::Public } else { Visibility::Private }
    }
}

/// Item nằm ở thư mục nào khi lọc danh sách.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FolderFilter {
    /// Mọi thư mục.
    #[default]
    Any,
    /// Chỉ thư mục gốc.
    Root,
    /// Chỉ thư mục này (không gồm thư mục con).
    Id(Uuid),
}

// Sắp danh sách theo gì.
/// Field to sort the list by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ItemSort {
    /// Upload time (the default).
    #[default]
    CreatedAt,
    /// Name, ignoring case.
    Name,
    /// Size in bytes.
    Size,
}

impl ItemSort {
    // Thứ tự khi client không gửi `order`: thời gian mới nhất trước, tên / kích thước nhỏ trước.
    pub(crate) fn default_order(self) -> autoxide_kernel::pagination::Order {
        use autoxide_kernel::pagination::Order;
        match self {
            ItemSort::CreatedAt => Order::Desc,
            ItemSort::Name | ItemSort::Size => Order::Asc,
        }
    }
}

/// Bộ lọc của danh sách item.
#[derive(Debug, Clone, Default)]
pub(crate) struct ItemFilter {
    pub folder: FolderFilter,
    /// `image/png` hoặc `image/*`.
    pub content_type: Option<String>,
    pub visibility: Option<Visibility>,
    /// `true`: chỉ item trong thùng rác; `false` (mặc định): chỉ item ngoài thùng rác.
    pub trashed: bool,
    /// Tên chứa chuỗi này (không phân biệt hoa thường).
    pub search: Option<String>,
    /// Chỉ item mang nhãn này (không phân biệt hoa thường).
    pub tag: Option<String>,
    /// Chỉ item của nút này (bộ lọc `owner_org`).
    pub owner_org: Option<Uuid>,
    /// `true`: chỉ ảnh thiếu `alt` (ảnh, `alt` trống, không phải ảnh trang trí); `false`: mọi item
    /// còn lại.
    pub alt_missing: Option<bool>,
    pub sort: ItemSort,
}

/// Thay đổi thông tin một item; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct ItemChanges {
    pub name: Option<String>,
    pub alt: Option<String>,
    pub title: Option<String>,
    pub caption: Option<String>,
    /// Ảnh trang trí (`alt` trống có chủ ý).
    pub decorative: Option<bool>,
    /// `alt` viết từ gợi ý của AI (D-362).
    pub alt_ai_assisted: Option<bool>,
    /// `Some(None)`: chuyển về thư mục gốc.
    pub folder_id: Option<Option<Uuid>>,
    pub visibility: Option<Visibility>,
    /// Thay cả bộ nhãn.
    pub tags: Option<Vec<String>>,
}

/// Một item kèm nhãn, bản dịch `alt` và ảnh thu nhỏ của nó — những gì API trả về.
#[derive(Debug, Clone)]
pub(crate) struct ItemDetails {
    pub item: Item,
    pub tags: Vec<String>,
    /// `alt` theo ngôn ngữ (ngôn ngữ → alt), D-202.
    pub alts: std::collections::BTreeMap<String, String>,
    /// Ảnh thu nhỏ theo cỡ, hẹp trước.
    pub variants: Vec<crate::images::variants::VariantPair>,
}

// Service không giữ database: mỗi hàm nhận `tenant` và dùng database của khách đó (bước 33).
pub(crate) struct MediaService {
    pub(crate) storage: Arc<dyn Storage>,
    pub(crate) outbox: Outbox,
    pub(crate) jobs: JobQueue,
    /// Mô hình AI của module `ai` (bản "đã tắt" khi chưa cấu hình): gợi ý alt text (D-109).
    pub(crate) ai: Arc<dyn autoxide_kernel::ai::TextModel>,
    pub(crate) config: MediaConfig,
    /// Sổ đối tượng của kernel: tên người tải lên (`auth.user`) mà không biết module `auth`.
    pub(crate) resources: autoxide_kernel::resource::ResourceDirectory,
    /// Cấu hình theo khách của kernel (`media.alt_locales`); `None` (test dựng tay): chỉ dùng
    /// cấu hình của máy chủ.
    pub(crate) settings: Option<Arc<dyn autoxide_kernel::tenancy::TenantSettings>>,
    /// Lượt tải thẳng lên S3 (bước 40 P4), bảng `media_uploads`.
    pub(crate) uploads: autoxide_kernel::upload::DirectUploads,
    /// Chỗ giải mã ảnh (`AUTOXIDE_MEDIA_IMAGE_JOBS`): mỗi lần giải mã giữ một chỗ, để nhiều job
    /// ảnh lớn chạy cùng lúc không làm hết bộ nhớ.
    pub(crate) image_slots: Arc<tokio::sync::Semaphore>,
}

impl MediaService {
    pub(crate) fn new(
        storage: Arc<dyn Storage>,
        outbox: Outbox,
        jobs: JobQueue,
        ai: Arc<dyn autoxide_kernel::ai::TextModel>,
        config: MediaConfig,
    ) -> Self {
        let resources = autoxide_kernel::resource::ResourceDirectory::default();
        let uploads = autoxide_kernel::upload::DirectUploads::new("media");
        let image_slots = Arc::new(tokio::sync::Semaphore::new(config.image_jobs.max(1)));
        MediaService {
            storage,
            outbox,
            jobs,
            ai,
            config,
            resources,
            settings: None,
            uploads,
            image_slots,
        }
    }

    /// Chạy việc giải mã / đổi cỡ ảnh `work` trên thread cho việc chặn, khi có chỗ trống (xem
    /// [`image_slots`](Self::image_slots)).
    pub(crate) async fn decode_image<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Error> {
        // Giữ chỗ tới khi thread chặn xong (permit sống trong closure, nhả khi closure kết thúc).
        let permit = self.image_slots.clone().acquire_owned().await.map_err(Error::internal)?;
        tokio::task::spawn_blocking(move || {
            let result = work();
            drop(permit);
            result
        })
        .await
        .map_err(Error::internal)
    }

    /// Đọc cấu hình theo khách từ `settings` của kernel.
    pub(crate) fn with_settings(
        mut self,
        settings: Arc<dyn autoxide_kernel::tenancy::TenantSettings>,
    ) -> Self {
        self.settings = Some(settings);
        self
    }

    /// Ngôn ngữ dịch `alt` của khách `tenant`: `media.alt_locales` của khách, thiếu thì
    /// `AUTOXIDE_MEDIA_ALT_LOCALES`. Đọc qua cache của kernel.
    pub(crate) async fn alt_locales(&self, tenant: &TenantContext) -> Result<Vec<String>, Error> {
        let Some(settings) = &self.settings else {
            return Ok(self.config.alt_locales.clone());
        };
        let own = autoxide_kernel::tenancy::parsed_setting(
            settings.as_ref(),
            tenant,
            &crate::config::TENANT_ALT_LOCALES,
            crate::config::tenant_alt_locales,
        )
        .await?;
        Ok(own.unwrap_or_else(|| self.config.alt_locales.clone()))
    }

    /// Nơi lưu nội dung của khách `tenant`: khoá có tiền tố khách (`tenants/<id>/…`), khách mặc
    /// định không tiền tố nên khoá cũ vẫn đúng (D-259).
    pub(crate) fn store(&self, tenant: &TenantContext) -> TenantStorage {
        TenantStorage::new(self.storage.clone(), tenant)
    }

    /// Dùng sổ đối tượng của chương trình (tên người tải lên).
    pub(crate) fn with_resources(
        mut self,
        resources: autoxide_kernel::resource::ResourceDirectory,
    ) -> Self {
        self.resources = resources;
        self
    }

    /// Một trang item theo bộ lọc. Cần `media.read`.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &ItemFilter,
        page: &PageRequest,
    ) -> Result<Page<Item>, Error> {
        principal.require(&MEDIA_READ)?;
        // Theo nút (bước 34): chỉ item trong phạm vi `media.read`; `own` = item mình tải lên.
        let scope = principal.scope(&MEDIA_READ, Item::ORG_ID, Some(Item::UPLOADED_BY))?;
        let read = tenant.db().read();
        let mut select = read.find::<Item>().filter(scope);
        if let Some(org) = filter.owner_org {
            select = select.filter(Item::ORG_ID.eq(Some(org)));
        }
        select = if filter.trashed {
            select.filter(Item::TRASHED_AT.is_not_null())
        } else {
            select.filter(Item::TRASHED_AT.is_null())
        };
        select = match filter.folder {
            FolderFilter::Any => select,
            FolderFilter::Root => select.filter(Item::FOLDER_ID.eq(crate::entity::ROOT)),
            FolderFilter::Id(id) => select.filter(Item::FOLDER_ID.eq(id)),
        };
        if let Some(pattern) = &filter.content_type {
            select = match pattern.strip_suffix("/*") {
                Some(kind) => select.filter(Item::CONTENT_TYPE.starts_with(&format!("{kind}/"))),
                None => select.filter(Item::CONTENT_TYPE.eq(pattern.clone())),
            };
        }
        if let Some(visibility) = filter.visibility {
            select = select.filter(Item::VISIBILITY.eq(visibility.as_str().to_owned()));
        }
        if let Some(search) = filter.search.as_deref().filter(|search| !search.trim().is_empty()) {
            select = select.filter(Item::NAME_KEY.contains(&autoxide_kernel::search::fold(search)));
        }
        if let Some(missing) = filter.alt_missing {
            let condition = alt_missing();
            select = select.filter(if missing { condition } else { !condition });
        }
        if let Some(tag) = filter.tag.as_deref().filter(|tag| !tag.trim().is_empty()) {
            let Some(tag_id) = crate::library::tags::find_tag(&read, tag).await? else {
                // Không có nhãn đó: không item nào mang nó.
                let pagination =
                    Pagination::new(page.limit(), None).with_total(page.wants_total().then_some(0));
                return Ok(Page { data: Vec::new(), pagination });
            };
            select = select.filter(crate::library::tags::has_tag(&read, tag_id));
        }
        match filter.sort {
            ItemSort::CreatedAt => select.page(Item::ID, page).await,
            ItemSort::Name => {
                select
                    .page_by(Item::NAME_KEY, |row: &Item| row.name_key.clone(), Item::ID, page)
                    .await
            }
            ItemSort::Size => {
                select.page_by(Item::SIZE, |row: &Item| row.size, Item::ID, page).await
            }
        }
    }

    /// Kèm nhãn, bản dịch `alt` và ảnh thu nhỏ cho từng item (thêm ba, bốn câu query cho cả
    /// danh sách).
    pub(crate) async fn describe(
        &self,
        tenant: &TenantContext,
        items: Vec<Item>,
    ) -> Result<Vec<ItemDetails>, Error> {
        let read = tenant.db().read();
        let ids: Vec<Uuid> = items.iter().map(|item| item.id).collect();
        let mut tags = crate::library::tags::tags_of(&read, &ids).await?;
        let mut alts = crate::images::alts::alts_of(&read, &ids).await?;
        let mut variants = crate::images::variants::variants_of(&read, &items).await?;
        Ok(items
            .into_iter()
            .map(|item| ItemDetails {
                tags: tags.remove(&item.id).unwrap_or_default(),
                alts: alts.remove(&item.id).unwrap_or_default(),
                variants: crate::images::variants::pair(
                    variants.remove(&item.id).unwrap_or_default(),
                ),
                item,
            })
            .collect())
    }

    /// Như [`describe`](Self::describe), cho một item.
    pub(crate) async fn describe_one(
        &self,
        tenant: &TenantContext,
        item: Item,
    ) -> Result<ItemDetails, Error> {
        let details = self.describe(tenant, vec![item]).await?.into_iter().next();
        details.ok_or_else(|| Error::internal("describing a media item returned nothing"))
    }

    /// Item `id` (kể cả trong thùng rác). Cần `media.read`.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Item, Error> {
        principal.require(&MEDIA_READ)?;
        let item = tenant
            .db()
            .read()
            .find::<Item>()
            .filter(Item::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| item_not_found(id))?;
        self.check_item(tenant, principal, &item).await?;
        Ok(item)
    }

    /// `media.read` phủ item; không phủ → như không có item (404, không lộ item tồn tại).
    pub(crate) async fn check_item(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        item: &Item,
    ) -> Result<(), Error> {
        let read = tenant.db().read();
        match principal.require_at(&read, &MEDIA_READ, item_target(tenant, item)).await {
            Err(error) if error.code() == "org_out_of_scope" => Err(item_not_found(item.id)),
            other => other,
        }
    }

    /// Item `id` nếu người gọi được tải nội dung của nó: item công khai ngoài thùng rác thì
    /// ai cũng được (kể cả không đăng nhập); còn lại cần `media.read`. Không được thì báo
    /// như không có — không để lộ item riêng tư có tồn tại.
    pub(crate) async fn viewable(
        &self,
        tenant: &TenantContext,
        principal: Option<&Principal>,
        id: Uuid,
    ) -> Result<Item, Error> {
        let item = tenant
            .db()
            .read()
            .find::<Item>()
            .filter(Item::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| item_not_found(id))?;
        if Visibility::of(&item) == Visibility::Public && item.trashed_at.is_none() {
            return Ok(item);
        }
        // Item riêng tư: chỉ người có `media.read` phủ item (bước 34).
        match principal {
            Some(principal) if principal.has(&MEDIA_READ) => {
                self.check_item(tenant, principal, &item).await?;
                Ok(item)
            }
            _ => Err(item_not_found(id)),
        }
    }

    /// Nội dung hiện tại của `item`, cả file hoặc đoạn `range`.
    pub(crate) async fn read(
        &self,
        tenant: &TenantContext,
        item: &Item,
        range: Option<std::ops::Range<u64>>,
    ) -> Result<StoredFile, Error> {
        self.read_key(tenant, &item.storage_key(), range).await
    }

    /// Nội dung ở khoá `key` (của module, trong nơi lưu của khách `tenant`), cả file hoặc đoạn
    /// `range`.
    pub(crate) async fn read_key(
        &self,
        tenant: &TenantContext,
        key: &str,
        range: Option<std::ops::Range<u64>>,
    ) -> Result<StoredFile, Error> {
        let store = self.store(tenant);
        let stored = match range {
            None => store.get(key).await?,
            Some(range) => store.get_range(key, range).await?,
        };
        // Có dòng mà không có nội dung: nơi lưu bị đổi từ bên ngoài.
        stored.ok_or_else(|| {
            Error::internal(format!("media content `{key}` is missing from storage"))
        })
    }

    /// Đổi thông tin item `id`. Cần `media.write`; item trong thùng rác thì phải khôi phục
    /// trước. `expected`: phiên bản người gọi đã đọc (`If-Match`).
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: ItemChanges,
        expected: Option<Timestamp>,
    ) -> Result<Item, Error> {
        principal.require(&MEDIA_WRITE)?;
        let mut problems = Vec::new();
        let name = changes.name.as_deref().map(|name| check_name(name, &mut problems));
        for (field, value, max) in [
            ("alt", &changes.alt, ALT_MAX_LENGTH),
            ("title", &changes.title, TITLE_MAX_LENGTH),
            ("caption", &changes.caption, CAPTION_MAX_LENGTH),
        ] {
            check_length(field, value.as_deref(), max, &mut problems);
        }
        if let Some(Some(folder)) = changes.folder_id {
            self.check_folder_exists(tenant, folder, "folder_id", &mut problems).await?;
        }
        let tags = changes
            .tags
            .as_deref()
            .map(|tags| crate::library::tags::check_tags(tags, "tags", &mut problems));
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }

        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<Item>()
            .filter(Item::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| item_not_found(id))?;
        self.check_item(tenant, principal, &before).await?;
        principal
            .require_write_at(&transaction, &MEDIA_WRITE, item_target(tenant, &before))
            .await?;
        if before.trashed_at.is_some() {
            return Err(in_trash(id));
        }
        let mut row = before.clone();
        if let Some(name) = name {
            row.name_key = autoxide_kernel::search::fold(&name);
            row.name = name;
        }
        for (column, value) in [
            (&mut row.alt, changes.alt),
            (&mut row.title, changes.title),
            (&mut row.caption, changes.caption),
        ] {
            if let Some(value) = value {
                *column = value.trim().to_owned();
            }
        }
        if let Some(folder) = changes.folder_id {
            let folder = stored_folder(folder);
            if folder != before.folder_id && !touch_folder(&transaction, folder).await? {
                return Err(folder_gone("folder_id"));
            }
            row.folder_id = folder;
        }
        if let Some(decorative) = changes.decorative {
            row.decorative = decorative;
        }
        if let Some(assisted) = changes.alt_ai_assisted {
            row.alt_ai_assisted = assisted;
        }
        if let Some(visibility) = changes.visibility {
            row.visibility = visibility.as_str().to_owned();
        }
        row.updated_at = now();
        // Chỉ các cột thông tin: lệnh thay nội dung chạy cùng lúc không bị ghi đè.
        let mut update = transaction
            .update::<Item>()
            .set(Item::NAME, row.name.clone())
            .set(Item::NAME_KEY, row.name_key.clone())
            .set(Item::ALT, row.alt.clone())
            .set(Item::TITLE, row.title.clone())
            .set(Item::CAPTION, row.caption.clone())
            .set(Item::FOLDER_ID, row.folder_id)
            .set(Item::DECORATIVE, row.decorative)
            .set(Item::ALT_AI_ASSISTED, row.alt_ai_assisted)
            .set(Item::VISIBILITY, row.visibility.clone())
            .set(Item::UPDATED_AT, row.updated_at)
            .filter(Item::ID.eq(id))
            .filter(Item::TRASHED_AT.is_null());
        if let Some(expected) = expected {
            // Kiểm phiên bản ngay trong câu `UPDATE`: người khác vừa sửa thì 0 dòng (D-084).
            update = update.filter(Item::UPDATED_AT.eq(expected));
        }
        // Không dòng nào đổi (như `RecordNotUpdated` cũ): báo vì sao.
        let Some(after) = update.returning().await?.into_iter().next() else {
            return Err(self.why_not_changed(tenant, id, &transaction).await);
        };
        let tags_before = crate::library::tags::tags_of(&transaction, &[id])
            .await?
            .remove(&id)
            .unwrap_or_default();
        let tags_after = match &tags {
            Some(tags) => {
                crate::library::tags::set_item_tags(&transaction, tenant, id, tags).await?
            }
            None => tags_before.clone(),
        };
        let event = events::ItemUpdated(Change {
            before: Some(with_tags(snapshot(&before), &tags_before)),
            after: Some(with_tags(snapshot(&after), &tags_after)),
        });
        let actor = Actor::from(principal);
        self.outbox.record(&transaction, tenant, actor, events::item_subject(id), &event).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Chuyển item `id` vào thùng rác. Cần `media.write`. Item vẫn đọc được với
    /// `media.read`, link công khai thôi chạy; khôi phục được trong
    /// `AUTOXIDE_MEDIA_TRASH_DAYS` ngày.
    pub(crate) async fn trash(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Item, Error> {
        principal.require(&MEDIA_WRITE)?;
        self.set_trashed(tenant, principal, id, true).await
    }

    /// Lấy item `id` ra khỏi thùng rác. Cần `media.write`.
    pub(crate) async fn restore(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Item, Error> {
        principal.require(&MEDIA_WRITE)?;
        self.set_trashed(tenant, principal, id, false).await
    }

    async fn set_trashed(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        trash: bool,
    ) -> Result<Item, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<Item>()
            .filter(Item::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| item_not_found(id))?;
        self.check_item(tenant, principal, &before).await?;
        principal
            .require_write_at(&transaction, &MEDIA_WRITE, item_target(tenant, &before))
            .await?;
        let now = now();
        // Điều kiện trong câu `UPDATE`: hai request cùng lúc thì một bên nhận 409.
        let state = if trash { Item::TRASHED_AT.is_null() } else { Item::TRASHED_AT.is_not_null() };
        let changed = transaction
            .update::<Item>()
            .set(Item::TRASHED_AT, trash.then_some(now))
            .set(Item::UPDATED_AT, now)
            .filter(Item::ID.eq(id))
            .filter(state)
            .returning()
            .await?;
        // Không dòng nào đổi (như `RecordNotUpdated` cũ).
        let Some(after) = changed.into_iter().next() else {
            return Err(if trash { in_trash(id) } else { not_in_trash(id) });
        };
        let change = Change { before: Some(snapshot(&before)), after: Some(snapshot(&after)) };
        let actor = Actor::from(principal);
        let subject = events::item_subject(id);
        if trash {
            self.outbox
                .record(&transaction, tenant, actor, subject, &events::ItemTrashed(change))
                .await?;
        } else {
            self.outbox
                .record(&transaction, tenant, actor, subject, &events::ItemRestored(change))
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(media_item_id = %id, trashed = trash, "media item trash state changed");
        Ok(after)
    }

    /// Xoá hẳn item `id` đang trong thùng rác. Cần `media.purge`.
    pub(crate) async fn purge(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&MEDIA_PURGE)?;
        let item = tenant
            .db()
            .read()
            .find::<Item>()
            .filter(Item::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| item_not_found(id))?;
        self.check_item(tenant, principal, &item).await?;
        let read = tenant.db().read();
        principal.require_at(&read, &MEDIA_PURGE, item_target(tenant, &item)).await?;
        if item.trashed_at.is_none() {
            return Err(not_in_trash(id));
        }
        if !self.purge_item(tenant, Actor::from(principal), &item).await? {
            return Err(item_not_found(id));
        }
        Ok(())
    }

    /// Xoá dòng (kèm event) rồi nội dung của `item` nếu nó còn trong thùng rác. `false`:
    /// không còn gì để xoá (một request khác vừa xoá, hay vừa khôi phục).
    pub(crate) async fn purge_item(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        item: &Item,
    ) -> Result<bool, Error> {
        use crate::entity::{item_tag, variant};
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction
            .delete::<Item>()
            .filter(Item::ID.eq(item.id))
            .filter(Item::TRASHED_AT.is_not_null())
            .exec()
            .await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Ok(false);
        }
        transaction
            .delete::<item_tag::Model>()
            .filter(item_tag::Model::ITEM_ID.eq(item.id))
            .exec()
            .await?;
        crate::images::alts::delete_alts(&transaction, item.id).await?;
        let copies = transaction
            .find::<variant::Model>()
            .filter(variant::Model::ITEM_ID.eq(item.id))
            .all()
            .await?;
        transaction
            .delete::<variant::Model>()
            .filter(variant::Model::ITEM_ID.eq(item.id))
            .exec()
            .await?;
        let event = events::ItemPurged(Change { before: Some(snapshot(item)), after: None });
        self.outbox
            .record(&transaction, tenant, actor, events::item_subject(item.id), &event)
            .await?;
        transaction.commit().await?;
        let keys =
            std::iter::once(item.storage_key()).chain(copies.iter().map(|copy| copy.storage_key()));
        let store = self.store(tenant);
        for key in keys {
            if let Err(error) = store.delete(&key).await {
                // Job dọn mồ côi sẽ xoá sau.
                tracing::warn!(media_item_id = %item.id, error = %error, "media item purged but its content remains");
            }
        }
        tracing::info!(media_item_id = %item.id, "media item purged");
        metrics::counter!("media_items_purged_total").increment(1);
        Ok(true)
    }

    /// Item có cùng nội dung (SHA-256) với `item`, ngoài thùng rác, trừ chính nó.
    pub(crate) async fn duplicates(
        &self,
        tenant: &TenantContext,
        item: &Item,
    ) -> Result<Vec<Item>, Error> {
        // Đọc trên kết nối ghi như trước: item vừa tải lên, bản đọc có thể chưa thấy.
        let transaction = tenant.db().begin_write().await?;
        let rows = transaction
            .find::<Item>()
            .filter(Item::SHA256.eq(item.sha256.clone()))
            .filter(Item::ID.ne(item.id))
            .filter(Item::TRASHED_AT.is_null())
            .order_asc(Item::ID)
            .limit(DUPLICATES_SHOWN)
            .all()
            .await?;
        transaction.commit().await?;
        Ok(rows)
    }

    /// Lý do câu `UPDATE` có điều kiện không đổi dòng nào: item không còn, đang trong
    /// thùng rác, hay đã bị người khác sửa.
    pub(crate) async fn why_not_changed(
        &self,
        _tenant: &TenantContext,
        id: Uuid,
        transaction: &TenantTx,
    ) -> Error {
        match transaction.find::<Item>().filter(Item::ID.eq(id)).one().await {
            Ok(None) => item_not_found(id),
            Ok(Some(item)) if item.trashed_at.is_some() => in_trash(id),
            Ok(Some(_)) => autoxide_kernel::version::changed(),
            Err(error) => error,
        }
    }

    /// Thêm lỗi `field` nếu không có thư mục `id`.
    pub(crate) async fn check_folder_exists(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        field: &str,
        problems: &mut Vec<FieldError>,
    ) -> Result<(), Error> {
        let found = tenant
            .db()
            .read()
            .find::<folder::Model>()
            .filter(folder::Model::ID.eq(id))
            .one()
            .await?;
        if found.is_none() {
            problems.push(FieldError::new(field, "not_found", "no media folder has this id"));
        }
        Ok(())
    }
}

#[autoxide_kernel::async_trait]
impl PersonalData for MediaService {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export_of_user(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for MediaService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        unlink_deleted_user(event).await
    }
}

/// Phần dữ liệu cá nhân của `media` khi module đang tắt (chế độ nghỉ, bước 70 P9): cùng hàm với
/// lúc bật; chỉ cần database của khách, không cần service.
pub(crate) struct DormantPrivacy;

#[autoxide_kernel::async_trait]
impl PersonalData for DormantPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export_of_user(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for DormantPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        unlink_deleted_user(event).await
    }
}

/// Thông tin item của một người dùng đã tải lên, cho bản xuất dữ liệu cá nhân.
async fn export_of_user(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let items = tenant
        .db()
        .read()
        .find::<Item>()
        .filter(Item::UPLOADED_BY.eq(Some(user_id)))
        .order_asc(Item::ID)
        .all()
        .await?;
    Ok(Value::Array(
        items
            .iter()
            .map(|item| {
                json!({
                    "id": item.id,
                    "name": item.name,
                    "content_type": item.content_type,
                    "size": item.size,
                    "created_at": item.created_at,
                })
            })
            .collect(),
    ))
}

/// Tài khoản bị xoá: item người đó tải lên KHÔNG bị xoá — thư viện là của chung, không
/// của người tải (D-086) — chỉ bỏ liên kết tới người đó (`uploaded_by` thành `NULL`).
async fn unlink_deleted_user(event: &Delivered) -> Result<(), Error> {
    let Some(user_id) = deleted_user(event) else {
        return Ok(());
    };
    // Tài khoản thuộc một khách: chỉ item của khách đó (event mang ngữ cảnh khách).
    let tenant = &event.tenant;
    let transaction = tenant.db().begin_write().await?;
    let updated = transaction
        .update::<Item>()
        .set(Item::UPLOADED_BY, None)
        .filter(Item::UPLOADED_BY.eq(Some(user_id)))
        .exec()
        .await?;
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, items = updated, "media items of a deleted user unlinked");
    Ok(())
}

/// Đích kiểm quyền của item: nút sở hữu và người tải lên.
pub(crate) fn item_target(tenant: &TenantContext, item: &Item) -> OrgTarget {
    let org = item.org_id.map_or(root_of(tenant.id()), OrgId::from_uuid);
    OrgTarget::new(org, item.uploaded_by)
}

/// Khoá dòng thư mục `folder` tới hết `transaction` (`FOR UPDATE`, D-181), nên lệnh xoá thư mục chạy cùng lúc phải chờ rồi thấy item / thư mục con
/// mới (D-086). `false` nếu thư mục không còn. Thư mục gốc luôn có.
pub(crate) async fn touch_folder(transaction: &TenantTx, folder: Uuid) -> Result<bool, Error> {
    if folder == crate::entity::ROOT {
        return Ok(true);
    }
    let found = transaction
        .find::<folder::Model>()
        .for_update()
        .filter(folder::Model::ID.eq(folder))
        .one()
        .await?;
    Ok(found.is_some())
}

/// Kiểm tên (bỏ khoảng trắng hai đầu; 1 tới 255 ký tự; không `/`, `\` hay ký tự điều
/// khiển), thêm lỗi vào `problems`. Trả tên đã chuẩn hoá.
pub(crate) fn check_name(name: &str, problems: &mut Vec<FieldError>) -> String {
    let name = name.trim();
    let length = name.chars().count();
    let valid = (1..=NAME_MAX_LENGTH).contains(&length)
        && !name.chars().any(|c| c == '/' || c == '\\' || c.is_control());
    if !valid {
        problems.push(FieldError::new(
            "name",
            "invalid",
            "must be 1 to {name_max_length} characters, without `/`, `\\` or control characters",
        ).with_param("name_max_length", NAME_MAX_LENGTH));
    }
    name.to_owned()
}

fn check_length(field: &str, value: Option<&str>, max: usize, problems: &mut Vec<FieldError>) {
    if value.is_some_and(|value| value.trim().chars().count() > max) {
        problems.push(
            FieldError::new(field, "length", "must be at most {max} characters long")
                .with_param("max", max),
        );
    }
}

/// Đường dẫn tải nội dung của `item`, kèm phiên bản: đổi khi nội dung đổi, nên trình
/// duyệt và CDN giữ được lâu (D-086).
pub(crate) fn content_url(item: &Item) -> String {
    format!("/api/v1/media/{}/content?v={}", item.id, item.version_id)
}

/// `snapshot` kèm danh sách nhãn.
pub(crate) fn with_tags(mut snapshot: Value, tags: &[String]) -> Value {
    if let Some(object) = snapshot.as_object_mut() {
        object.insert("tags".to_owned(), json!(tags));
    }
    snapshot
}

/// Những gì audit cần biết về một item.
/// Điều kiện "ảnh thiếu `alt`": ảnh, `alt` (bản mặc định) trống, không đánh dấu trang trí. `alt`
/// lưu đã cắt khoảng trắng nên so với chuỗi rỗng là đủ.
pub(crate) fn alt_missing() -> Cond<Item> {
    Cond::all()
        .with(Item::CONTENT_TYPE.starts_with("image/"))
        .with(Item::ALT.eq(String::new()))
        .with(Item::DECORATIVE.eq(false))
}

pub(crate) fn snapshot(item: &Item) -> Value {
    json!({
        "name": item.name,
        "folder_id": api_folder(item.folder_id),
        "content_type": item.content_type,
        "size": item.size,
        "sha256": item.sha256,
        "width": item.width,
        "height": item.height,
        "alt": item.alt,
        "title": item.title,
        "caption": item.caption,
        "decorative": item.decorative,
        "alt_ai_assisted": item.alt_ai_assisted,
        "visibility": item.visibility,
        "version_id": item.version_id,
        "trashed_at": item.trashed_at,
    })
}

pub(crate) fn item_not_found(id: Uuid) -> Error {
    Error::not_found("media.item_not_found", "Media item `{id}` does not exist.")
        .with_param("id", id)
}

pub(crate) fn in_trash(id: Uuid) -> Error {
    Error::conflict("media.item_in_trash", "Media item `{id}` is in the trash. Restore it first.")
        .with_param("id", id)
}

fn not_in_trash(id: Uuid) -> Error {
    Error::conflict(
        "media.item_not_in_trash",
        "Media item `{id}` is not in the trash. Move it there first with `DELETE /api/v1/media/{id}`.",
    )
    .with_param("id", id)
}

/// Thư mục đích vừa bị xoá giữa lúc kiểm và lúc ghi.
pub(crate) fn folder_gone(field: &str) -> Error {
    Error::validation(vec![FieldError::new(field, "not_found", "no media folder has this id")])
}

/// Bây giờ, cắt tới micro giây để hai database trả cùng giá trị.
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Lỗi khi nội dung lớn hơn giới hạn.
pub(crate) fn too_large(max: u64) -> Error {
    Error::new(
        ErrorKind::PayloadTooLarge,
        "media.too_large",
        "The content is larger than {max} bytes, the most this server accepts for a media item.",
    )
    .with_param("max", max)
}

#[autoxide_kernel::async_trait]
impl crate::api::Media for MediaService {
    async fn ai_image(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<crate::api::AiImage>, Error> {
        self.ai_image_of(tenant, id).await
    }

    async fn uploaders(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Option<Uuid>)>, Error> {
        if ids.len() > crate::api::MAX_IDS {
            return Err(Error::internal(format!(
                "Media::uploaders takes at most {} ids, got {}",
                crate::api::MAX_IDS,
                ids.len()
            )));
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(Uuid, Option<Uuid>)> = tenant
            .db()
            .read()
            .find::<Item>()
            .filter(Item::ID.is_in(ids.to_vec()))
            .filter(Item::TRASHED_AT.is_null())
            .select((Item::ID, Item::UPLOADED_BY))
            .all()
            .await?;
        Ok(rows)
    }

    async fn find_many_in(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        locale: &str,
    ) -> Result<Vec<crate::api::MediaRef>, Error> {
        let mut found = self.find_many(tenant, ids).await?;
        // Ngôn ngữ không được khai thì không có bản dịch nào: giữ `alt` mặc định.
        let Ok(locale) = self.alt_locale(tenant, locale).await else {
            return Ok(found);
        };
        let ids: Vec<Uuid> = found.iter().map(|item| item.id).collect();
        let mut translated =
            crate::images::alts::alts_in(&tenant.db().read(), &ids, &locale).await?;
        for item in &mut found {
            if let Some(alt) = translated.remove(&item.id) {
                item.alt = alt;
            }
        }
        Ok(found)
    }

    async fn find_many(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<crate::api::MediaRef>, Error> {
        use crate::api::{MAX_IDS, MediaRef, MediaVisibility};

        if ids.len() > MAX_IDS {
            return Err(Error::internal(format!(
                "Media::find_many takes at most {MAX_IDS} ids, got {}",
                ids.len()
            )));
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let read = tenant.db().read();
        let rows = read
            .find::<Item>()
            .filter(Item::ID.is_in(ids.to_vec()))
            .filter(Item::TRASHED_AT.is_null())
            .all()
            .await?;
        let mut copies = crate::images::variants::variants_of(&read, &rows).await?;
        let mut found: std::collections::HashMap<Uuid, Item> =
            rows.into_iter().map(|item| (item.id, item)).collect();
        Ok(ids
            .iter()
            .filter_map(|id| found.remove(id))
            .map(|item| {
                let url = content_url(&item);
                let variants =
                    crate::images::variants::pair(copies.remove(&item.id).unwrap_or_default())
                        .into_iter()
                        .map(|copy| crate::api::MediaVariant {
                            url: format!("{url}&w={}", copy.main.width),
                            webp_url: copy
                                .webp
                                .map(|webp| format!("{url}&w={}&format=webp", webp.width)),
                            avif_url: copy
                                .avif
                                .map(|avif| format!("{url}&w={}&format=avif", avif.width)),
                            width: copy.main.width,
                            height: copy.main.height,
                        })
                        .collect();
                MediaRef {
                    id: item.id,
                    visibility: match Visibility::of(&item) {
                        Visibility::Public => MediaVisibility::Public,
                        Visibility::Private => MediaVisibility::Private,
                    },
                    url,
                    variants,
                    content_type: item.content_type,
                    width: item.width,
                    height: item.height,
                    alt: item.alt,
                    alt_ai_assisted: item.alt_ai_assisted,
                }
            })
            .collect())
    }
}
