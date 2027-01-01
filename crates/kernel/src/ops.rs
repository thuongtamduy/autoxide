//! Operations: reading the caller's trace context, `autoxide doctor`, `autoxide task`; the internal
//! module `kernel` (`builtin`) with the installed-module registry and per-user flags. Logs, the metrics
//! exporter and trace export are the binary's (`autoxide-host`).

pub(crate) mod alerts;
pub(crate) mod approvals;
pub(crate) mod builtin;
pub(crate) mod bulk;
pub(crate) mod can;
pub(crate) mod client_config;
pub mod connections;
pub mod doctor;
pub(crate) mod exports;
pub mod figures;
pub mod find;
pub(crate) mod flags;
pub(crate) mod imports;
pub(crate) mod module_catalog;
pub(crate) mod my_permissions;
pub(crate) mod navigation;
pub(crate) mod records;
pub(crate) mod request_log;
pub(crate) mod shares;
pub(crate) mod sources;
pub mod task;
pub mod telemetry;
pub(crate) mod user_flags;
pub mod work;

use crate::access::{Permission, Principal, Scope};

/// Whether `principal` holds `permission` across the whole tenant: a grant at depth `tenant` (every permission
/// that is not `scoped` is) or `subtree` at the root unit, no unit fence and, for a permission shares can give, no
/// "selected records only" fence.
///
/// For the kernel's pages about another module's record (notes, activity, usages, tags): the resource registry
/// does not tell which unit a record belongs to, so a `scoped` permission held only at some units cannot be checked
/// against the record — it is refused rather than taken as "held somewhere".
// Vì sao không `require`: `require` qua khi người gọi giữ permission ở BẤT KỲ nút nào, nên nhân sự một nhánh đọc
// được hoạt động của bản ghi nhánh khác.
pub(crate) fn holds_tenant_wide(principal: &Principal, permission: &Permission) -> bool {
    let root = crate::tenancy::root_of(principal.tenant_id());
    principal.require(permission).is_ok()
        && principal.fence().is_none()
        && principal.grants(permission).iter().any(|grant| {
            // `subtree` ở nút gốc cũng phủ mọi nút của khách.
            grant.scope == Scope::Tenant || (grant.scope == Scope::Subtree && grant.org == root)
        })
}
