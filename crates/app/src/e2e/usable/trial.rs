//! Module thử `trial` chỉ cho test e2e: góp vào các điểm mở rộng của kernel mà không module nào còn trong
//! binary dùng tới — trường tuỳ biến (`custom_field_targets`), sổ đối tượng (ghi chú trên bản ghi), sao cấu
//! hình vào sandbox (`SandboxCopy`), đẩy bản ghi từ sandbox về khách thật (`promotable`), mở bản ghi theo mã
//! (`CodeResolver`), thao tác hàng loạt (`BulkAction`), xuất danh sách (`ExportSource`) và hộp việc
//! (`WorkSource`). Nhờ nó test vẫn phủ trọn các phần đó của kernel trên cả SQLite và Postgres.
//!
//! Bản ghi `trial.item` (tên + bản nháp) nằm trong bộ nhớ của test, không có bảng: phần cần kiểm là phần
//! của kernel (bảng nối sandbox, dấu vân tay lần đẩy, kết quả từng mục, event), và phần đó ghi vào database.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::bulk::{BulkAction, BulkInfo, BulkOutcome};
use autoxide_kernel::unstable::custom_fields::CustomFieldTarget;
use autoxide_kernel::unstable::find::Found;
use autoxide_kernel::unstable::list_exports::{ExportInfo, ExportPage, ExportQuery, ExportSource};
use autoxide_kernel::unstable::resolve::CodeResolver;
use autoxide_kernel::unstable::resource::{Resource, ResourceResolver};
use autoxide_kernel::unstable::tenancy::sandbox::{
    CopyContext, Promotable, PromoteApply, PromoteRequest, Promoted, SandboxCopy, copied,
    link_copy, promote_record_not_found,
};
use autoxide_kernel::unstable::work::{Severity, WorkItem, WorkSource};
use uuid::Uuid;

/// Loại bản ghi của module thử.
pub(crate) const ITEM: &str = "trial.item";
/// Danh sách (như `x-autoxide-list`) mà thao tác hàng loạt và bản xuất dùng.
pub(crate) const LIST: &str = "trial.list_items";
/// Nguồn việc trong hộp việc: mỗi bản nháp chờ duyệt là một việc.
pub(crate) const WORK: &str = "trial.drafts";
const READ: Permission = Permission::new("trial.read", "See trial items.");
const WRITE: Permission = Permission::new("trial.write", "Change trial items.");

/// Một bản ghi: `title` là bản đang dùng; `draft` là bản nháp chờ duyệt (bản đẩy từ sandbox về).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub(crate) id: Uuid,
    pub(crate) title: String,
    /// Đang dùng (`true`) hay chỉ là bản nháp mới (`false`).
    pub(crate) live: bool,
    pub(crate) draft: Option<String>,
}

/// Kho trong bộ nhớ, theo khách. Test giữ một `Arc` để gieo và đọc bản ghi.
#[derive(Default)]
pub(crate) struct Store(Mutex<HashMap<TenantId, Vec<Item>>>);

impl Store {
    /// Thêm bản ghi đang dùng `title` ở khách `tenant`; trả ID.
    pub(crate) fn add(&self, tenant: TenantId, title: &str) -> Uuid {
        let item = Item { id: Uuid::now_v7(), title: title.to_owned(), live: true, draft: None };
        let id = item.id;
        self.0.lock().unwrap().entry(tenant).or_default().push(item);
        id
    }

    /// Bản ghi `id` của khách `tenant`.
    pub(crate) fn get(&self, tenant: TenantId, id: Uuid) -> Option<Item> {
        self.items(tenant).into_iter().find(|item| item.id == id)
    }

    /// Mọi bản ghi của khách `tenant`.
    pub(crate) fn items(&self, tenant: TenantId) -> Vec<Item> {
        self.0.lock().unwrap().get(&tenant).cloned().unwrap_or_default()
    }

    /// Đổi tên bản ghi `id` (như người thử sửa trong sandbox).
    pub(crate) fn rename(&self, tenant: TenantId, id: Uuid, title: &str) {
        let mut all = self.0.lock().unwrap();
        let item = all.entry(tenant).or_default().iter_mut().find(|item| item.id == id).unwrap();
        item.title = title.to_owned();
    }

    /// Đặt bản nháp chờ duyệt của bản ghi `id`.
    pub(crate) fn set_draft(&self, tenant: TenantId, id: Uuid, draft: &str) {
        self.update(tenant, id, |item| item.draft = Some(draft.to_owned()));
    }

