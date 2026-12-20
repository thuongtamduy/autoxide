//! Errors of the key hierarchy (stable codes, translations in `crates/kernel/locales/vi.json`). Never carry
//! key material.

use crate::error::Error;
use crate::tenancy::TenantId;

/// A tenant key is needed but no key store is configured.
pub(crate) fn key_store_not_configured() -> Error {
    Error::unavailable(
        "kernel.key_store_not_configured",
        "Tenant keys need a key store: set AUTOXIDE_KEY_STORE to a directory outside the database \
         and its backups, then run `autoxide keys init`.",
    )
}

/// The database recorded a key for the tenant that the key store does not have (or holds another key).
pub(crate) fn tenant_key_missing(tenant: TenantId) -> Error {
    Error::unavailable(
        "db.tenant_key_missing",
        "The key of tenant {tenant} is missing from the key store, or the key store holds another \
         key. Restore the key store from its backup; a new key is never created in its place.",
    )
    .with_param("tenant", tenant)
}

/// The tenant has no key yet (`autoxide keys init` was not run for it).
pub(crate) fn tenant_key_not_initialized(tenant: TenantId) -> Error {
    Error::unavailable(
        "kernel.tenant_key_not_initialized",
        "Tenant {tenant} has no key yet. Run `autoxide keys init`.",
    )
    .with_param("tenant", tenant)
}

/// A data key row changed while it was being retired or wrapped again.
pub(crate) fn data_key_changed() -> Error {
    Error::conflict(
        "kernel.data_key_changed",
        "A data key changed while it was being retired or wrapped again (another server or `autoxide keys \
         rotate-kek`); retry.",
    )
}

/// A stored data key does not open with the key and AAD its row names: the row (its sealed value, its wrapping, or a
/// column bound into the AAD such as `retired_at`) was changed, copied from another tenant, or wrapped with another key.
pub(crate) fn data_key_unreadable() -> Error {
    Error::unavailable(
        "kernel.data_key_unreadable",
        "A stored data key cannot be opened: its row was changed, copied from another tenant or wrapped with another \
         key. Restore the row from a backup.",
    )
}
