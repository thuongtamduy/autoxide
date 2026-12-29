//! The contract of a key provider: who holds the installation key (KEK) and each tenant's key, and wraps
//! data keys with them. The default is [`LocalKeyProvider`](super::LocalKeyProvider); a connector module for
//! a cloud KMS or Vault implements the same trait, so the tenant keys never leave that service.

use zeroize::Zeroizing;

use crate::error::Error;
use crate::tenancy::TenantId;

/// The key that wraps a data key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WrapKey {
    /// The installation key (KEK): for keys that must outlive a tenant's key, such as the audit chain key.
    Installation,
    /// The tenant's own key: destroying it makes every data key it wrapped unreadable (crypto-shredding).
    Tenant(TenantId),
}

/// Key check value: names one exact key without revealing it (16 hex characters of an HMAC under the key).
/// Stored in the database when a tenant key is first recorded, so a key store that lost or replaced the key
/// is noticed instead of silently starting a new one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyCheck(String);

impl KeyCheck {
    /// A check value as a provider reports it.
    pub fn new(value: impl Into<String>) -> Self {
        KeyCheck(value.into())
    }

    /// The check value as stored.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Compares in constant time.
    pub fn matches(&self, other: &KeyCheck) -> bool {
        crate::secret::constant_time_eq(self.0.as_bytes(), other.0.as_bytes())
    }
}

/// Which holder of a tenant key a provider's stored copy belongs to: changes every time the key is handed out again by
/// [`KeyProvider::create_tenant_key`], also when the key itself stays the same. Opaque; not key material.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyVersion(String);

impl KeyVersion {
    pub fn new(value: impl Into<String>) -> Self {
        KeyVersion(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Holds the installation key and the tenant keys, and wraps data keys with them. Every method may be called
/// at the same time from several tasks and several servers.
///
/// Rules every provider follows:
///
/// - [`create_tenant_key`](Self::create_tenant_key) never replaces a key that exists: it returns the check
///   value of the existing one. The key is durable before the method returns.
/// - Handing out a key that exists gives it a new [`KeyVersion`], and
///   [`destroy_tenant_key`](Self::destroy_tenant_key) compares the version and destroys in one step. A deletion that was
///   delayed (a stalled server, a busy store) therefore never destroys a key someone else uses by then.
/// - Wrapped values carry the id of the key that wrapped them, so a rotated installation key can still open
///   older values while [`needs_rewrap`](Self::needs_rewrap) tells which to wrap again.
/// - Errors never contain key material.
#[async_trait::async_trait]
pub trait KeyProvider: Send + Sync + 'static {
    /// Short name stored with each tenant key (`local`, `aws-kms`…).
    fn name(&self) -> &'static str;

    /// Creates the key of `tenant` if it does not exist, else gives the existing one a new version; returns its check
    /// value.
    async fn create_tenant_key(&self, tenant: TenantId) -> Result<KeyCheck, Error>;

    /// The check value of the key of `tenant`, or `None` when this provider holds no key for it.
    async fn tenant_key_check(&self, tenant: TenantId) -> Result<Option<KeyCheck>, Error>;

    /// The version of the key of `tenant`, or `None` when this provider holds no key for it. Works on a key that cannot
    /// be opened (its installation key is gone).
    async fn tenant_key_version(&self, tenant: TenantId) -> Result<Option<KeyVersion>, Error>;

    /// Wraps `key` (a data key) with `with`, bound to `aad`.
    async fn wrap(&self, with: WrapKey, aad: &[u8], key: &[u8]) -> Result<String, Error>;

    /// Opens a value made by [`wrap`](Self::wrap) with the same `with` and `aad`. A value that does not open with them
    /// (changed, or bound to another AAD) is an error with code `kernel.data_key_unreadable`: callers that check
    /// integrity (the audit chain) report it as tampering rather than as a failure of their own.
    async fn unwrap(
        &self,
        with: WrapKey,
        aad: &[u8],
        wrapped: &str,
    ) -> Result<Zeroizing<Vec<u8>>, Error>;

    /// Whether `wrapped` should be wrapped again because the key that wrapped it was rotated.
    fn needs_rewrap(&self, with: WrapKey, wrapped: &str) -> bool;

    /// Destroys the key of `tenant`: every data key it wrapped can no longer be opened, also in backups of the
    /// database. Only while it still has `version`: `false`, and nothing destroyed, when it has another one. `true` when
    /// there is no key any more.
    async fn destroy_tenant_key(
        &self,
        tenant: TenantId,
        version: &KeyVersion,
    ) -> Result<bool, Error>;

    /// After the installation key was rotated: wraps every tenant key this provider keeps with the new
    /// installation key; returns how many were wrapped again. A provider whose tenant keys live in a KMS
    /// rotates them there and keeps the default (nothing to do).
    async fn rewrap_tenant_keys(&self) -> Result<u64, Error> {
        Ok(0)
    }
}