    fn update(&self, tenant: TenantId, id: Uuid, change: impl FnOnce(&mut Item)) {
        let mut all = self.0.lock().unwrap();
        if let Some(item) = all.entry(tenant).or_default().iter_mut().find(|item| item.id == id) {
            change(item);
        }
    }

    fn insert(&self, tenant: TenantId, item: Item) {
        self.0.lock().unwrap().entry(tenant).or_default().push(item);
    }
}

/// Module `trial` dùng chung kho `store` với test.
pub(crate) fn module(store: Arc<Store>) -> impl Module {
    Trial(store)
}

struct Trial(Arc<Store>);

impl Module for Trial {
    fn manifest(&self) -> Manifest {
        let apply: Arc<dyn PromoteApply> = Arc::new(Apply(self.0.clone()));
        Manifest::new(
            "trial",
            "Test-only module: one record kind using the kernel's extension points.",
        )
        .permissions([READ, WRITE])
        .unstable(|unstable| {
            unstable
                .custom_field_targets([CustomFieldTarget::new(ITEM, READ, WRITE)])
                .promotable([Promotable::new(ITEM, "A trial item, pushed as a draft.", apply)])
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.resource_type(ITEM, Arc::new(Resolver(self.0.clone())))?;
        context.contribute::<dyn SandboxCopy>(Arc::new(Copy(self.0.clone())))?;
        context.contribute::<dyn CodeResolver>(Arc::new(Codes(self.0.clone())))?;
        context.contribute::<dyn BulkAction>(Arc::new(Archive(self.0.clone())))?;
        context.contribute::<dyn ExportSource>(Arc::new(Export(self.0.clone())))?;
        context.contribute::<dyn WorkSource>(Arc::new(Drafts(self.0.clone())))
    }
}

struct Resolver(Arc<Store>);

#[autoxide_kernel::async_trait]
impl ResourceResolver for Resolver {
    async fn resolve(&self, tenant: &TenantContext, id: &str) -> Result<Option<Resource>, Error> {
        let Ok(id) = id.parse::<Uuid>() else { return Ok(None) };
        Ok(self.0.get(tenant.id(), id).map(|item| Resource::new(item.title)))
    }
}

/// Sao bản ghi đang dùng của khách gốc vào sandbox (ID mới, nối bằng `link_copy`); chạy lại không sao hai lần.
struct Copy(Arc<Store>);

#[autoxide_kernel::async_trait]
impl SandboxCopy for Copy {
    async fn copy(&self, context: &CopyContext<'_>) -> Result<u64, Error> {
        let mut count = 0;
        for item in self.0.items(context.source.id()).into_iter().filter(|item| item.live) {
            if copied(context.sandbox, ITEM, item.id).await?.is_some() {
                continue;
            }
            let copy = Item { id: Uuid::now_v7(), ..item.clone() };
            let copy_id = copy.id;
            self.0.insert(context.sandbox.id(), copy);
            link_copy(context.sandbox, ITEM, copy_id, item.id).await?;
            count += 1;
        }
        Ok(count)
    }
}

/// Đẩy một bản ghi về khách thật, luôn thành bản nháp: tên trùng bản ghi khác → `Conflict`; cùng nội dung lần
/// trước → `Unchanged`; có bản ghi đích → sửa bản nháp của nó; không có → tạo bản nháp mới.
struct Apply(Arc<Store>);

#[autoxide_kernel::async_trait]
impl PromoteApply for Apply {
    async fn promote(
        &self,
        request: &PromoteRequest<'_>,
        previous: Option<&str>,
    ) -> Result<(Promoted, Option<String>), Error> {
        request.principal.require(&WRITE)?;
        let item = self
            .0
            .get(request.sandbox.id(), request.id)
            .ok_or_else(|| promote_record_not_found(ITEM, request.id))?;
        let fingerprint = item.title.clone();
        let target = request.target.id();
        let existing = request.existing.filter(|id| self.0.get(target, *id).is_some());
        if let (Some(existing), Some(previous)) = (existing, previous)
            && previous == fingerprint
        {
            return Ok((Promoted::Unchanged(existing), None));
        }
        let clash = self
            .0
            .items(target)
            .into_iter()
            .any(|other| Some(other.id) != existing && other.title == item.title);
        if clash {
            let conflict = Promoted::Conflict {
                field: "title".to_owned(),
                message: "another item already has this title".to_owned(),
            };
            return Ok((conflict, None));
        }
        let promoted = match existing {
            Some(id) => {
                self.0.update(target, id, |row| row.draft = Some(item.title.clone()));
                Promoted::UpdatedDraft(id)
            }
            None => {
                let draft = Item {
                    id: Uuid::now_v7(),
                    title: item.title.clone(),
                    live: false,
                    draft: Some(item.title.clone()),
                };
                let id = draft.id;
                self.0.insert(target, draft);
                Promoted::CreatedDraft(id)
            }
        };
        Ok((promoted, Some(fingerprint)))
    }
}

/// Mã của bản ghi là tên của nó.
struct Codes(Arc<Store>);

#[autoxide_kernel::async_trait]
impl CodeResolver for Codes {
    fn kind(&self) -> &'static str {
        ITEM
    }

    fn permission(&self) -> Permission {
        READ
    }

    async fn resolve(
        &self,
        tenant: &TenantContext,
        _: &Principal,
        code: &str,
    ) -> Result<Option<Found>, Error> {
        let found = self.0.items(tenant.id()).into_iter().find(|item| item.title == code);
        Ok(found.map(|item| Found::new(item.id.to_string(), item.title, ITEM)))
    }
}

/// Thao tác hàng loạt `archive`: thôi dùng bản ghi; bản ghi đã thôi dùng thì bỏ qua.
struct Archive(Arc<Store>);

#[autoxide_kernel::async_trait]
impl BulkAction for Archive {
    fn info(&self) -> BulkInfo {
        BulkInfo::new(LIST, "archive", "Archive trial items")
    }

