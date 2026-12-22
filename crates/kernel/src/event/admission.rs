//! Whether a tenant's plan lets a module receive an event.

use super::Subscription;
use crate::entitlement::{EntitlementsHandle, TenantAccess};
use crate::error::Error;
use crate::tenancy::TenantContext;

/// The plan of one tenant for one subscribing module; read once, and only when a subscription depends on it.
pub(super) struct PlanAdmission<'a> {
    entitlements: &'a EntitlementsHandle,
    module: &'static str,
    tenant: &'a TenantContext,
    known: Option<Allowed>,
}

#[derive(Clone, Copy)]
enum Allowed {
    Everything,
    /// The plan is read-only: only subscriptions marked with `Subscription::allowed_while_read_only`.
    ReadOnly,
    /// The plan does not include the module.
    Nothing,
}

impl<'a> PlanAdmission<'a> {
    pub(super) fn new(
        entitlements: &'a EntitlementsHandle,
        module: &'static str,
        tenant: &'a TenantContext,
    ) -> Self {
        PlanAdmission { entitlements, module, tenant, known: None }
    }

    /// Whether `subscription` of the module receives the event.
    pub(super) async fn admits(&mut self, subscription: &Subscription) -> Result<bool, Error> {
        // Xoá tài khoản, xoá chủ thể không tài khoản: không gói nào chặn được, nên không hỏi gói. Dữ liệu của
        // người đó trong bảng của module vẫn phải xoá, như khi module tắt (`Module::dormant`); event bị bỏ qua không giao
        // lại, tức là không bao giờ xoá.
        if matches!(
            subscription.event,
            crate::privacy::USER_DELETED | crate::privacy::SUBJECT_ERASED
        ) {
            return Ok(true);
        }
        let allowed = match self.known {
            Some(allowed) => allowed,
            None => *self.known.insert(self.read().await?),
        };
        Ok(match allowed {
            Allowed::Everything => true,
            Allowed::ReadOnly => subscription.while_read_only,
            Allowed::Nothing => false,
        })
    }

    async fn read(&self) -> Result<Allowed, Error> {
        if !self.entitlements.is_enforced()
            || self.entitlements.catalog().is_always_enabled(self.module)
        {
            return Ok(Allowed::Everything);
        }
        let plan = self.entitlements.snapshot(self.tenant.id()).await?;
        Ok(match (plan.has_module(self.module), plan.access) {
            (false, _) => Allowed::Nothing,
            (true, TenantAccess::ReadOnly) => Allowed::ReadOnly,
            (true, TenantAccess::Full) => Allowed::Everything,
        })
    }
}
