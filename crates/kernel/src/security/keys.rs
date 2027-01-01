//! Key hierarchy for data at rest:
//!
//! ```text
//! installation key (KEK) ── wraps ──► tenant key (one per tenant, in the key store or a KMS)
//!         │                                   └── wraps ──► data keys of the tenant (kind data / lock / index)
//!         └──────────── wraps ──────────────────────────► keys that outlive the tenant key (kind chain / sign)
//! ```
//!
//! - The KEK of the default provider is derived from the master key (`AUTOXIDE_SECRET_KEY`); rotating the master
//!   key (old one in `AUTOXIDE_SECRET_KEY_PREVIOUS`) and running `autoxide keys rotate-kek` wraps everything
//!   again without changing any data key.
//! - Tenant keys live outside the database (`AUTOXIDE_KEY_STORE`, or a KMS through a [`KeyProvider`] of a
//!   connector module): someone holding only a copy of the database cannot open them. The database records each
//!   tenant key's check value, so a lost or replaced key store is an error, never a silently new key.
//! - Data keys are rows of `kernel_data_keys`, always wrapped. Destroying a tenant key makes every data key it
//!   wrapped unreadable, also in old backups of the database (crypto-shredding).
//!
//! Experimental tier (`autoxide_kernel::unstable::security`): the shape follows the design and may change
//! before field encryption is stable.

mod aead;
mod anchor;
mod errors;
mod local;
mod probe;
mod provider;
mod retain;
pub(crate) mod schema;
mod sealing;
mod store;
mod tenant_key;

#[cfg(feature = "unstable")]
pub use anchor::{AuditAnchor, Checkpoint};
pub(crate) use errors::{data_key_changed, key_store_not_configured};
#[cfg(feature = "unstable")]
pub use local::LocalKeyProvider;
pub(crate) use local::{KEK_PURPOSE, LOCAL_PROVIDER, file_name as key_file_name, kek_marker};
pub(crate) use probe::KeysProbe;
pub use provider::KeyCheck;
#[cfg(feature = "unstable")]
pub use provider::{KeyProvider, KeyVersion, WrapKey};
pub(crate) use retain::{delete_unretained, mark_tenant_key_destroyed, unretained_count};
pub(crate) use store::check_purpose;
#[cfg(feature = "unstable")]
pub use store::{ACTIVE_TTL, DataKey, DataKeysOn, KeyCount, KeyKind};
pub use store::{DataKeys, TenantKeyState};

use crate::config::{ConfigReader, Invalid, Setting};

pub(crate) const KEY_STORE: Setting = Setting::new(
    "AUTOXIDE_KEY_STORE",
    "Directory that keeps one key per tenant for encrypting sensitive personal data: outside the \
     database directory and outside the database backups, readable only by the server's user. \
     Back it up separately: losing it loses the encrypted data. Unset: tenant keys are \
     unavailable (`keys init` refuses).",
)
.stable()
.with_example("/var/lib/autoxide/keys");

/// Reads `AUTOXIDE_KEY_STORE` (optional): an absolute path. An existing directory that other users can read (or that
/// holds such a file) is refused at startup, not only reported by `autoxide doctor`: the keys in it open every
/// encrypted field. Group bits are left to `autoxide doctor` (a Kubernetes `fsGroup` mount sets them on every start).
pub(crate) fn read_key_store(
    reader: &mut ConfigReader<'_>,
) -> Result<Option<std::path::PathBuf>, Invalid> {
    reader.optional_with(&KEY_STORE, |raw| {
        let path = std::path::PathBuf::from(raw.trim());
        if !path.is_absolute() {
            return Err("must be an absolute path".to_owned());
        }
        match local::permission_problems(&path, 0o007) {
            Ok(problems) if problems.is_empty() => Ok(path),
            Ok(problems) => Err(format!(
                "is readable by other users ({}): run `chmod 700` on the directory and `chmod 600` on its files",
                problems.join("; ")
            )),
            // Chưa có thư mục: `autoxide keys init` tạo nó với quyền `0700`.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(path),
            Err(error) => Err(format!("cannot be read: {error}")),
        }
    })
}
