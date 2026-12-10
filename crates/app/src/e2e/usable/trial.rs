//! Module thử `trial` chỉ cho test e2e: góp vào các điểm mở rộng của kernel mà không module nào còn trong
//! binary dùng tới — sổ đối tượng (ghi chú trên bản ghi), sao cấu hình vào sandbox (`SandboxCopy`) và hộp việc
//! (`WorkSource`). Nhờ nó test vẫn phủ trọn các phần đó của kernel trên cả SQLite và Postgres.
//!
//! Bản ghi `trial.item` (tên + bản nháp) nằm trong bộ nhớ của test, không có bảng: phần cần kiểm là phần
//! của kernel (bảng nối sandbox, hộp việc), và phần đó ghi vào database.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{TenantContext, TenantId, TenantSetting};
use autoxide_kernel::unstable::resource::{Resource, ResourceResolver};
use autoxide_kernel::unstable::tenancy::sandbox::{CopyContext, SandboxCopy, copied, link_copy};
use autoxide_kernel::unstable::work::{Severity, WorkItem, WorkSource};
use uuid::Uuid;

/// Loại bản ghi của module thử.
pub(crate) const ITEM: &str = "trial.item";
/// Nguồn việc trong hộp việc: mỗi bản nháp chờ duyệt là một việc.
pub(crate) const WORK: &str = "trial.drafts";
const READ: Permission = Permission::new("trial.read", "See trial items.");
const WRITE: Permission = Permission::new("trial.write", "Change trial items.");
/// Cài đặt của khách (sao vào sandbox như mọi cài đặt không phải kết nối).
const GREETING: TenantSetting =
    TenantSetting::new("trial.greeting", "Greeting of the trial pages.");

/// Một bản ghi: `title` là bản đang dùng; `draft` là bản nháp chờ duyệt.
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
        Manifest::new(
            "trial",
            "Test-only module: one record kind using the kernel's extension points.",
        )
        .permissions([READ, WRITE])
        .tenant_settings([GREETING])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.resource_type(ITEM, Arc::new(Resolver(self.0.clone())))?;
        context.contribute::<dyn SandboxCopy>(Arc::new(Copy(self.0.clone())))?;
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
