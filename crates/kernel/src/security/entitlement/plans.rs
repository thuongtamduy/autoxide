//! The kernel's default entitlements provider: **plans are data**. Platform staff create plans (modules,
//! features, a level per declared limit) and assign one to a tenant, with per-tenant limit overrides; one plan
//! can be the default for tenants with none assigned. The kernel attaches this provider when no module
//! publishes `dyn Entitlements` (a billing module in another repository replaces it).
//!
//! - **No plan anywhere** (no assignment, no default plan): every tenant is unlimited, exactly as with no
//!   provider; the platform tenant is always unlimited (`EntitlementsHandle`), `always_enabled` modules are
//!   never blocked.
//! - **Limits**: `count` / `amount` limits are held before a module writes (`reserve`, atomic `adjust` in the
//!   ledger `kernel_usage`), confirmed after, released on failure; `metered` limits (`kernel.api_requests`) add
//!   to the month's row. A tenant with no plan writes no ledger; the upkeep job reconciles the ledger with the
//!   modules' real counters (`UsageCounter`) and a plan assignment reconciles that tenant at once.
//! - **Cache**: a tenant's entitlements are read from memory for `AUTOXIDE_TENANCY_CACHE_SECONDS` (the tenant
//!   cache's lifetime): a change takes effect at once on the server that made it, on the others within that
//!   time. The plans themselves are one cached query for every tenant; with no plan at all a request costs no
//!   query for its tenant's entitlements.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::{
    EntitlementCatalog, Entitlements, Limit, TenantAccess, TenantEntitlements, TenantPlanView,
};
use crate::db::{ControlPlane, Queries as _, TenantKey};
use crate::error::Error;
use crate::event::Outbox;
use crate::job::{JobContext, JobHandler, JobRegistration, Schedule};
use crate::module::StartContext;
use crate::tenancy::{DatabaseRegistry, TenantId};
use crate::time::Timestamp;

mod gone;
mod ledger;
mod rest;
pub(crate) mod rows;
mod store;
mod tools;
mod view;

pub(crate) use rest::{PLANS_MANAGE, PLANS_READ, USAGE_READ};
pub(crate) use store::{PLAN_CHANGED, TENANT_PLAN_CHANGED};
pub(crate) use view::Plan;
use view::{TenantPlanStatus, decode_plan};

use rows::TenantPlanRow;

/// A module or feature list entry that means "every one, now and later".
pub(crate) const EVERY: &str = "*";

/// Job kind of the upkeep (control database): forget gone tenants, expire holds, reconcile usage, prune old metered
/// records.
pub(crate) const PLAN_UPKEEP: &str = "kernel.plan_upkeep";

/// The plans of the installation, read once for every tenant.
#[derive(Debug, Default)]
struct PlanSet {
    plans: BTreeMap<Uuid, Plan>,
    default: Option<Uuid>,
}

/// In-process cache: the plan set, and each tenant's merged entitlements.
///
/// A tenant's entry expires when the plan set it was built from expires (never later than one lifetime after
/// the plans were read). Every write on this server bumps `generation`; a value computed from reads made
/// before the write is not stored (an in-flight read never puts an old value back after `clear` / `forget`).
struct Cache {
    ttl: Duration,
    generation: AtomicU64,
    // `Mutex` chuẩn: chỉ giữ trong vài phép tính, không qua `.await`.
    plans: Mutex<Option<(Instant, Arc<PlanSet>)>>,
    tenants: Mutex<HashMap<TenantId, (Instant, Arc<TenantEntitlements>)>>,
}

/// Tenants per `IN (…)` list of a query over several tenants (well under the bound parameters both databases accept).
const IN_CHUNK: usize = 500;

/// Sandbox levels followed when a sandbox inherits its source tenant's plan: one is enough (a sandbox copies a real
/// tenant); more is broken data, see [`PlanService::sources`].
const MAX_SANDBOX_DEPTH: usize = 2;

/// Tenants kept in the cache before the expired ones are dropped.
const CACHE_PRUNE_AT: usize = 10_000;

impl Cache {
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn plans(&self) -> Option<(Instant, Arc<PlanSet>)> {
        let cached = self.plans.lock().ok()?;
        cached.as_ref().filter(|(at, _)| at.elapsed() < self.ttl).cloned()
    }

