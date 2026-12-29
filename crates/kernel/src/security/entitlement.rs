//! Limits per tenant: modules declare **limits** ([`Limit`]); platform staff set the level of each limit, for every
//! tenant or for one; every module asks through [`EntitlementsHandle`].
//!
//! - **The provider**: the kernel's own (levels kept as data in the control plane, managed under
//!   `/api/v1/kernel/limits` and `/api/v1/kernel/tenants/{id}/limits`), unless a module publishes `dyn Entitlements`
//!   (a billing module in another repository), which then replaces it.
//! - **No level set** (neither for every tenant nor for this one): no limits at all, so the single-tenant model (mode
//!   `single`) is unchanged.
//! - The **platform tenant** (the operator's tenant) is always unlimited: operators do not lock themselves out.
//! - A limit without a level does not limit the tenant (a limit with a server default, like `kernel.sandboxes` or
//!   `kernel.api_rate_per_minute`, keeps that default).
//! - Limits never decide which modules a tenant has: every registered module is on for every tenant.
//!
//! The handle exists before the provider starts (a module registered before the provider can still hold it):
//! the kernel attaches the provider after every module has started.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use crate::error::Error;
use crate::module::WeakSlot;
use crate::tenancy::{DEFAULT_TENANT, TenantContext, TenantId};

/// Usage period of a [`LimitKind::Metered`] limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Period {
    /// Calendar month in UTC.
    Month,
}

/// Kind of limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LimitKind {
    /// Number of existing records (organization nodes, staff, products).
    Count,
    /// Amount currently in use, in `unit` (e.g. `bytes`).
    Amount { unit: &'static str },
    /// Usage within a period, resetting to 0 at the start of the period (requests, messages sent).
    Metered { period: Period },
}

impl LimitKind {
    /// Kind name for the API: `count`, `amount`, `metered`.
    pub const fn as_str(&self) -> &'static str {
        match self {
            LimitKind::Count => "count",
            LimitKind::Amount { .. } => "amount",
            LimitKind::Metered { .. } => "metered",
        }
    }
}

/// A limit per tenant, key `<module>.<name>` (e.g. `files.storage_bytes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Limit {
    key: &'static str,
    description: &'static str,
    kind: LimitKind,
    parts: Option<&'static str>,
}

impl Limit {
    /// A limit that counts existing records.
    pub const fn count(key: &'static str, description: &'static str) -> Self {
        Limit { key, description, kind: LimitKind::Count, parts: None }
    }

    /// A limit on the amount currently in use, in unit `unit` (e.g. `bytes`).
    pub const fn amount(key: &'static str, description: &'static str, unit: &'static str) -> Self {
        Limit { key, description, kind: LimitKind::Amount { unit }, parts: None }
    }

    /// A limit on usage within period `period`.
    pub const fn metered(key: &'static str, description: &'static str, period: Period) -> Self {
        Limit { key, description, kind: LimitKind::Metered { period }, parts: None }
    }

    pub const fn key(&self) -> &'static str {
        self.key
    }

    pub const fn description(&self) -> &'static str {
        self.description
    }

    pub const fn kind(&self) -> LimitKind {
        self.kind
    }

    /// A limit that also has a separate level per part (e.g. per node type): platform staff can set the key
    /// `<key>.<part>` (`organizations.units.store`) in addition to the general level `<key>`. `parts` describes
    /// what a part is (e.g. `"unit type"`), shown to whoever sets the levels. A part with no separate level is
    /// not limited separately, only counted toward the general level. The module reserves a part's slot with
    /// [`EntitlementsHandle::reserve_part`] at the same time as the general slot.
    pub const fn per(self, parts: &'static str) -> Self {
        Limit { parts: Some(parts), ..self }
    }

    /// Description of the part, when the limit has a separate level per part.
    pub const fn parts(&self) -> Option<&'static str> {
        self.parts
    }

    /// Key of the separate level of part `part`: `<key>.<part>`.
    pub fn part_key(&self, part: &str) -> String {
        format!("{}.{part}", self.key)
    }
}

