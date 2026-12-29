//! Unit-level permissions: the early check (`Principal::may_attempt`) and the unit of a new record when its creator
//! does not name one (`Principal::default_unit`).

use super::{Permission, Principal, Scope, ScopedPermission, org_out_of_scope};
use crate::error::Error;
use crate::tenancy::{OrgId, OrgTree, TenantId, root_of};

impl Principal {
    /// The early check of a [`ScopedPermission`]: `Ok` if the caller holds it at some unit (and, for a sensitive
    /// one, re-confirmed recently); otherwise the error [`require`](Self::require) gives. NOT enough to touch a
    /// record: the service then checks the record's unit with [`require_at`](Self::require_at) /
    /// [`require_write_at`](Self::require_write_at) or filters with [`scope`](Self::scope).
    pub fn may_attempt(&self, permission: &ScopedPermission) -> Result<(), Error> {
        self.require(permission.as_ref())
    }

    /// Default node for a new record when the creator does not choose one and has no unit fence: the root node if
    /// they have `permission` for the whole tenant; the only node if all their grants are at one node; `None` when
    /// they work at several nodes (they must choose) or do not have `permission`. With a fence,
    /// [`default_unit`](Self::default_unit) intersects the grants with it.
    pub(crate) fn home_org<P: AsRef<Permission> + ?Sized>(
        &self,
        tenant: TenantId,
        permission: &P,
    ) -> Option<OrgId> {
        let permission = permission.as_ref();
        let grants = self.role_grants(permission);
        let first = grants.first()?;
        if grants.iter().any(|grant| grant.scope == Scope::Tenant) {
            return Some(root_of(tenant));
        }
        grants.iter().all(|grant| grant.org == first.org).then_some(first.org)
    }

    /// The unit of a new record when the creator does not name one: the tenant's root for a caller who holds
    /// `permission` across the tenant; the only unit when every grant is at one unit. For an API key bound to a unit
    /// (its [`fence`](Self::fence)) only the part of each grant inside the fence counts: the fence unit itself when
    /// a grant covers it (depth `tenant`, or `subtree` at or above it), otherwise the units of the grants inside it.
    /// A grant at depth `own` or `unit` above the fence is not counted (for a kind with an owner column `own` above the
    /// fence would still let the caller write their own record at the fence: name the unit then).
    /// `db` is read only for a fence (the organization tree); read the latest data (`read_latest()`).
    ///
    /// Errors: `permission_denied` without a grant; 403 `org_out_of_scope` when no unit is left (an API key for
    /// selected records only, for a kind it shares, or a fence that no grant reaches); 422 `org_required` (field
    /// `org_id`) when several units are left and the caller must choose. The write still checks the unit with
    /// [`require_write_at`](Self::require_write_at).
    pub async fn default_unit<D: crate::db::Executor, P: AsRef<Permission> + ?Sized>(
        &self,
        db: &D,
        permission: &P,
    ) -> Result<OrgId, Error> {
        let permission = permission.as_ref();
        let refused = match self.default_unit_alone(db, permission).await {
            Ok(unit) => return Ok(unit),
            Err(refused) => refused,
        };
        let Some(alone) = self.alone() else { return Err(refused) };
        Err(super::who_lacks(refused, alone.default_unit_alone(db, permission).await))
    }

    async fn default_unit_alone<D: crate::db::Executor>(
        &self,
        db: &D,
        permission: &Permission,
    ) -> Result<OrgId, Error> {
        let grants = self.role_grants(permission);
        if grants.is_empty() {
            return Err(self.refuse(permission));
        }
        let fence = self.fence();
        let nowhere =
            || org_out_of_scope(fence.unwrap_or_else(|| root_of(self.tenant)), permission);
        // Key chỉ-bản-ghi-đã-chọn với loại chia sẻ được: không nút nào mở cho bản ghi mới — cùng mã với khi nêu `org_id`.
        if self.fenced_out(permission) {
            return Err(nowhere());
        }
        let Some(fence) = fence else {
            return self.home_org(self.tenant, permission).ok_or_else(org_required);
        };
        // Có rào: chỉ phần giao của từng grant với nhánh rào. Grant phủ cả rào (toàn khách, hay `subtree` ở rào / trên
        // rào) cho chính nút rào, phủ mọi nút khác trong rào; grant nằm trong rào cho nút của nó; grant ngoài rào bị bỏ.
        // `own` / `unit` ở trên rào bị bỏ (đóng khi không chắc: với loại có cột chủ, `own` trên rào vẫn cho ghi bản ghi
        // của mình ở rào, nhưng hàm này không biết loại). Một câu tra tổ tiên của rào, thêm một câu cho mỗi grant còn lại.
        let db = &crate::db::Via::of(db);
        if grants.iter().any(|grant| grant.scope == Scope::Tenant) {
            return Ok(fence);
        }
        let above = OrgTree::ancestors(db, self.tenant, fence).await?;
        if grants.iter().any(|grant| grant.scope == Scope::Subtree && above.contains(&grant.org)) {
            return Ok(fence);
        }
        let mut units: Vec<OrgId> = Vec::new();
        for grant in &grants {
            if units.contains(&grant.org) {
                continue;
            }
            // Ở rào hay trên rào: chỉ chính nút rào là trong nhánh. Còn lại: tra xem có nằm dưới rào không.
            let inside = if above.contains(&grant.org) {
                grant.org == fence
            } else {
                super::branch::within(db, self.tenant, grant.org, &[fence]).await?
            };
            if inside {
                units.push(grant.org);
            }
        }
        match units.as_slice() {
            [] => Err(nowhere()),
            [only] => Ok(*only),
            _ => Err(org_required()),
        }
    }
}

/// 422 `org_required`: the caller works at several units, so the request must name the unit (`org_id`).
fn org_required() -> Error {
    Error::new(
        crate::error::ErrorKind::Validation,
        "org_required",
        "You work in several organization units: give `org_id` for the new record.",
    )
    .with_field(crate::error::FieldError::new(
        "org_id",
        "required",
        "is required: you work in several organization units",
    ))
}
