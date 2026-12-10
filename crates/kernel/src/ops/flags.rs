//! Feature flags: turn a new feature on for a few tenants or a share of users first, then widen it. A flag is an
//! **experiment**, temporary by design; what a tenant has **bought** is a plan feature
//! ([`entitlement`](crate::entitlement)) — the two never mix: a flag cannot unlock what the plan withholds, and a
//! plan never reads a flag.
//!
//! - **Declared statically**: a module lists its flags in `Manifest::flags` (`<module>.<name>`, an English
//!   description, a default). Asking about a flag no module declares is an error, so a typo fails a test rather
//!   than silently answering "off".
//! - **Evaluation** ([`FeatureFlags::enabled`]), first match wins:
//!   1. the tenant's override (its administrators turn a flag on or off for their tenant);
//!   2. the platform-wide rollout percentage: a stable hash of the flag key and the user id (the tenant id when
//!      no user is known) puts each subject in a bucket `0..100`; the flag is on below the percentage. The same
//!      subject always gets the same answer, and raising the percentage never turns anyone off;
//!   3. the platform-wide default set by platform staff, else the declared default.
//! - **Storage**: the platform-wide state in `kernel_flags` (control database, global — one row per flag that
//!   staff changed); tenant overrides in `kernel_tenant_flags` (tenant level, in the tenant's database).
//! - **Fast reads**: both are cached for `AUTOXIDE_TENANCY_CACHE_SECONDS`; a write clears the cache on the server
//!   that made it, the other servers see it within that time. A hot path costs no query once warm.
//! - **Management**: `/api/v1/kernel/flags` (REST) and the same service as MCP tools; every change records an event
//!   (`kernel.feature_flag_changed`, `kernel.tenant_feature_flag_changed`) in the same transaction, which the audit
//!   log keeps. A client reads its own effective flags at `GET /api/v1/me/feature-flags`.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::access::Principal;
use crate::error::Error;
use crate::tenancy::{TenantContext, TenantId};

mod rest;
pub(crate) mod rows;
mod store;
mod tools;

#[cfg(test)]
mod tests;

pub(crate) use rest::{FLAGS_MANAGE, FLAGS_READ, FLAGS_ROLLOUT, me_routes, routes};
pub(crate) use store::{FLAG_CHANGED, FlagService, TENANT_FLAG_CHANGED};
pub(crate) use tools::all as tools;

/// A feature flag a module declares in `Manifest::flags`, key `<module>.<name>` (e.g. `notes.stats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Flag {
    key: &'static str,
    description: &'static str,
    default: bool,
}

impl Flag {
    /// Flag `key` (`<module>.<name>`), described in English for the operator who rolls it out; off unless turned
    /// on.
    pub const fn new(key: &'static str, description: &'static str) -> Self {
        Flag { key, description, default: false }
    }

    /// The same flag, on unless turned off (a feature being retired: turn it off for a few tenants first).
    pub const fn on_by_default(self) -> Self {
        Flag { default: true, ..self }
    }

    pub const fn key(&self) -> &'static str {
        self.key
    }

    pub const fn description(&self) -> &'static str {
        self.description
    }

    /// The declared default: what everyone gets when nothing else is set.
    pub const fn default(&self) -> bool {
        self.default
    }
}

/// Whom a flag is evaluated for: a tenant, and the user whose bucket decides a percentage rollout.
///
/// Built from a [`Principal`] (the caller's tenant and user) or a [`TenantContext`] (a job or event with no user:
/// the tenant id takes the place of the user in the rollout, so the percentage is a share of tenants).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlagSubject {
    tenant: TenantId,
    unit: Uuid,
}

impl FlagSubject {
    /// User `user` of tenant `tenant`.
    pub fn user(tenant: TenantId, user: Uuid) -> Self {
        FlagSubject { tenant, unit: user }
    }

    /// Tenant `tenant`, with no user.
    pub fn tenant(tenant: TenantId) -> Self {
        FlagSubject { tenant, unit: tenant.as_uuid() }
    }

    pub fn tenant_id(&self) -> TenantId {
        self.tenant
    }
}

impl From<&Principal> for FlagSubject {
    fn from(principal: &Principal) -> Self {
        FlagSubject::user(principal.tenant_id(), principal.user_id())
    }
}

impl From<&TenantContext> for FlagSubject {
    fn from(tenant: &TenantContext) -> Self {
        FlagSubject::tenant(tenant.id())
    }
}