    fn put_plans(&self, generation: u64, read_at: Instant, set: Arc<PlanSet>) {
        if let Ok(mut cached) = self.plans.lock()
            && self.generation() == generation
        {
            *cached = Some((read_at, set));
        }
    }

    fn tenant(&self, tenant: TenantId) -> Option<Arc<TenantEntitlements>> {
        let cached = self.tenants.lock().ok()?;
        cached
            .get(&tenant)
            .filter(|(at, _)| at.elapsed() < self.ttl)
            .map(|(_, entitlements)| entitlements.clone())
    }

    /// Stores `entitlements` of `tenant` built from plans read at `read_at`, unless something was written since
    /// `generation`.
    fn put_tenant(
        &self,
        generation: u64,
        tenant: TenantId,
        read_at: Instant,
        entitlements: Arc<TenantEntitlements>,
    ) {
        if let Ok(mut cached) = self.tenants.lock()
            && self.generation() == generation
        {
            if cached.len() >= CACHE_PRUNE_AT {
                let ttl = self.ttl;
                cached.retain(|_, (at, _)| at.elapsed() < ttl);
            }
            cached.insert(tenant, (read_at, entitlements));
        }
    }

    fn forget(&self, tenants: &[TenantId]) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut cached) = self.tenants.lock() {
            for tenant in tenants {
                cached.remove(tenant);
            }
        }
    }

    fn clear(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut cached) = self.plans.lock() {
            *cached = None;
        }
        if let Ok(mut cached) = self.tenants.lock() {
            cached.clear();
        }
    }
}

/// The service behind the provider, the REST handlers and the MCP tools.
pub(crate) struct PlanService {
    registry: DatabaseRegistry,
    catalog: EntitlementCatalog,
    outbox: Outbox,
    cache: Cache,
    /// Itself, to reconcile in the background after the default plan changes.
    me: Weak<PlanService>,
}

impl std::fmt::Debug for PlanService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlanService").finish_non_exhaustive()
    }
}

/// Where a tenant's entitlements come from.
#[derive(Debug, Clone)]
enum Source {
    /// The platform tenant: never limited.
    Platform,
    /// No plan assigned and no default plan: no limits.
    None,
    /// No plan assigned: the default plan.
    Default(Plan),
    /// The plan assigned to the tenant, with its overrides.
    Assigned {
        plan: Plan,
        overrides: BTreeMap<String, Option<i64>>,
        /// Version of the tenant's own assignment; `None` for a sandbox on the plan of the tenant it copies.
        version: Option<Timestamp>,
    },
}

impl Source {
    /// What a sandbox with no plan of its own gets from the tenant it copies.
    fn inherited(&self) -> Source {
        match self.clone() {
            Source::Assigned { plan, overrides, .. } => {
                Source::Assigned { plan, overrides, version: None }
            }
            other => other,
        }
    }
}

impl PlanService {
    pub(crate) fn new(
        registry: DatabaseRegistry,
        catalog: EntitlementCatalog,
        outbox: Outbox,
        ttl: Duration,
        me: Weak<PlanService>,
    ) -> Self {
        let cache = Cache {
            ttl,
            generation: AtomicU64::new(0),
            plans: Mutex::default(),
            tenants: Mutex::default(),
        };
        PlanService { registry, catalog, outbox, cache, me }
    }

    fn plane(&self) -> ControlPlane {
        crate::tenancy::admin::plane(self.registry.control())
    }

    /// The plan set and when it was read, from the cache or read again (`fresh`: skip the cache). Reads the latest
    /// committed rows: what it returns decides what tenants may do.
    async fn plan_set(&self, fresh: bool) -> Result<(Instant, Arc<PlanSet>), Error> {
        if !fresh && let Some(found) = self.cache.plans() {
            return Ok(found);
        }
        let generation = self.cache.generation();
        let read_at = Instant::now();
        let rows = self.plane().read_latest().find::<rows::PlanRow>().all().await?;
        let mut set = PlanSet::default();
        for row in rows {
            let plan = decode_plan(row)?;
            if plan.is_default {
                set.default = Some(plan.id);
            }
            set.plans.insert(plan.id, plan);
        }
        let set = Arc::new(set);
        self.cache.put_plans(generation, read_at, set.clone());
        Ok((read_at, set))
    }

