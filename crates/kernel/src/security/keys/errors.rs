//! Errors of the key hierarchy (stable codes, translations in `crates/kernel/locales/vi.json`). Never carry
//! key material.

use crate::error::{Error, ErrorKind};

// Thiếu khoá hay khoá không mở được là lỗi cấu hình / dữ liệu phía máy chủ, người vận hành phải sửa (khôi phục kho
// khoá, chạy `keys init`), gọi lại không tự khỏi: 500 với mã ổn định, không phải 503 (503 nghĩa là tạm thời, thử lại
// sau là được — RFC 9110 mục 15.6.4).
use crate::tenancy::TenantId;

/// A tenant key is needed but no key store is configured.
pub(crate) fn key_store_not_configured() -> Error {
    Error::new(
        ErrorKind::Internal,
        "kernel.key_store_not_configured",
        "Tenant keys need a key store: set AUTOXIDE_KEY_STORE to a directory outside the database \
         and its backups, then run `{program} keys init`.",
    )
}

/// The database recorded a key for the tenant that the key store does not have (or holds another key).
pub(crate) fn tenant_key_missing(tenant: TenantId) -> Error {
    Error::new(
        ErrorKind::Internal,
        "db.tenant_key_missing",
        "The key of tenant {tenant} is missing from the key store, or the key store holds another \
         key. Restore the key store from its backup; a new key is never created in its place.",
    )
    .with_param("tenant", tenant)
}

/// The tenant has no key yet (`autoxide keys init` was not run for it).
pub(crate) fn tenant_key_not_initialized(tenant: TenantId) -> Error {
    Error::new(
        ErrorKind::Internal,
        "kernel.tenant_key_not_initialized",
        "Tenant {tenant} has no key yet. Run `{program} keys init`.",
    )
    .with_param("tenant", tenant)
}

/// A data key row changed while it was being retired or wrapped again.
pub(crate) fn data_key_changed() -> Error {
    Error::conflict(
        "kernel.data_key_changed",
        "A data key changed while it was being retired or wrapped again (another server or `{program} keys \
         rotate-kek`); retry.",
    )
}

/// A stored data key does not open with the key and AAD its row names: the row (its sealed value, or a column bound into
/// the AAD such as `retired_at`) was changed, copied from another tenant, or wrapped with another key.
pub(crate) fn data_key_unreadable() -> Error {
    Error::new(
        ErrorKind::Internal,
        "kernel.data_key_unreadable",
        "A stored data key cannot be opened: its row was changed, copied from another tenant or wrapped with another \
         key. Restore the row from a backup.",
    )
}
