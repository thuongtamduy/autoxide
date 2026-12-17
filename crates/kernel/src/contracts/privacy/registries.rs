//! The registries the kernel fills at start and the account-management and privacy modules read: every module's
//! [`PersonalData`] part (gathered with [`PersonalDataExport::export`]) and every module's retention periods
//! ([`RetentionCatalog`]). Experimental tier (`autoxide_kernel::unstable::privacy`).

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use serde_json::Value;
use uuid::Uuid;

use super::{PersonalData, RetentionPolicy};
use crate::error::Error;
use crate::tenancy::TenantContext;

/// Part of a module: (module name, exporter, the module is turned off — dormant mode).
type Exporter = (&'static str, Arc<dyn PersonalData>, bool);

/// Registry of the registered [`PersonalData`] exporters, shared by all modules. Cloning is cheap: every
/// clone sees the same registry, including registrations made after the clone.
#[derive(Clone, Default)]
pub struct PersonalDataExport {
    // Ghi chỉ lúc khởi động; đọc mỗi lần xuất. `RwLock` của thư viện chuẩn: không bao
    // giờ giữ khoá qua một `await` (chép danh sách ra rồi mới gọi).
    exporters: Arc<RwLock<Vec<Exporter>>>,
    /// Set by [`release`](Self::release): an export after it would silently miss every module's part.
    released: Arc<std::sync::atomic::AtomicBool>,
}

impl PersonalDataExport {
    /// Drops every registered part (the module registry does this when it is dropped): a module's service may
    /// both hold this registry and be held by it, so without this the two keep each other alive after the
    /// program is dropped. An export after this fails instead of returning an incomplete result.
    pub(crate) fn release(&self) {
        self.released.store(true, std::sync::atomic::Ordering::Release);
        self.exporters.write().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    }

    /// Registers the part for module `module`. Modules use
    /// `context.contribute::<dyn PersonalData>(…)`; calling this function
    /// directly is for tests only.
    pub fn register(
        &self,
        module: &'static str,
        exporter: Arc<dyn PersonalData>,
    ) -> Result<(), Error> {
        self.insert(module, exporter, false)
    }

    /// Registers the part of module `module`, which is turned off (dormant mode): it is asked only for tenants whose database has the module's tables.
    pub(crate) fn register_dormant(
        &self,
        module: &'static str,
        exporter: Arc<dyn PersonalData>,
    ) -> Result<(), Error> {
        self.insert(module, exporter, true)
    }

    fn insert(
        &self,
        module: &'static str,
        exporter: Arc<dyn PersonalData>,
        dormant: bool,
    ) -> Result<(), Error> {
        let mut exporters = self.exporters.write().map_err(|_| poisoned())?;
        if exporters.iter().any(|(name, _, _)| *name == module) {
            return Err(Error::internal(format!(
                "module `{module}` registers personal data twice; register it once"
            )));
        }
        exporters.push((module, exporter, dormant));
        Ok(())
    }

    /// Names of the modules that registered a part (turned-off modules included), in registration order.
    // Cho test của chương trình (crate `autoxide` kiểm mọi module có phần "nghỉ"); không thuộc hợp đồng.
    #[doc(hidden)]
    pub fn modules(&self) -> Result<Vec<&'static str>, Error> {
        let exporters = self.exporters.read().map_err(|_| poisoned())?;
        Ok(exporters.iter().map(|(name, _, _)| *name).collect())
    }

    /// Data of user `user_id` of tenant `tenant` from every registered module, keyed by module
    /// name.
    pub async fn export(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<BTreeMap<&'static str, Value>, Error> {
        let exporters = self.exporters.read().map_err(|_| poisoned())?.clone();
        // Sổ đã dọn (chương trình đã bị bỏ): bản xuất thiếu phần của module là sai, nên báo lỗi thay vì trả thiếu.
        if self.released.load(std::sync::atomic::Ordering::Acquire) {
            return Err(crate::module::stopped());
        }
        let mut data = BTreeMap::new();
        for (module, exporter, dormant) in exporters {
            // Module đang tắt mà database của khách chưa từng có bảng của nó: không có dữ liệu.
            if dormant && !crate::module::installed(module, tenant).await? {
                continue;
            }
            data.insert(module, exporter.export(tenant, user_id).await?);
        }
        Ok(data)
    }
}

fn poisoned() -> Error {
    Error::internal("the personal data registry is unusable after a panic")
}

/// Registry of every module's retention periods (gathered once at startup, after `configure`). Cheap to clone.
#[derive(Clone, Debug, Default)]
pub struct RetentionCatalog(Arc<Vec<(&'static str, RetentionPolicy)>>);

impl RetentionCatalog {
    /// Registry from (module name, period); built by the kernel, built by hand in tests.
    pub fn new(policies: Vec<(&'static str, RetentionPolicy)>) -> Self {
        RetentionCatalog(Arc::new(policies))
    }

    /// Every entry, in module registration order.
    pub fn all(&self) -> &[(&'static str, RetentionPolicy)] {
        &self.0
    }
}
