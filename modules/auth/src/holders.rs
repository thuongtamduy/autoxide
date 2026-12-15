//! Bản cài `PermissionHolders` của kernel mà module công bố: ai giữ một permission ở một nút. Luật ở
//! `role::service::holders`; ở đây chỉ ghép rào quyền của khách.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::{Holder, HolderQuery, PermissionHolders};

use crate::guardrail::GuardrailService;
use crate::role::RoleService;

pub(crate) struct Holders {
    pub roles: Arc<RoleService>,
    /// Rào quyền tối đa khách cấp trên đặt: permission ngoài rào không ai giữ.
    pub guardrails: Arc<GuardrailService>,
}

#[autoxide_kernel::async_trait]
impl PermissionHolders for Holders {
    async fn holders(
        &self,
        tenant: &TenantContext,
        query: &HolderQuery,
        page: &PageRequest,
    ) -> Result<Page<Holder>, Error> {
        let allowed = self.guardrails.allowed(tenant.id()).await?;
        crate::role::holders(tenant, self.roles.catalog(), allowed.as_deref(), query, page).await
    }
}
