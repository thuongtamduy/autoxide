//! Per-tenant entitlements: modules declare **features** ([`Feature`]) and **limits** ([`Limit`]); one provider
//! publishes [`Entitlements`], the current entitlements of each tenant; every module asks through
//! [`EntitlementsHandle`].
//!
//! The model is borrowed from Stripe Entitlements: the application only asks "what is this tenant allowed to
//! use", and does not infer it from invoices.
//!
//! - **The provider**: the kernel's own (plans kept as data in the control plane, assigned per tenant, managed
//!   under `/api/v1/kernel/plans`), unless a module publishes `dyn Entitlements` (a billing module in another
//!   repository), which then replaces it.
//! - A tenant with **no plan assigned and no default plan**: no limits at all, so the single-tenant model (mode
//!   `single`) is unchanged.
//! - The **platform tenant** (the operator's tenant) is always unlimited: operators do not lock themselves out.
//! - A module that is [`always_enabled`](crate::module::Manifest::always_enabled) (foundation: `auth`, `files`,
//!   ...) is never blocked by a plan.
//! - A limit a plan does not set does not limit the tenant (a limit with a server default, like
//!   `kernel.sandboxes` or `kernel.api_rate_per_minute`, keeps that default).
//!
//! The handle exists before the provider starts (a module registered before the provider can still hold it):
//! the kernel attaches the provider after every module has started.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use crate::error::Error;
use crate::module::WeakSlot;
use crate::tenancy::{DEFAULT_TENANT, TenantContext, TenantId};

/// A feature switched on / off by plan, key `<module>.<name>` (e.g. `notes.export`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Feature {
    key: &'static str,
    description: &'static str,
}

impl Feature {
    /// Feature `key` (`<module>.<name>`), described in English for the operator who composes plans.
    pub const fn new(key: &'static str, description: &'static str) -> Self {
        Feature { key, description }
    }

    pub const fn key(&self) -> &'static str {
        self.key
    }

    pub const fn description(&self) -> &'static str {
        self.description
    }
}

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

/// A limit by plan, key `<module>.<name>` (e.g. `files.storage_bytes`).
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

    /// A limit that also has a separate level per part (e.g. per node type): a plan can set the key
    /// `<key>.<part>` (`organizations.units.store`) in addition to the general level `<key>`. `parts` describes
    /// what a part is (e.g. `"unit type"`), shown to whoever composes plans. A part with no separate level is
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

/// What a tenant may do with its own data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TenantAccess {
    #[default]
    Full,
    /// Subscription temporarily locked or cancelled: read only, no writes.
    ReadOnly,
}

/// Current entitlements of a tenant (plans, add-on plans and overrides merged).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct TenantEntitlements {
    /// No limits at all: no subscription and no default plan, or the platform tenant.
    pub unrestricted: bool,
    pub access: TenantAccess,
    /// Enabled modules (not yet including `always_enabled` modules, which are always on).
    pub modules: BTreeSet<String>,
    pub features: BTreeSet<String>,
    /// Limits by key; `None` = unlimited. An absent key: the plan does not set it, so it does not limit the
    /// tenant (a limit with a server default keeps that default).
    pub limits: BTreeMap<String, Option<i64>>,
}

impl TenantEntitlements {
    /// Unlimited, with everything written out.
    pub fn unrestricted() -> Self {
        TenantEntitlements { unrestricted: true, ..TenantEntitlements::default() }
    }

    /// Entitlements with limits: `access`, the enabled modules and features, and the limits by key (`None` =
    /// unlimited; an absent key does not limit the tenant).
    pub fn limited(
        access: TenantAccess,
        modules: BTreeSet<String>,
        features: BTreeSet<String>,
        limits: BTreeMap<String, Option<i64>>,
    ) -> Self {
        TenantEntitlements { unrestricted: false, access, modules, features, limits }
    }

    /// Adds an enabled module.
    #[must_use]
    pub fn enable_module(mut self, module: impl Into<String>) -> Self {
        self.modules.insert(module.into());
        self
    }

    /// Adds an enabled feature.
    #[must_use]
    pub fn enable_feature(mut self, feature: impl Into<String>) -> Self {
        self.features.insert(feature.into());
        self
    }

    /// Sets the limit `key` (`None`: unlimited).
    #[must_use]
    pub fn set_limit(mut self, key: impl Into<String>, limit: Option<i64>) -> Self {
        self.limits.insert(key.into(), limit);
        self
    }

    /// Whether module `module` is enabled (`always_enabled` not yet considered).
    pub fn has_module(&self, module: &str) -> bool {
        self.unrestricted || self.modules.contains(module)
    }

    pub fn has_feature(&self, feature: &str) -> bool {
        self.unrestricted || self.features.contains(feature)
    }

    /// Maximum of limit `limit`, or of a part's separate level (`<key>.<part>`, see [`Limit::per`]): `None` =
    /// unlimited, including a key the plan does not set.
    pub fn limit(&self, limit: &str) -> Option<i64> {
        if self.unrestricted { None } else { self.limits.get(limit).copied().flatten() }
    }
}