/// The real counter in a module's database for a `Count` / `Amount` limit: the reconciliation job uses it to
/// fix a drifted in-use figure (a process died between reserving and writing). A module registers it in
/// `start` with [`StartContext::usage_counter`](crate::module::StartContext::usage_counter).
#[async_trait::async_trait]
pub trait UsageCounter: Send + Sync {
    /// The real amount in use by tenant `tenant`.
    async fn count(&self, tenant: &TenantContext) -> Result<i64, Error>;

    /// The real amount in use per part (a limit that declares [`Limit::per`]): part -> amount. Empty by default
    /// (a limit without parts).
    async fn count_parts(&self, _tenant: &TenantContext) -> Result<BTreeMap<String, i64>, Error> {
        Ok(BTreeMap::new())
    }
}

/// The levels of the limits that apply to a tenant now (the levels of every tenant and the tenant's own merged).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct TenantEntitlements {
    /// Levels by limit key; `None` = unlimited, and so is an absent key (a limit with a server default keeps that
    /// default). Empty: nothing limits the tenant, and its usage is not counted.
    pub limits: BTreeMap<String, Option<i64>>,
}

impl TenantEntitlements {
    /// The levels `limits`, by key (`None` = unlimited).
    pub fn new(limits: BTreeMap<String, Option<i64>>) -> Self {
        TenantEntitlements { limits }
    }

    /// Sets the limit `key` (`None`: unlimited).
    #[must_use]
    pub fn set_limit(mut self, key: impl Into<String>, limit: Option<i64>) -> Self {
        self.limits.insert(key.into(), limit);
        self
    }

    /// Whether no level is set: nothing is limited nor counted.
    pub fn is_unrestricted(&self) -> bool {
        self.limits.is_empty()
    }

    /// Maximum of limit `limit`, or of a part's separate level (`<key>.<part>`, see [`Limit::per`]): `None` =
    /// unlimited, including a key without a level.
    pub fn limit(&self, limit: &str) -> Option<i64> {
        self.limits.get(limit).copied().flatten()
    }
}