    /// The assignment rows of `tenants` (the latest committed rows), by tenant. One tenant: through its own handle
    /// (the hot path of a request, not a sweep); several: one query over every tenant, filtered by the list.
    async fn assignments(
        &self,
        tenants: &[TenantId],
    ) -> Result<BTreeMap<TenantId, TenantPlanRow>, Error> {
        let plane = self.plane();
        let rows = match tenants {
            [] => Vec::new(),
            [one] => plane.tenant(*one).read_latest().find::<TenantPlanRow>().all().await?,
            many => {
                let every = plane.sweep_all_tenants(&ledger::UPKEEP)?;
                let mut rows = Vec::new();
                for chunk in many.chunks(IN_CHUNK) {
                    let keys = chunk.iter().map(|tenant| TenantKey::new(*tenant));
                    rows.extend(
                        every
                            .read_latest()
                            .find::<TenantPlanRow>()
                            .filter(TenantPlanRow::TENANT_ID.is_in(keys))
                            .all()
                            .await?,
                    );
                }
                rows
            }
        };
        Ok(rows
            .into_iter()
            .map(|row| (TenantId::from_uuid(row.tenant_id.as_uuid()), row))
            .collect())
    }

    /// The tenant each sandbox among `tenants` copies (tenants that are not sandboxes are absent).
    async fn sandboxes_of(
        &self,
        tenants: &[TenantId],
    ) -> Result<BTreeMap<TenantId, TenantId>, Error> {
        use crate::tenancy::sandbox::entity::SandboxRow;
        let plane = self.plane();
        let mut found = BTreeMap::new();
        for chunk in tenants.chunks(IN_CHUNK) {
            let rows = plane
                .read_latest()
                .find::<SandboxRow>()
                .filter(SandboxRow::ID.is_in(chunk.iter().map(|tenant| tenant.as_uuid())))
                .filter(
                    SandboxRow::KIND.eq(crate::tenancy::TenantKind::Sandbox.as_str().to_owned()),
                )
                .all()
                .await?;
            for row in rows {
                if let Some(origin) = row.sandbox_of {
                    found.insert(TenantId::from_uuid(row.id), TenantId::from_uuid(origin));
                }
            }
        }
        Ok(found)
    }

    /// Drops the cached entitlements of `tenant` and of its sandboxes (an unassigned sandbox inherits its source
    /// tenant's plan, so a plan change of the source must reach it now, not when its cache entry expires). The
    /// sandboxes cannot be listed: the whole tenant cache is dropped.
    pub(super) async fn forget_with_sandboxes(&self, tenant: TenantId) {
        use crate::tenancy::sandbox::entity::SandboxRow;
        let sandboxes = self
            .plane()
            .read_latest()
            .find::<SandboxRow>()
            .filter(SandboxRow::SANDBOX_OF.eq(Some(tenant.as_uuid())))
            .filter(SandboxRow::KIND.eq(crate::tenancy::TenantKind::Sandbox.as_str().to_owned()))
            .all()
            .await;
        match sandboxes {
            Ok(rows) => {
                let mut tenants = vec![tenant];
                tenants.extend(rows.iter().map(|row| TenantId::from_uuid(row.id)));
                self.cache.forget(&tenants);
            }
            Err(error) => {
                tracing::warn!(tenant_id = %tenant, code = error.code(), error = %error, "cannot list the tenant's sandboxes; dropping every cached entitlement");
                self.cache.clear();
            }
        }
    }

    /// Where the entitlements of `tenant` come from, and when the plans it used were read.
    async fn source(&self, tenant: TenantId) -> Result<(Instant, Source), Error> {
        let (read_at, mut found) = self.sources(&[tenant], 0).await?;
        let source = found.remove(&tenant).unwrap_or(Source::None);
        Ok((read_at, source))
    }

