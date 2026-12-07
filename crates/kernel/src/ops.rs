//! Operations: reading the caller's trace context, `autoxide doctor`, `autoxide task`; the internal
//! module `kernel` (`builtin`) with the installed-module registry and per-user flags. Logs, the metrics
//! exporter and trace export are the binary's (`autoxide-host`).

pub(crate) mod alerts;
pub(crate) mod approvals;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod automation;
pub(crate) mod builtin;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod bulk;
pub(crate) mod can;
pub(crate) mod client_config;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod connections;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod custom_fields;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod doctor;
pub(crate) mod filter_parse;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod find;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod list_exports;
pub(crate) mod list_indexes;
pub(crate) mod module_catalog;
pub(crate) mod my_permissions;
pub(crate) mod navigation;
pub(crate) mod pins;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod reasons;
pub(crate) mod records;
pub(crate) mod request_log;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod resolve;
pub mod setup;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) mod shares;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod suggest;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod summary;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod tags;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod task;
pub mod telemetry;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod texts;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod usages;
pub(crate) mod user_flags;
pub(crate) mod views;
pub(crate) mod whats_new;
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod work;
pub(crate) mod work_states;

use crate::access::{Permission, Principal, Scope};

/// Whether `principal` holds `permission` across the whole tenant: a grant at depth `tenant` (every permission
/// that is not `scoped` is) or `subtree` at the root unit, no unit fence and no "selected records only" fence.
///
/// For the kernel's pages about another module's record (notes, activity, usages, tags): the resource registry
/// does not tell which unit a record belongs to, so a `scoped` permission held only at some units cannot be checked
/// against the record — it is refused rather than taken as "held somewhere".
// Vì sao không `require`: `require` qua khi người gọi giữ permission ở BẤT KỲ nút nào, nên nhân sự một nhánh đọc
// được ghi chú của bản ghi nhánh khác (rà core K4).
pub(crate) fn holds_tenant_wide(principal: &Principal, permission: &Permission) -> bool {
    let root = crate::tenancy::root_of(principal.tenant_id());
    principal.require(permission).is_ok()
        && principal.fence().is_none()
        && principal.grants(permission).iter().any(|grant| {
            // `subtree` ở nút gốc cũng phủ mọi nút của khách.
            grant.scope == Scope::Tenant || (grant.scope == Scope::Subtree && grant.org == root)
        })
}