/// The bucket `0..100` of `unit` for flag `key`: the first 8 bytes of SHA-256 over the key, a zero byte and the
/// id. The same on every server and every release, so a subject keeps its answer.
//
// Vì sao không `std::hash`: `DefaultHasher` không hứa cho cùng kết quả giữa các bản Rust, nên người dùng có thể đổi
// nhóm sau khi nâng cấp. SHA-256 cố định mãi.
pub(crate) fn bucket(key: &str, unit: Uuid) -> u8 {
    let digest = Sha256::new()
        .chain_update(key.as_bytes())
        .chain_update([0])
        .chain_update(unit.as_bytes())
        .finalize();
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest[..8]);
    // `% 100` luôn < 100 nên ép về `u8` không mất gì.
    u8::try_from(u64::from_be_bytes(first) % 100).unwrap_or(0)
}

/// A declared flag, with the module that declared it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CatalogFlag {
    pub module: &'static str,
    pub flag: Flag,
}

/// Every declared flag of every module, by key.
#[derive(Debug, Clone, Default)]
pub(crate) struct FlagCatalog(Arc<BTreeMap<&'static str, CatalogFlag>>);

impl FlagCatalog {
    /// Builds the catalog from the modules' declarations; also returns the declaration errors (a key without the
    /// module's prefix, a malformed key, a key declared twice, an empty description).
    pub(crate) fn build(declared: Vec<(&'static str, Vec<Flag>)>) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let mut flags = BTreeMap::new();
        for (module, declared) in declared {
            for flag in declared {
                problems.extend(crate::entitlement::key_problem(module, flag.key(), "flag"));
                if flag.description().trim().is_empty() {
                    problems.push(format!(
                        "module `{module}` declares flag `{}` without a description",
                        flag.key()
                    ));
                }
                if flags.insert(flag.key(), CatalogFlag { module, flag }).is_some() {
                    problems.push(format!("flag `{}` is declared twice", flag.key()));
                }
            }
        }
        (FlagCatalog(Arc::new(flags)), problems)
    }

    pub(crate) fn all(&self) -> impl Iterator<Item = &CatalogFlag> {
        self.0.values()
    }

    pub(crate) fn get(&self, key: &str) -> Option<&CatalogFlag> {
        self.0.get(key)
    }

    /// The declared flag `flag`, or an error naming it: asking about an undeclared flag is a programming error.
    pub(crate) fn declared(&self, flag: &Flag) -> Result<&CatalogFlag, Error> {
        self.get(flag.key()).filter(|found| found.flag == *flag).ok_or_else(|| {
            Error::internal(format!(
                "feature flag `{}` is not declared: list it in the module's `Manifest::flags`",
                flag.key()
            ))
        })
    }
}

/// The handle modules ask through (`context.kernel::<FeatureFlags>()` in `start`). Cheap to clone.
///
/// It exists before the kernel module starts (built with the registry of modules); the kernel attaches the
/// service at its start, which comes before every other module's.
#[derive(Clone, Default)]
pub struct FeatureFlags {
    inner: Arc<Slots>,
}

#[derive(Default)]
struct Slots {
    catalog: OnceLock<FlagCatalog>,
    service: OnceLock<Arc<FlagService>>,
}

impl std::fmt::Debug for FeatureFlags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FeatureFlags").finish_non_exhaustive()
    }
}

impl FeatureFlags {
    /// Whether `flag` is on for `subject` (a `&Principal` or a `&TenantContext`). Errors when the flag is not
    /// declared, or when the tenant's overrides cannot be read.
    pub async fn enabled(
        &self,
        flag: &Flag,
        subject: impl Into<FlagSubject>,
    ) -> Result<bool, Error> {
        self.service()?.enabled(flag, subject.into()).await
    }

    /// `Ok` when `flag` is on for `subject`; otherwise 404 `feature_flag_off`, as if the endpoint did not exist —
    /// for an experimental endpoint or tool.
    pub async fn require(&self, flag: &Flag, subject: impl Into<FlagSubject>) -> Result<(), Error> {
        if self.enabled(flag, subject).await? {
            Ok(())
        } else {
            Err(Error::not_found(
                "feature_flag_off",
                "This feature is not available to you yet (feature flag `{flag}` is off).",
            )
            .with_param("flag", flag.key()))
        }
    }

    pub(crate) fn fill_catalog(&self, catalog: FlagCatalog) {
        let _ = self.inner.catalog.set(catalog);
    }

    pub(crate) fn catalog(&self) -> FlagCatalog {
        self.inner.catalog.get().cloned().unwrap_or_default()
    }

    pub(crate) fn fill_service(&self, service: Arc<FlagService>) {
        let _ = self.inner.service.set(service);
    }

    pub(crate) fn service(&self) -> Result<Arc<FlagService>, Error> {
        self.inner.service.get().cloned().ok_or_else(|| {
            Error::internal("feature flags are asked before the kernel module started")
        })
    }
}