/// The provider of the levels and of the usage ledger: the kernel's default (levels kept as data), or a module that
/// publishes `dyn Entitlements`. Every function takes the tenant ID: the ledger lives at the control plane.
#[async_trait::async_trait]
pub trait Entitlements: Send + Sync {
    /// Current levels of tenant `tenant`; may come from a short-lived cache.
    async fn snapshot(&self, tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error>;

    /// Reserves `amount` (> 0) of limit `limit` under `reference` (e.g. `catalog.product:<id>`), with an
    /// expiry on the reservation. Calling again with the same `reference` and the same `amount` does not
    /// reserve more; with a different `amount` it returns `reference_reused`. Exceeding the limit returns
    /// `limit_exceeded`. Do not call it inside a module's write transaction (SQLite has a single writer: it
    /// would lock itself).
    async fn reserve(
        &self,
        tenant: TenantId,
        limit: &Limit,
        amount: i64,
        reference: &str,
    ) -> Result<(), Error>;

    /// The reserved slot becomes permanent (the module's record has been committed). Already confirmed: `Ok`.
    /// No hold for `reference` (it expired, was released by a concurrent call, or `reserve` was never called):
    /// [`hold_missing`] (`limit_hold_missing`) — the caller can match that code and settle again.
    async fn confirm(&self, tenant: TenantId, limit: &Limit, reference: &str) -> Result<(), Error>;

    /// Gives back a reserved or confirmed slot; calling it many times or with an unknown `reference` is always `Ok`.
    async fn release(&self, tenant: TenantId, limit: &Limit, reference: &str) -> Result<(), Error>;

    /// Like [`reserve`](Self::reserve) for the separate level of part `part` (key `<key>.<part>`, see
    /// [`Limit::per`]); a part with no separate level only records usage and is never refused.
    /// Default: unlimited.
    async fn reserve_part(
        &self,
        _tenant: TenantId,
        _limit: &Limit,
        _part: &str,
        _amount: i64,
        _reference: &str,
    ) -> Result<(), Error> {
        Ok(())
    }

    /// Like [`confirm`](Self::confirm) for part `part`. Default: `Ok`.
    async fn confirm_part(
        &self,
        _tenant: TenantId,
        _limit: &Limit,
        _part: &str,
        _reference: &str,
    ) -> Result<(), Error> {
        Ok(())
    }

    /// Like [`release`](Self::release) for part `part`. Default: `Ok`.
    async fn release_part(
        &self,
        _tenant: TenantId,
        _limit: &Limit,
        _part: &str,
        _reference: &str,
    ) -> Result<(), Error> {
        Ok(())
    }

    /// Records usage `quantity` of a `Metered` limit; a duplicate `reference` is ignored. When `quantity` does not
    /// fit in what is left of the period's limit, the part that fits is recorded, the rest is refused and
    /// `quota_exhausted` is returned (a batch of counted requests is not dropped whole). Calling again with that
    /// `reference` afterwards is a duplicate: `Ok`, nothing recorded.
    async fn record_usage(
        &self,
        tenant: TenantId,
        limit: &Limit,
        quantity: i64,
        reference: &str,
    ) -> Result<(), Error>;

    /// Sets the usage of every counted limit of `tenant` back to the count of the modules' own records (their
    /// [`UsageCounter`]s; slots still held are kept). The kernel calls it once a split or merge has moved records
    /// between tenants without the modules' `reserve` / `release`. Default: nothing (a provider without a usage
    /// ledger).
    async fn recount(&self, tenant: TenantId) -> Result<(), Error> {
        let _ = tenant;
        Ok(())
    }

    /// Tenants that have used 80% or more of a limit (the `near_limit` filter). Default: none.
    async fn tenants_near_limit(&self) -> Result<Vec<TenantId>, Error> {
        Ok(Vec::new())
    }

    /// The usage of tenants `tenants`, in the provider's own JSON shape, for `expand=usage` of the tenant list, the whole
    /// page at once. A tenant that has none is absent from the result. Default: empty.
    async fn describe_usage(
        &self,
        tenants: &[TenantId],
    ) -> Result<BTreeMap<TenantId, serde_json::Value>, Error> {
        let _ = tenants;
        Ok(BTreeMap::new())
    }
}

/// Handle the kernel gives to EVERY module at `start`. Points to `dyn Entitlements` when a module publishes
/// one; otherwise it means "unlimited". Cheap to clone (an `Arc`).
#[derive(Clone, Default)]
pub struct EntitlementsHandle {
    // `Arc<WeakSlot<…>>`: mọi bản clone dùng chung một ô, kernel ghi đúng một lần sau khi mọi
    // module khởi động; đọc từ nhiều thread không cần lock. Ô giữ `Weak`, không giữ provider sống: service của
    // module cung cấp (provider) có thể giữ handle này, `Arc` ở đây thành vòng tham chiếu giữ cả chương trình sống mãi.
    provider: Arc<WeakSlot<dyn Entitlements>>,
    // Bên cung cấp mặc định của kernel (mức là dữ liệu, `provider`): chỉ gắn khi không module nào công bố
    // `dyn Entitlements`. Cũng giữ `Weak`: module `kernel` giữ service sống.
    fallback: Arc<WeakSlot<dyn Entitlements>>,
    // Bên cung cấp đang dùng là bản mặc định của kernel: route / tool đặt hạn mức chỉ có khi đúng vậy.
    defaulted: Arc<OnceLock<bool>>,
    catalog: EntitlementCatalog,
    meter: Arc<Meter>,
}

/// Monthly API request limit of each tenant (declared by the kernel, counted at the HTTP layer).
pub(crate) const API_REQUESTS: Limit = Limit::metered(
    "kernel.api_requests",
    "API requests (REST and MCP) a tenant can make each month.",
    Period::Month,
);

/// Counts API requests per tenant in the process's memory; [`EntitlementsHandle::flush_usage`] writes them
/// merged into the usage ledger (every 60 seconds). If the process dies, at most that much of the count is
/// lost.
#[derive(Default)]
struct Meter {
    // `Mutex` chuẩn: chỉ giữ trong vài phép tính, không qua `.await`.
    counts: std::sync::Mutex<BTreeMap<TenantId, i64>>,
    /// Tenant has used up the period's requests: blocking stops at this point.
    exhausted: std::sync::Mutex<BTreeMap<TenantId, std::time::Instant>>,
}

impl EntitlementsHandle {
    pub(crate) fn new(catalog: EntitlementCatalog) -> Self {
        EntitlementsHandle {
            provider: Arc::default(),
            fallback: Arc::default(),
            defaulted: Arc::default(),
            catalog,
            meter: Arc::default(),
        }
    }

