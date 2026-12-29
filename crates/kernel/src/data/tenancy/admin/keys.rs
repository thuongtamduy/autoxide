//! `autoxide keys init`: the key of a tenant, created while nobody erases the tenant.

use uuid::Uuid;

use super::TenantAdmin;
use super::provision::ReleaseOnDrop;
use crate::data::tenancy::lease::{self, ANY_STATUS, LEASE};
use crate::data::tenancy::{DEFAULT_TENANT, PlacementId, TenantId, errors};
use crate::error::Error;
use crate::security::keys::{KeyCheck, TenantKeyState, key_store_not_configured};

impl TenantAdmin {
    /// Creates the key of tenant `id` in the key store if missing and records it; never replaces a recorded key. Refused
    /// with `tenant_provisioning_busy` while the tenant is provisioned, erased or reseeded.
    pub async fn init_key(&self, id: TenantId) -> Result<KeyCheck, Error> {
        let keys = self.data_keys().ok_or_else(key_store_not_configured)?;
        let database = |placement| self.registry.placement_database(placement);
        // Khách nền tảng không bao giờ bị xoá, và ở chế độ một khách không có sổ khách.
        if id == DEFAULT_TENANT {
            return keys.init_tenant(self.registry.default_tenant().database(), id).await;
        }
        let row = self.latest(id.as_uuid()).await?;
        let at = database(PlacementId::from_uuid(row.placement_id)).await?;
        // Đã ghi nhận khoá: lần khởi tạo chỉ kiểm, không ghi gì.
        if keys.tenant_key_state(&at, id).await? != TenantKeyState::None {
            return keys.init_tenant(&at, id).await;
        }
        // Giữ khách trong lúc tạo: lần xoá hẳn xoá dòng khoá rồi mới huỷ khoá, khoá ghi vào giữa hai việc đó sẽ bị huỷ mà dòng
        // của nó còn lại.
        let holder = Uuid::now_v7();
        let guard = ReleaseOnDrop::new(self.control(), id.as_uuid(), holder);
        let made = async {
            let control = self.control().write();
            if !lease::take(control, id.as_uuid(), holder, &ANY_STATUS).await? {
                return Err(errors::tenant_provisioning_busy());
            }
            // Khách vừa dời xong trước khi bị giữ thì khoá thuộc về chỗ mới.
            let row = self.latest(id.as_uuid()).await?;
            let at = database(PlacementId::from_uuid(row.placement_id)).await?;
            tokio::time::timeout(LEASE / 2, keys.init_tenant(&at, id))
                .await
                .unwrap_or_else(|_| Err(errors::tenant_provisioning_lost()))
        }
        .await;
        guard.release().await;
        made
    }
}