    /// Where the entitlements of each of `tenants` come from, and when the plans they used were read: a few queries
    /// for the whole list (one per 500 tenants, plus one round per level of sandboxes), not a few per tenant (a page
    /// of the tenant list, the `near_limit` filter).
    ///
    /// `depth`: how many sandbox levels above the first call this one is. A sandbox always copies a real tenant (one
    /// level), so a chain longer than [`MAX_SANDBOX_DEPTH`] is broken data (two sandboxes copying each other): the
    /// sandboxes at that level get the default plan instead of following the chain forever.
    async fn sources(
        &self,
        tenants: &[TenantId],
        depth: usize,
    ) -> Result<(Instant, BTreeMap<TenantId, Source>), Error> {
        let mut found = BTreeMap::new();
        // Bỏ trùng bằng tập (không `Vec::contains`: danh sách có thể là mọi khách, thành bình phương số khách).
        let mut wanted: BTreeSet<TenantId> = BTreeSet::new();
        for tenant in tenants {
            if *tenant == crate::tenancy::DEFAULT_TENANT {
                found.insert(*tenant, Source::Platform);
            } else {
                wanted.insert(*tenant);
            }
        }
        let wanted: Vec<TenantId> = wanted.into_iter().collect();
        let (mut read_at, mut set) = self.plan_set(false).await?;
        // Không có gói nào: không ai bị giới hạn, khỏi đọc dòng gán gói của khách.
        if set.plans.is_empty() {
            found.extend(wanted.into_iter().map(|tenant| (tenant, Source::None)));
            return Ok((read_at, found));
        }
        let rows = self.assignments(&wanted).await?;
        if rows.values().any(|row| !set.plans.contains_key(&row.plan_id)) {
            // Gói vừa tạo ở máy chủ khác, bộ nhớ đệm chưa có: đọc lại một lần.
            (read_at, set) = self.plan_set(true).await?;
        }
        // Sandbox chưa được gán gói riêng: chịu gói của khách gốc (không lách gói bằng bản thử).
        let unassigned: Vec<TenantId> =
            wanted.iter().copied().filter(|tenant| !rows.contains_key(tenant)).collect();
        let origins = self.sandboxes_of(&unassigned).await?;
        let parents: Vec<TenantId> = origins
            .iter()
            .filter(|(sandbox, origin)| origin != sandbox)
            .map(|(_, origin)| *origin)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let inherited = if parents.is_empty() {
            BTreeMap::new()
        } else if depth >= MAX_SANDBOX_DEPTH {
            // Dữ liệu hỏng (sandbox trỏ vòng): dừng đi ngược, sandbox ở mức này chịu gói mặc định (không bỏ giới hạn).
            tracing::error!(tenants = ?parents, depth, "sandbox chain too deep (a sandbox copies a sandbox in a loop?); using the default plan");
            BTreeMap::new()
        } else {
            let (parents_read_at, inherited) = Box::pin(self.sources(&parents, depth + 1)).await?;
            read_at = read_at.min(parents_read_at);
            inherited
        };
        for tenant in wanted {
            let source = if let Some(row) = rows.get(&tenant) {
                let overrides = view::decode_limits(&row.limits)?;
                match set.plans.get(&row.plan_id) {
                    Some(plan) => Source::Assigned {
                        plan: plan.clone(),
                        overrides,
                        version: Some(row.updated_at),
                    },
                    None => {
                        // Không xảy ra (gán và xoá gói giữ cùng khoá); có xảy ra thì không khoá khách: coi như chưa
                        // gán gói.
                        tracing::error!(tenant_id = %tenant, plan_id = %row.plan_id, "tenant is assigned a plan that does not exist; using the default plan");
                        default_source(&set)
                    }
                }
            } else if let Some(source) = origins
                .get(&tenant)
                .filter(|origin| **origin != tenant)
                .and_then(|origin| inherited.get(origin))
            {
                source.inherited()
            } else {
                default_source(&set)
            };
            found.insert(tenant, source);
        }
        Ok((read_at, found))
    }

    /// Current entitlements of `tenant`, from the cache when fresh enough.
    pub(crate) async fn snapshot(
        &self,
        tenant: TenantId,
    ) -> Result<Arc<TenantEntitlements>, Error> {
        if let Some(found) = self.cache.tenant(tenant) {
            return Ok(found);
        }
        let generation = self.cache.generation();
        let (read_at, source) = self.source(tenant).await?;
        let merged = Arc::new(self.merge(&source));
        self.cache.put_tenant(generation, tenant, read_at, merged.clone());
        Ok(merged)
    }

    /// Reconciles every limited tenant in the background (the default plan changed: tenants that had no ledger
    /// are now limited).
    fn reconcile_soon(&self) {
        let Some(me) = self.me.upgrade() else { return };
        tokio::spawn(crate::time::carry(async move {
            if let Err(error) = me.reconcile().await {
                tracing::warn!(code = error.code(), error = %error, "usage not reconciled after the default plan changed; the upkeep job retries");
            }
        }));
    }