    /// Counts one API request of tenant `tenant` (the HTTP layer calls it). With no provider, or the platform
    /// tenant: no counting. Only a signed-in caller's tenant counts ([`SignedInTenant`](crate::tenancy::SignedInTenant)).
    pub fn count_request(&self, tenant: crate::tenancy::SignedInTenant) {
        let tenant = tenant.id();
        if !matches!(self.provider_for(tenant), Ok(Some(_))) {
            return;
        }
        if let Ok(mut counts) = self.meter.counts.lock() {
            *counts.entry(tenant).or_default() += 1;
        }
    }

    /// Tenant `tenant` has used up the period's requests: the number of seconds until the next period, to return 429.
    pub fn request_quota_wait(&self, tenant: crate::tenancy::SignedInTenant) -> Option<u64> {
        let tenant = tenant.id();
        let mut exhausted = self.meter.exhausted.lock().ok()?;
        let until = *exhausted.get(&tenant)?;
        let now = std::time::Instant::now();
        if until <= now {
            exhausted.remove(&tenant);
            return None;
        }
        Some((until - now).as_secs().max(1))
    }

    /// Writes the counted requests into the usage ledger, one row per tenant, `reference` = `node` + time
    /// slot `slot` (e.g. a minute); calling again with the same slot does not write a duplicate. A tenant
    /// that is out of quota: blocked from now until the start of the next period. Other errors: logged, and
    /// that round's count is dropped (the count is for billing, not for holding money).
    ///
    /// A blocked tenant sends no counted request, so each call also tries one request for every tenant blocked
    /// on this server: once its level allows more (a higher level, or none), it is unblocked —
    /// within one call plus the provider's cache lifetime, not at the start of the next period.
    pub async fn flush_usage(&self, node: &str, slot: i64) {
        let counts = match self.meter.counts.lock() {
            Ok(mut counts) => std::mem::take(&mut *counts),
            Err(_) => return,
        };
        let blocked: Vec<TenantId> = match self.meter.exhausted.lock() {
            Ok(exhausted) => {
                exhausted.keys().filter(|tenant| !counts.contains_key(tenant)).copied().collect()
            }
            Err(_) => Vec::new(),
        };
        let reference = format!("{node}:{slot}");
        let probes = blocked.into_iter().map(|tenant| (tenant, 1, format!("{reference}:probe")));
        let rounds =
            counts.into_iter().map(|(tenant, quantity)| (tenant, quantity, reference.clone()));
        for (tenant, quantity, reference) in rounds.chain(probes) {
            match self.record_usage(tenant, &API_REQUESTS, quantity, &reference).await {
                Ok(()) => {
                    if let Ok(mut exhausted) = self.meter.exhausted.lock() {
                        exhausted.remove(&tenant);
                    }
                }
                Err(error) if error.code() == "quota_exhausted" => {
                    let wait = error.retry_after().unwrap_or(60);
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(wait);
                    if let Ok(mut exhausted) = self.meter.exhausted.lock() {
                        exhausted.insert(tenant, until);
                    }
                }
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant, error = %error, "cannot record API request usage");
                }
            }
        }
    }

    /// Attaches the provider a module published or, when none did, the kernel's default one
    /// ([`offer_default`](Self::offer_default)); later calls are ignored.
    pub(crate) fn fill(&self, provider: Option<Arc<dyn Entitlements>>) {
        if self.defaulted.get().is_some() {
            return;
        }
        match provider {
            Some(provider) => {
                self.provider.fill(&provider);
                let _ = self.defaulted.set(false);
            }
            None => {
                if let Ok(Some(fallback)) = self.fallback.get() {
                    self.provider.fill(&fallback);
                    let _ = self.defaulted.set(true);
                }
            }
        }
    }

    /// The kernel's own provider, attached by [`fill`](Self::fill) only when no module publishes
    /// `dyn Entitlements`. The caller keeps `provider` alive (the slot holds a weak reference).
    pub(crate) fn offer_default(&self, provider: &Arc<dyn Entitlements>) {
        self.fallback.fill(provider);
    }

    /// Whether calls into `module` are free from the monthly request quota (`kernel.api_requests`): only the
    /// kernel's own modules, so a tenant out of requests can still see its usage, its tenant and its menu. Every
    /// other module, foundations included (`auth`, `files`…), answers `429 quota_exhausted`.
    pub fn quota_exempt(&self, module: &str) -> bool {
        module == crate::builtin::NAME || module == crate::antispam::module::NAME
    }

    /// Whether the attached provider is the kernel's default one (levels managed under `/api/v1/kernel/limits`).
    pub fn uses_default(&self) -> bool {
        self.defaulted.get().copied().unwrap_or(false)
    }

    /// Whether there is a provider (the kernel's default one, or a module's).
    pub fn is_enforced(&self) -> bool {
        self.provider.is_filled()
    }

    /// Registry of every module's limits.
    pub fn catalog(&self) -> &EntitlementCatalog {
        &self.catalog
    }

    /// The provider, unless the tenant is exempt (the platform tenant) or there is no provider yet.
    /// An error once the program owning the provider has been dropped (never "unlimited" by accident).
    fn provider_for(&self, tenant: TenantId) -> Result<Option<Arc<dyn Entitlements>>, Error> {
        if tenant == DEFAULT_TENANT { Ok(None) } else { self.provider.get() }
    }

    /// Current levels of tenant `tenant`.
    pub async fn snapshot(&self, tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        match self.provider_for(tenant)? {
            Some(provider) => provider.snapshot(tenant).await,
            None => Ok(Arc::default()),
        }
    }

    /// See [`Entitlements::describe_usage`]; with no provider: empty.
    pub(crate) async fn describe_usage(
        &self,
        tenants: &[TenantId],
    ) -> Result<BTreeMap<TenantId, serde_json::Value>, Error> {
        match self.provider.get()? {
            Some(provider) if !tenants.is_empty() => provider.describe_usage(tenants).await,
            _ => Ok(BTreeMap::new()),
        }
    }

    /// See [`Entitlements::tenants_near_limit`]; with no provider: none.
    pub async fn tenants_near_limit(&self) -> Result<Vec<TenantId>, Error> {
        match self.provider.get()? {
            Some(provider) => provider.tenants_near_limit().await,
            None => Ok(Vec::new()),
        }
    }

    /// See [`Entitlements::reserve`]; with no provider it is `Ok`.
    pub async fn reserve(
        &self,
        tenant: TenantId,
        limit: &Limit,
        amount: i64,
        reference: &str,
    ) -> Result<(), Error> {
        match self.provider_for(tenant)? {
            Some(provider) => provider.reserve(tenant, limit, amount, reference).await,
            None => Ok(()),
        }
    }

    /// See [`Entitlements::confirm`]; with no provider it is `Ok`.
    pub async fn confirm(
        &self,
        tenant: TenantId,
        limit: &Limit,
        reference: &str,
    ) -> Result<(), Error> {
        match self.provider_for(tenant)? {
            Some(provider) => provider.confirm(tenant, limit, reference).await,
            None => Ok(()),
        }
    }

    /// See [`Entitlements::recount`]; with no provider it is `Ok`.
    pub async fn recount(&self, tenant: TenantId) -> Result<(), Error> {
        match self.provider_for(tenant)? {
            Some(provider) => provider.recount(tenant).await,
            None => Ok(()),
        }
    }

    /// See [`Entitlements::release`]; with no provider it is `Ok`.
    pub async fn release(
        &self,
        tenant: TenantId,
        limit: &Limit,
        reference: &str,
    ) -> Result<(), Error> {
        match self.provider_for(tenant)? {
            Some(provider) => provider.release(tenant, limit, reference).await,
            None => Ok(()),
        }
    }

    /// See [`Entitlements::reserve_part`]; with no provider it is `Ok`. A module reserves the general slot
    /// ([`reserve`](Self::reserve)) first, then the part's slot; if the part is refused the general slot is
    /// released.
    pub async fn reserve_part(
        &self,
        tenant: TenantId,
        limit: &Limit,
        part: &str,
        amount: i64,
        reference: &str,
    ) -> Result<(), Error> {
        match self.provider_for(tenant)? {
            Some(provider) => provider.reserve_part(tenant, limit, part, amount, reference).await,
            None => Ok(()),
        }
    }

    /// See [`Entitlements::confirm_part`]; with no provider it is `Ok`.
    pub async fn confirm_part(
        &self,
        tenant: TenantId,
        limit: &Limit,
        part: &str,
        reference: &str,
    ) -> Result<(), Error> {
        match self.provider_for(tenant)? {
            Some(provider) => provider.confirm_part(tenant, limit, part, reference).await,
            None => Ok(()),
        }
    }

    /// See [`Entitlements::release_part`]; with no provider it is `Ok`.
    pub async fn release_part(
        &self,
        tenant: TenantId,
        limit: &Limit,
        part: &str,
        reference: &str,
    ) -> Result<(), Error> {
        match self.provider_for(tenant)? {
            Some(provider) => provider.release_part(tenant, limit, part, reference).await,
            None => Ok(()),
        }
    }

    /// See [`Entitlements::record_usage`]; with no provider it is `Ok`.
    pub async fn record_usage(
        &self,
        tenant: TenantId,
        limit: &Limit,
        quantity: i64,
        reference: &str,
    ) -> Result<(), Error> {
        match self.provider_for(tenant)? {
            Some(provider) => provider.record_usage(tenant, limit, quantity, reference).await,
            None => Ok(()),
        }
    }
}

