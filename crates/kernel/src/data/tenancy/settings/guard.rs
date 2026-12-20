//! Checks of a per-tenant setting that need the tenant's own data ([`SettingGuard`]): a value that is well formed
//! but unsafe for THIS tenant now, e.g. "sign in only through single sign-on" while no account can still sign in
//! another way. Kept out of `system.rs` by responsibility.

use crate::error::Error;
use crate::tenancy::TenantContext;

/// A check a module runs before one of its per-tenant settings is saved, with the tenant's data at hand. Register it
/// in `start` with [`SettingSystem::guard`](super::SettingSystem::guard).
///
/// Contract:
///
/// - It runs on every change of the setting through the kernel (REST `PUT` / `DELETE /api/v1/kernel/settings/{name}`,
///   the platform staff routes, the MCP tools), after the value passed the setting's own checker and the caller's
///   permission and re-confirmation checks, inside the write transaction that saves it, after the tenant's settings
///   lock (two saves of guarded settings of one tenant run one after the other).
/// - `value` is the value about to be stored, `None` when it is being removed (back to the server-wide
///   configuration). `transaction` reads the tenant's latest committed data, the module's own tables only.
/// - Return `Err` to refuse; the error reaches the caller unchanged, so use a code of the module (`<module>.…`, with
///   its translation): usually 422 [`Error::validation`] on field `value`, or 409 when the tenant's data must change
///   first. Nothing is stored then.
/// - Keep it short: no network call, no password hashing (it holds the tenant's write transaction).
/// - It only reads, and takes no lock: above all no lock on the unit tree
///   ([`OrgTree::lock`](crate::tenancy::OrgTree::lock), or a permission check at a unit such as `require_write_at`,
///   which locks the tree's rows). The tree comes BEFORE the settings lock (a unit move locks the tree, then the
///   settings); taking it after would deadlock on Postgres.
/// - It does not see changes made another way (a module's own tables changing later): the module also checks there,
///   e.g. refuses to remove the last account the setting needs. That opposite check, in its own write transaction,
///   takes the tree locks it needs (permission checks at a unit) first, then
///   [`SettingSystem::lock`](super::SettingSystem::lock), then reads the setting — so a save of the setting and the
///   opposite change cannot both pass at the same moment.
/// - Copying a tenant's settings into a new sandbox does not run it: the values passed it in the source tenant. A
///   module whose check depends on data it does not copy into the sandbox fixes the copied value in its own sandbox
///   copy step ([`SandboxCopy`](crate::data::tenancy::sandbox::SandboxCopy)).
//
// `#[async_trait]`: hàm `async` gọi qua `dyn Trait`.
#[async_trait::async_trait]
pub trait SettingGuard: Send + Sync {
    /// `Ok` when `tenant` may store `value` (`None`: remove the setting) now.
    async fn check(
        &self,
        transaction: &crate::db::TenantTx,
        tenant: &TenantContext,
        value: Option<&str>,
    ) -> Result<(), Error>;
}