    fn permission(&self) -> Permission {
        WRITE
    }

    async fn apply(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: &str,
    ) -> Result<BulkOutcome, Error> {
        principal.require(&WRITE)?;
        let Ok(id) = id.parse::<Uuid>() else { return Ok(BulkOutcome::Skipped("not_found")) };
        let mut was_live = false;
        self.0.update(tenant.id(), id, |item| {
            was_live = item.live;
            item.live = false;
        });
        Ok(if was_live { BulkOutcome::Done } else { BulkOutcome::Skipped("already_archived") })
    }
}

/// Xuất danh sách bản ghi: cột `id`, `title`, một trang.
struct Export(Arc<Store>);

#[autoxide_kernel::async_trait]
impl ExportSource for Export {
    fn info(&self) -> ExportInfo {
        ExportInfo::new(LIST, "trial-items", vec!["id", "title"])
    }

    fn permission(&self) -> Permission {
        READ
    }

    async fn page(
        &self,
        tenant: &TenantContext,
        _: &Principal,
        _: &ExportQuery,
        _: Option<String>,
    ) -> Result<ExportPage, Error> {
        let rows: Vec<serde_json::Value> = self
            .0
            .items(tenant.id())
            .into_iter()
            .map(|item| serde_json::json!({"id": item.id, "title": item.title}))
            .collect();
        ExportPage::from_json(&rows, &["id", "title"], None)
    }
}

/// Hộp việc: mỗi bản nháp chờ duyệt là một việc.
struct Drafts(Arc<Store>);

impl Drafts {
    fn drafts(&self, tenant: &TenantContext) -> Vec<Item> {
        self.0.items(tenant.id()).into_iter().filter(|item| item.draft.is_some()).collect()
    }
}

#[autoxide_kernel::async_trait]
impl WorkSource for Drafts {
    fn id(&self) -> &'static str {
        WORK
    }

    fn permission(&self) -> Permission {
        READ
    }

    async fn count(
        &self,
        tenant: &TenantContext,
        _: &Principal,
        _: OrgTarget,
    ) -> Result<u64, Error> {
        Ok(u64::try_from(self.drafts(tenant).len()).unwrap_or(u64::MAX))
    }

    async fn items(
        &self,
        tenant: &TenantContext,
        _: &Principal,
        _: OrgTarget,
        limit: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        let drafts = self.drafts(tenant).into_iter().take(usize::from(limit));
        Ok(drafts
            .map(|item| {
                let title = "Review the draft {title}";
                WorkItem::new(item.id.to_string(), Severity::Attention, title, ITEM)
                    .param("title", item.title)
            })
            .collect())
    }
}