mod catalog;
mod errors;
pub(crate) mod provider;
pub(crate) use catalog::key_problem;
pub use catalog::{CatalogLimit, EntitlementCatalog};
pub use errors::{hold_missing, limit_exceeded, quota_exhausted, reference_reused};

#[cfg(test)]
mod tests {
    use super::*;

    const SHOP_LIMIT: Limit = Limit::count("shop.products", "Products.");

    #[test]
    fn khoa_phai_mang_ten_module_va_khong_trung() {
        let (catalog, problems) = EntitlementCatalog::build(vec![
            ("shop", vec![SHOP_LIMIT]),
            ("blog", vec![Limit::count("blog", "x")]),
            ("news", vec![SHOP_LIMIT]),
        ]);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("`blog`")));
        assert!(problems.iter().any(|p| p.contains("declared twice")));
        assert!(catalog.limit("shop.products").is_some());
    }

    #[test]
    fn muc_khong_dat_thi_khong_gioi_han() {
        assert!(TenantEntitlements::default().is_unrestricted());
        assert_eq!(TenantEntitlements::default().limit("shop.products"), None);
        let limited = TenantEntitlements::default()
            .set_limit("shop.products", Some(10))
            .set_limit("shop.orders", None);
        assert!(!limited.is_unrestricted());
        assert_eq!(limited.limit("shop.products"), Some(10));
        assert_eq!(limited.limit("shop.orders"), None);
        assert_eq!(limited.limit("shop.unknown"), None);
    }

    #[tokio::test]
    async fn khong_co_ben_cung_cap_thi_khong_gioi_han() {
        let (catalog, _) = EntitlementCatalog::build(vec![("shop", vec![SHOP_LIMIT])]);
        let handle = EntitlementsHandle::new(catalog);
        let tenant = TenantId::from_uuid(uuid::Uuid::now_v7());
        assert!(!handle.is_enforced());
        assert!(handle.snapshot(tenant).await.unwrap().is_unrestricted());
        handle.reserve(tenant, &SHOP_LIMIT, 5, "shop.product:1").await.unwrap();
    }
}