    /// The entitlements a source grants.
    fn merge(&self, source: &Source) -> TenantEntitlements {
        match source {
            Source::Platform | Source::None => TenantEntitlements::unrestricted(),
            Source::Default(plan) => compose(plan, &BTreeMap::new(), &self.catalog),
            Source::Assigned { plan, overrides, .. } => compose(plan, overrides, &self.catalog),
        }
    }

    /// Plan, overrides, effective levels and usage of `tenant` (read without the cache).
    pub(crate) async fn status(&self, tenant: TenantId) -> Result<TenantPlanStatus, Error> {
        // Đọc lại các gói: máy chủ còn nhớ "chưa có gói nào" sẽ trả lời khách chưa được gán, không kèm phiên bản.
        self.plan_set(true).await?;
        let (_, source) = self.source(tenant).await?;
        let entitlements = self.merge(&source);
        let used = if entitlements.unrestricted {
            None
        } else {
            Some(self.usage(tenant, Timestamp::now()).await?)
        };
        Ok(view::status(tenant, &source, &entitlements, used.as_ref(), &self.catalog))
    }
}

/// A tenant with no plan assigned: the default plan, or no limits.
fn default_source(set: &PlanSet) -> Source {
    match set.default.and_then(|id| set.plans.get(&id)) {
        Some(plan) => Source::Default(plan.clone()),
        None => Source::None,
    }
}

/// Entitlements of a tenant on `plan`, with its own `overrides` of the plan's limits.
fn compose(
    plan: &Plan,
    overrides: &BTreeMap<String, Option<i64>>,
    catalog: &EntitlementCatalog,
) -> TenantEntitlements {
    let modules: BTreeSet<String> = if plan.modules.iter().any(|name| name == EVERY) {
        catalog.modules().iter().map(|name| (*name).to_owned()).collect()
    } else {
        plan.modules.iter().cloned().collect()
    };
    let features: BTreeSet<String> = if plan.features.iter().any(|key| key == EVERY) {
        catalog.features().map(|found| found.feature.key().to_owned()).collect()
    } else {
        plan.features.iter().cloned().collect()
    };
    let mut limits = plan.limits.clone();
    limits.extend(overrides.iter().map(|(key, value)| (key.clone(), *value)));
    TenantEntitlements::limited(TenantAccess::Full, modules, features, limits)
}

// `#[async_trait]`: kernel gọi bên cung cấp qua `dyn Entitlements`.
#[async_trait::async_trait]
impl Entitlements for PlanService {
    async fn snapshot(&self, tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        PlanService::snapshot(self, tenant).await
    }

    async fn recount(&self, tenant: TenantId) -> Result<(), Error> {
        self.reconcile_tenant(tenant).await.map(|_| ())
    }

    async fn reserve(
        &self,
        tenant: TenantId,
        limit: &Limit,
        amount: i64,
        reference: &str,
    ) -> Result<(), Error> {
        self.reserve_key(tenant, limit.key(), amount, reference).await
    }

    async fn confirm(&self, tenant: TenantId, limit: &Limit, reference: &str) -> Result<(), Error> {
        self.confirm_key(tenant, limit.key(), reference).await
    }

    async fn release(&self, tenant: TenantId, limit: &Limit, reference: &str) -> Result<(), Error> {
        self.release_key(tenant, limit.key(), reference, false).await
    }

    async fn reserve_part(
        &self,
        tenant: TenantId,
        limit: &Limit,
        part: &str,
        amount: i64,
        reference: &str,
    ) -> Result<(), Error> {
        self.reserve_key(tenant, &limit.part_key(part), amount, reference).await
    }

    async fn confirm_part(
        &self,
        tenant: TenantId,
        limit: &Limit,
        part: &str,
        reference: &str,
    ) -> Result<(), Error> {
        self.confirm_key(tenant, &limit.part_key(part), reference).await
    }

    async fn release_part(
        &self,
        tenant: TenantId,
        limit: &Limit,
        part: &str,
        reference: &str,
    ) -> Result<(), Error> {
        self.release_key(tenant, &limit.part_key(part), reference, false).await
    }

    async fn record_usage(
        &self,
        tenant: TenantId,
        limit: &Limit,
        quantity: i64,
        reference: &str,
    ) -> Result<(), Error> {
        PlanService::record_usage(self, tenant, limit, quantity, reference).await
    }

    async fn tenants_near_limit(&self) -> Result<Vec<TenantId>, Error> {
        PlanService::tenants_near_limit(self).await
    }