/// The provider of entitlements: the kernel's default (plans kept as data), or a module that publishes `dyn Entitlements`.
/// Every function takes the tenant ID: the registry of plans and subscriptions lives at the control plane.
#[async_trait::async_trait]
pub trait Entitlements: Send + Sync {
    /// Current entitlements of tenant `tenant`; may come from a short-lived cache.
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

    /// Tenants whose subscription has status `status` (a filter of the tenant list). Default: none.
    async fn tenants_with_status(&self, status: &str) -> Result<Vec<TenantId>, Error> {
        let _ = status;
        Ok(Vec::new())
    }

    /// Tenants that have used 80% or more of a limit (the `near_limit` filter). Default: none.
    async fn tenants_near_limit(&self) -> Result<Vec<TenantId>, Error> {
        Ok(Vec::new())
    }

    /// Subscription (`subscription`) and usage (`usage`) of tenants `tenants`, for the `expand` of the tenant
    /// list, the whole page at once. A tenant that has none is absent from the result. Default: empty.
    async fn describe_tenants(
        &self,
        tenants: &[TenantId],
        subscription: bool,
        usage: bool,
    ) -> Result<BTreeMap<TenantId, TenantPlanView>, Error> {
        let _ = (tenants, subscription, usage);
        Ok(BTreeMap::new())
    }
}

/// Subscription and usage of a tenant, in the JSON shape of the providing module (the kernel does not know
/// the exact shape; it only passes it to the `expand` of `GET /api/v1/kernel/tenants`).
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct TenantPlanView {
    pub subscription: Option<serde_json::Value>,
    pub usage: Option<serde_json::Value>,
}

impl TenantPlanView {
    pub fn new(subscription: Option<serde_json::Value>, usage: Option<serde_json::Value>) -> Self {
        TenantPlanView { subscription, usage }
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
    // Bên cung cấp mặc định của kernel (gói là dữ liệu, `plans`): chỉ gắn khi không module nào công bố
    // `dyn Entitlements`. Cũng giữ `Weak`: module `kernel` giữ service sống.
    fallback: Arc<WeakSlot<dyn Entitlements>>,
    // Bên cung cấp đang dùng là bản mặc định của kernel: route / tool quản lý gói chỉ có khi đúng vậy.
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

    /// Refuses as the plan gate of `module`'s own routes does, for kernel routes that work on another module's data
    /// (bulk import and export): the tenant's plan leaves the module out (`module_not_enabled`), or, when the work
    /// `writes`, the tenant is read-only by its subscription (`tenant_read_only`).
    pub(crate) async fn admit_module(
        &self,
        tenant: TenantId,
        module: &str,
        writes: bool,
    ) -> Result<(), Error> {
        if !self.is_enforced() || self.catalog().is_always_enabled(module) {
            return Ok(());
        }
        let snapshot = self.snapshot(tenant).await?;
        if !snapshot.has_module(module) {
            return Err(module_not_enabled(module));
        }
        if writes && snapshot.access == TenantAccess::ReadOnly {
            return Err(crate::tenancy::errors::tenant_read_only());
        }
        Ok(())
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
    /// on this server: once its plan allows more (a higher level, another plan, no plan), it is unblocked —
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
    /// kernel's own modules, so a tenant out of requests can still see its plan, its tenant and its menu. Every
    /// other module, foundations included (`auth`, `files`…), answers `429 quota_exhausted`.
    pub fn quota_exempt(&self, module: &str) -> bool {
        module == crate::builtin::NAME || module == crate::antispam::module::NAME
    }

    /// Whether the attached provider is the kernel's default one (plans managed under `/api/v1/kernel/plans`).
    pub fn uses_default(&self) -> bool {
        self.defaulted.get().copied().unwrap_or(false)
    }

    /// Whether there is an entitlement provider (the kernel's default one, or a module's).
    pub fn is_enforced(&self) -> bool {
        self.provider.is_filled()
    }

    /// Registry of every module's features and limits.
    pub fn catalog(&self) -> &EntitlementCatalog {
        &self.catalog
    }

    /// The provider, unless the tenant is exempt (the platform tenant) or there is no provider yet.
    /// An error once the program owning the provider has been dropped (never "unlimited" by accident).
    fn provider_for(&self, tenant: TenantId) -> Result<Option<Arc<dyn Entitlements>>, Error> {
        if tenant == DEFAULT_TENANT { Ok(None) } else { self.provider.get() }
    }

    /// Current entitlements of tenant `tenant`.
    pub async fn snapshot(&self, tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        match self.provider_for(tenant)? {
            Some(provider) => provider.snapshot(tenant).await,
            None => Ok(Arc::new(TenantEntitlements::unrestricted())),
        }
    }

    /// Whether module `module` is enabled for tenant `tenant` (`always_enabled` modules are always on).
    pub async fn module_enabled(&self, tenant: TenantId, module: &str) -> Result<bool, Error> {
        if self.catalog.is_always_enabled(module) {
            return Ok(true);
        }
        Ok(self.snapshot(tenant).await?.has_module(module))
    }

    /// Like [`module_enabled`](Self::module_enabled), with error `module_not_enabled` when it is not enabled.
    pub async fn require_module(&self, tenant: TenantId, module: &str) -> Result<(), Error> {
        if self.module_enabled(tenant, module).await? {
            Ok(())
        } else {
            Err(module_not_enabled(module))
        }
    }

    pub async fn has_feature(&self, tenant: TenantId, feature: &Feature) -> Result<bool, Error> {
        Ok(self.snapshot(tenant).await?.has_feature(feature.key()))
    }

    /// Error `feature_not_enabled` when the tenant does not have feature `feature`.
    pub async fn require_feature(&self, tenant: TenantId, feature: &Feature) -> Result<(), Error> {
        if self.has_feature(tenant, feature).await? {
            Ok(())
        } else {
            metrics::counter!("entitlement_denials_total", "kind" => "feature").increment(1);
            Err(feature_not_enabled(feature.key()))
        }
    }

    /// See [`Entitlements::tenants_with_status`]; with no provider: none.
    pub async fn tenants_with_status(&self, status: &str) -> Result<Vec<TenantId>, Error> {
        match self.provider.get()? {
            Some(provider) => provider.tenants_with_status(status).await,
            None => Ok(Vec::new()),
        }
    }

    /// See [`Entitlements::describe_tenants`]; with no provider: empty.
    pub async fn describe_tenants(
        &self,
        tenants: &[TenantId],
        subscription: bool,
        usage: bool,
    ) -> Result<BTreeMap<TenantId, TenantPlanView>, Error> {
        match self.provider.get()? {
            Some(provider) if !tenants.is_empty() && (subscription || usage) => {
                provider.describe_tenants(tenants, subscription, usage).await
            }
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
mod enabled;
mod errors;
pub(crate) mod plans;
pub(crate) use catalog::key_problem;
pub use catalog::{CatalogFeature, CatalogLimit, EntitlementCatalog};
pub(crate) use errors::{feature_not_enabled, module_not_enabled};
pub use errors::{hold_missing, limit_exceeded, quota_exhausted, reference_reused};

#[cfg(test)]
mod tests {
    use super::*;

    const SHOP_FEATURE: Feature = Feature::new("shop.coupons", "Coupons.");
    const SHOP_LIMIT: Limit = Limit::count("shop.products", "Products.");

    #[test]
    fn khoa_phai_mang_ten_module_va_khong_trung() {
        let (catalog, problems) = EntitlementCatalog::build(vec![
            ("shop", false, vec![SHOP_FEATURE], vec![SHOP_LIMIT]),
            ("blog", true, vec![Feature::new("shop.posts", "x")], vec![Limit::count("blog", "x")]),
            ("news", false, vec![], vec![SHOP_LIMIT]),
        ]);
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("`shop.posts`")));
        assert!(problems.iter().any(|p| p.contains("`blog`")));
        assert!(problems.iter().any(|p| p.contains("declared twice")));
        assert!(catalog.is_always_enabled("blog"));
        assert!(catalog.is_always_enabled("kernel"));
        assert!(!catalog.is_always_enabled("shop"));
        assert_eq!(catalog.feature("shop.coupons").unwrap().module, "shop");
    }

    #[test]
    fn quyen_dung_khong_gioi_han_va_co_gioi_han() {
        let open = TenantEntitlements::unrestricted();
        assert!(open.has_module("shop") && open.has_feature("shop.coupons"));
        assert_eq!(open.limit("shop.products"), None);
        let mut limited = TenantEntitlements::default();
        limited.modules.insert("shop".to_owned());
        limited.limits.insert("shop.products".to_owned(), Some(10));
        limited.limits.insert("shop.orders".to_owned(), None);
        assert!(limited.has_module("shop") && !limited.has_module("blog"));
        assert!(!limited.has_feature("shop.coupons"));
        assert_eq!(limited.limit("shop.products"), Some(10));
        assert_eq!(limited.limit("shop.orders"), None);
        assert_eq!(limited.limit("shop.unknown"), None, "gói không đặt thì không giới hạn");
    }

    #[tokio::test]
    async fn khong_co_ben_cung_cap_thi_khong_gioi_han() {
        let (catalog, _) = EntitlementCatalog::build(vec![("shop", false, vec![], vec![])]);
        let handle = EntitlementsHandle::new(catalog);
        let tenant = TenantId::from_uuid(uuid::Uuid::now_v7());
        assert!(!handle.is_enforced());
        assert!(handle.module_enabled(tenant, "shop").await.unwrap());
        handle.require_feature(tenant, &SHOP_FEATURE).await.unwrap();
        handle.reserve(tenant, &SHOP_LIMIT, 5, "shop.product:1").await.unwrap();
    }
}