    async fn describe_tenants(
        &self,
        tenants: &[TenantId],
        subscription: bool,
        usage: bool,
    ) -> Result<BTreeMap<TenantId, TenantPlanView>, Error> {
        // Cả trang một lần: nguồn quyền dùng của mọi khách, rồi sổ lượng dùng của những khách có gói.
        let (_, sources) = self.sources(tenants, 0).await?;
        let limited: Vec<TenantId> = sources
            .iter()
            .filter(|(_, source)| !matches!(source, Source::Platform | Source::None))
            .map(|(tenant, _)| *tenant)
            .collect();
        let used =
            if usage { self.usages(&limited, Timestamp::now()).await? } else { BTreeMap::new() };
        let mut found = BTreeMap::new();
        // Khách không có gói nào áp (kể cả khách nền tảng): không có gì để kể, `expand` trả `null`.
        for tenant in limited {
            let Some(source) = sources.get(&tenant) else { continue };
            let entitlements = self.merge(source);
            let tenant_used = used.get(&tenant).cloned().unwrap_or_default();
            let status = view::status(
                tenant,
                source,
                &entitlements,
                usage.then_some(&tenant_used),
                &self.catalog,
            );
            let (plan, limits) = status.split();
            let view = TenantPlanView::new(subscription.then_some(plan), usage.then_some(limits));
            found.insert(tenant, view);
        }
        Ok(found)
    }
}

/// The upkeep job: expire holds, reconcile usage, prune old metered records.
struct UpkeepRunner(Arc<PlanService>);

#[async_trait::async_trait]
impl JobHandler for UpkeepRunner {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        let now = Timestamp::now();
        // Khách đã đi (xoá, gộp) trước: đối soát và lọc `near_limit` không còn thấy họ.
        let gone = self.0.forget_gone(None).await?;
        let expired = self.0.expire_holds(now).await?;
        let fixed = self.0.reconcile().await?;
        let pruned = self.0.prune_records(now).await?;
        if gone + expired + fixed + pruned > 0 {
            tracing::info!(gone, expired, fixed, pruned, "plan usage upkeep done");
        }
        Ok(())
    }
}

/// The `kernel` module's part for plans: service, provider, routes, tools, job, schedule.
#[derive(Default)]
pub(crate) struct Wiring {
    service: Option<Arc<PlanService>>,
}

impl Wiring {
    /// Builds the service and offers it as the default provider (attached when no module publishes one).
    pub(crate) fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let handle = context.entitlements();
        let ttl = Duration::from_secs(context.tenancy().config().cache_seconds);
        let (registry, catalog, outbox) =
            (context.tenancy().clone(), handle.catalog().clone(), context.outbox()?);
        let service =
            Arc::new_cyclic(|me| PlanService::new(registry, catalog, outbox, ttl, me.clone()));
        // Ép kiểu sang `Arc<dyn Entitlements>`: cùng vùng nhớ với `service`, nên `Weak` trong handle sống chừng nào
        // module `kernel` còn giữ `service`.
        let provider: Arc<dyn Entitlements> = service.clone();
        handle.offer_default(&provider);
        // Route và tool quản lý gói chỉ có khi bên cung cấp đang dùng là bản này (biết sau khi mọi module khởi động).
        let later = service.clone();
        context.when_storage_known(move |registered| {
            if !handle.uses_default() {
                return;
            }
            let routes = crate::http::Routes::from_router(rest::routes(later.clone()));
            registered.routes = Some(match registered.routes.take() {
                Some(earlier) => earlier.merge(routes),
                None => routes,
            });
            registered.tools.extend(tools::all(later.clone()));
        });
        self.service = Some(service);
        Ok(())
    }

    pub(crate) fn jobs(&self) -> Vec<JobRegistration> {
        let Some(service) = &self.service else { return Vec::new() };
        vec![JobRegistration::new(PLAN_UPKEEP, Arc::new(UpkeepRunner(service.clone())))]
    }

    /// Every 10 minutes, on the control database only; `single` mode has only the platform tenant, never limited.
    pub(crate) fn schedules(&self, multi: bool) -> Vec<Schedule> {
        if !multi || self.service.is_none() {
            return Vec::new();
        }
        let every = Duration::from_secs(600);
        vec![Schedule::new(PLAN_UPKEEP, PLAN_UPKEEP, every).on_control_only()]
    }
}

#[cfg(test)]
mod tests;
