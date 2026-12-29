//! The kernel's default provider of limits: **levels are data**. Platform staff set the level of each declared limit,
//! for every tenant (the default levels) and for one tenant (its own levels, replacing the default ones key by key).
//! The kernel attaches this provider when no module publishes `dyn Entitlements` (a billing module in another
//! repository replaces it).
//!
//! - **One table**, `kernel_tenant_limits`: a tenant's row holds its own levels; the row of the platform tenant, which is
//!   never limited itself (`EntitlementsHandle`), holds the default levels.
//! - **No level anywhere**: every tenant is unlimited, exactly as with no provider.
//! - **Limits**: `count` / `amount` limits are held before a module writes (`reserve`, atomic `adjust` in the
//!   ledger `kernel_usage`), confirmed after, released on failure; `metered` limits (`kernel.api_requests`) add
//!   to the month's row. A tenant with no level writes no ledger; the upkeep job reconciles the ledger with the
//!   modules' real counters (`UsageCounter`), and setting a tenant's levels reconciles that tenant at once.
//! - **Sandboxes**: a sandbox without levels of its own gets those of the tenant it copies.
//! - **Cache**: a tenant's levels are read from memory for `AUTOXIDE_TENANCY_CACHE_SECONDS` (the tenant cache's
//!   lifetime): a change takes effect at once on the server that made it, on the others within that time. With no level
//!   set at all a request costs no query for its tenant's levels.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use super::{EntitlementCatalog, Entitlements, Limit, TenantEntitlements};
use crate::db::{ControlPlane, Queries as _, TenantKey};
use crate::error::Error;
use crate::event::Outbox;
use crate::job::{JobContext, JobHandler, JobRegistration, Schedule};
use crate::module::StartContext;
use crate::tenancy::{DEFAULT_TENANT, DatabaseRegistry, TenantId};
use crate::time::Timestamp;

mod gone;
mod ledger;
mod rest;
pub(crate) mod rows;
mod store;
mod tools;
mod view;

pub(crate) use rest::{LIMITS_MANAGE, LIMITS_READ, USAGE_READ};
pub(crate) use store::LIMITS_CHANGED;

use rows::TenantLimitsRow;
use view::{Levels, TenantLimits, decode_levels};

/// Job kind of the upkeep (control database): forget gone tenants, expire holds, reconcile usage, prune old metered records.
pub(crate) const USAGE_UPKEEP: &str = "kernel.usage_upkeep";

/// Tenants per `IN (…)` list of a query over several tenants (well under the bound parameters both databases accept).
const IN_CHUNK: usize = 500;

/// Tenants kept in the cache before the expired ones are dropped.
const CACHE_PRUNE_AT: usize = 10_000;

/// What applies to every tenant, read once for all of them.
#[derive(Debug, Default)]
struct Base {
    /// The default levels.
    levels: Levels,
    /// Whether any row exists; without one no tenant is limited and no tenant's row is read.
    any: bool,
}

/// The levels of one tenant.
#[derive(Debug, Clone, Default)]
struct Found {
    /// The tenant's own levels.
    own: Levels,
    /// Version of the tenant's own row; `None`: it has none.
    version: Option<Timestamp>,
    /// What applies: the default levels, replaced by the tenant's own (of the tenant a sandbox copies, for a sandbox
    /// without a row).
    levels: Levels,
}

/// In-process cache: the default levels, and each tenant's merged ones.
///
/// A tenant's entry expires when the default levels it was built from expire (never later than one lifetime after they
/// were read). Every write on this server bumps `generation`; a value computed from reads made before the write is not
/// stored (an in-flight read never puts an old value back after `clear`).
struct Cache {
    ttl: Duration,
    generation: AtomicU64,
    // `Mutex` chuẩn: chỉ giữ trong vài phép tính, không qua `.await`.
    base: Mutex<Option<(Instant, Arc<Base>)>>,
    tenants: Mutex<HashMap<TenantId, (Instant, Arc<TenantEntitlements>)>>,
}

impl Cache {
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn base(&self) -> Option<(Instant, Arc<Base>)> {
        let cached = self.base.lock().ok()?;
        cached.as_ref().filter(|(at, _)| at.elapsed() < self.ttl).cloned()
    }

    fn put_base(&self, generation: u64, read_at: Instant, base: Arc<Base>) {
        if let Ok(mut cached) = self.base.lock()
            && self.generation() == generation
        {
            *cached = Some((read_at, base));
        }
    }

    fn tenant(&self, tenant: TenantId) -> Option<Arc<TenantEntitlements>> {
        let cached = self.tenants.lock().ok()?;
        cached
            .get(&tenant)
            .filter(|(at, _)| at.elapsed() < self.ttl)
            .map(|(_, levels)| levels.clone())
    }

    /// Stores `levels` of `tenant` built from default levels read at `read_at`, unless something was written since
    /// `generation`.
    fn put_tenant(
        &self,
        generation: u64,
        tenant: TenantId,
        read_at: Instant,
        levels: Arc<TenantEntitlements>,
    ) {
        if let Ok(mut cached) = self.tenants.lock()
            && self.generation() == generation
        {
            if cached.len() >= CACHE_PRUNE_AT {
                let ttl = self.ttl;
                cached.retain(|_, (at, _)| at.elapsed() < ttl);
            }
            cached.insert(tenant, (read_at, levels));
        }
    }

    /// Forgets everything after a write: levels change rarely, and one tenant's levels also reach its sandboxes.
    fn clear(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut cached) = self.base.lock() {
            *cached = None;
        }
        if let Ok(mut cached) = self.tenants.lock() {
            cached.clear();
        }
    }
}

/// The service behind the provider, the REST handlers and the MCP tools.
pub(crate) struct LimitService {
    registry: DatabaseRegistry,
    catalog: EntitlementCatalog,
    outbox: Outbox,
    cache: Cache,
    /// Itself, to reconcile in the background after the default levels change.
    me: Weak<LimitService>,
}

impl std::fmt::Debug for LimitService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LimitService").finish_non_exhaustive()
    }
}

impl LimitService {
    pub(crate) fn new(
        registry: DatabaseRegistry,
        catalog: EntitlementCatalog,
        outbox: Outbox,
        ttl: Duration,
        me: Weak<LimitService>,
    ) -> Self {
        let cache = Cache {
            ttl,
            generation: AtomicU64::new(0),
            base: Mutex::default(),
            tenants: Mutex::default(),
        };
        LimitService { registry, catalog, outbox, cache, me }
    }

    fn plane(&self) -> ControlPlane {
        crate::tenancy::admin::plane(self.registry.control())
    }

    /// The default levels and when they were read, from the cache or read again (`fresh`: skip the cache). Reads the
    /// latest committed rows: what it returns decides what tenants may do.
    async fn base(&self, fresh: bool) -> Result<(Instant, Arc<Base>), Error> {
        if !fresh && let Some(found) = self.cache.base() {
            return Ok(found);
        }
        let generation = self.cache.generation();
        let read_at = Instant::now();
        let plane = self.plane();
        let row =
            plane.tenant(DEFAULT_TENANT).read_latest().find::<TenantLimitsRow>().one().await?;
        let base = match row {
            Some(row) => Base { levels: decode_levels(&row.limits)?, any: true },
            None => {
                let any = plane
                    .sweep_all_tenants(&ledger::UPKEEP)?
                    .read_latest()
                    .find::<TenantLimitsRow>()
                    .exists()
                    .await?;
                Base { levels: Levels::new(), any }
            }
        };
        let base = Arc::new(base);
        self.cache.put_base(generation, read_at, base.clone());
        Ok((read_at, base))
    }

    /// The own rows of `tenants` (the latest committed ones), by tenant. One tenant: through its own handle (the hot path
    /// of a request, not a sweep); several: one query over every tenant, filtered by the list.
    async fn own_rows(
        &self,
        tenants: &[TenantId],
    ) -> Result<BTreeMap<TenantId, TenantLimitsRow>, Error> {
        let plane = self.plane();
        let rows = match tenants {
            [] => Vec::new(),
            [one] => plane.tenant(*one).read_latest().find::<TenantLimitsRow>().all().await?,
            many => {
                let every = plane.sweep_all_tenants(&ledger::UPKEEP)?;
                let mut rows = Vec::new();
                for chunk in many.chunks(IN_CHUNK) {
                    let keys = chunk.iter().map(|tenant| TenantKey::new(*tenant));
                    rows.extend(
                        every
                            .read_latest()
                            .find::<TenantLimitsRow>()
                            .filter(TenantLimitsRow::TENANT_ID.is_in(keys))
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

    /// The levels of each of `tenants`, and when the default levels they used were read (`fresh`: read now): a few
    /// queries for the whole list (one per 500 tenants), not a few per tenant.
    async fn levels(
        &self,
        tenants: &[TenantId],
        fresh: bool,
    ) -> Result<(Instant, BTreeMap<TenantId, Found>), Error> {
        let mut found: BTreeMap<TenantId, Found> =
            tenants.iter().map(|tenant| (*tenant, Found::default())).collect();
        let (read_at, base) = self.base(fresh).await?;
        // Khách nền tảng không bao giờ bị giới hạn (dòng của nó là mức mặc định); chưa đặt mức nào thì khỏi đọc dòng của
        // từng khách.
        let limited: Vec<TenantId> = if base.any {
            found.keys().copied().filter(|tenant| *tenant != DEFAULT_TENANT).collect()
        } else {
            Vec::new()
        };
        let own = self.own_rows(&limited).await?;
        // Sandbox chưa có mức riêng: chịu mức riêng của khách gốc (không lách hạn mức bằng bản thử).
        let without: Vec<TenantId> =
            limited.iter().copied().filter(|tenant| !own.contains_key(tenant)).collect();
        let origins = self.sandboxes_of(&without).await?;
        let copied: Vec<TenantId> =
            origins.values().copied().collect::<BTreeSet<_>>().into_iter().collect();
        let of_origins = self.own_rows(&copied).await?;
        for tenant in limited {
            let Some(entry) = found.get_mut(&tenant) else { continue };
            entry.levels = base.levels.clone();
            if let Some(row) = own.get(&tenant) {
                entry.own = decode_levels(&row.limits)?;
                entry.version = Some(row.updated_at);
                entry.levels.extend(entry.own.clone());
            } else if let Some(row) = origins
                .get(&tenant)
                .filter(|origin| **origin != DEFAULT_TENANT)
                .and_then(|origin| of_origins.get(origin))
            {
                entry.levels.extend(decode_levels(&row.limits)?);
            }
        }
        Ok((read_at, found))
    }

    /// Current levels of `tenant`, from the cache when fresh enough.
    pub(crate) async fn snapshot(
        &self,
        tenant: TenantId,
    ) -> Result<Arc<TenantEntitlements>, Error> {
        if let Some(found) = self.cache.tenant(tenant) {
            return Ok(found);
        }
        let generation = self.cache.generation();
        let (read_at, mut found) = self.levels(&[tenant], false).await?;
        let levels = found.remove(&tenant).unwrap_or_default().levels;
        let levels = Arc::new(TenantEntitlements::new(levels));
        self.cache.put_tenant(generation, tenant, read_at, levels.clone());
        Ok(levels)
    }

    /// Reconciles every limited tenant in the background (the default levels changed: tenants that had no ledger are now
    /// limited).
    fn reconcile_soon(&self) {
        let Some(me) = self.me.upgrade() else { return };
        tokio::spawn(crate::time::carry(async move {
            if let Err(error) = me.reconcile().await {
                tracing::warn!(code = error.code(), error = %error, "usage not reconciled after the default limits changed; the upkeep job retries");
            }
        }));
    }

    /// The levels and usage of `tenant` (read without the cache).
    pub(crate) async fn status(&self, tenant: TenantId) -> Result<TenantLimits, Error> {
        let (_, mut found) = self.levels(&[tenant], true).await?;
        let found = found.remove(&tenant).unwrap_or_default();
        let used = if found.levels.is_empty() {
            None
        } else {
            Some(self.usage(tenant, Timestamp::now()).await?)
        };
        Ok(TenantLimits {
            tenant_id: tenant.as_uuid(),
            version: found.version.map(crate::version::etag),
            own: found.own,
            limits: view::statuses(&found.levels, used.as_ref(), &self.catalog),
        })
    }
}

// `#[async_trait]`: kernel gọi bên cung cấp qua `dyn Entitlements`.
#[async_trait::async_trait]
impl Entitlements for LimitService {
    async fn snapshot(&self, tenant: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        LimitService::snapshot(self, tenant).await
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
        LimitService::record_usage(self, tenant, limit, quantity, reference).await
    }

    async fn tenants_near_limit(&self) -> Result<Vec<TenantId>, Error> {
        LimitService::tenants_near_limit(self).await
    }

    async fn describe_usage(
        &self,
        tenants: &[TenantId],
    ) -> Result<BTreeMap<TenantId, serde_json::Value>, Error> {
        // Cả trang một lần: mức của mọi khách, rồi sổ lượng dùng của những khách có mức. Khách không có mức nào: không có
        // gì để kể, `expand` trả `null`.
        let (_, mut found) = self.levels(tenants, false).await?;
        found.retain(|_, found| !found.levels.is_empty());
        let limited: Vec<TenantId> = found.keys().copied().collect();
        let used = self.usages(&limited, Timestamp::now()).await?;
        let mut described = BTreeMap::new();
        for (tenant, found) in found {
            let used = used.get(&tenant).cloned().unwrap_or_default();
            let limits = view::statuses(&found.levels, Some(&used), &self.catalog);
            let limits = serde_json::to_value(limits)
                .map_err(|error| Error::internal(format!("usage to JSON: {error}")))?;
            described.insert(tenant, limits);
        }
        Ok(described)
    }
}

/// The upkeep job: forget tenants that are gone, expire holds, reconcile usage, prune old metered records.
struct UpkeepRunner(Arc<LimitService>);

#[async_trait::async_trait]
impl JobHandler for UpkeepRunner {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        let now = Timestamp::now();
        // Khách đã đi (xoá, gộp) trước: đối soát và lọc `near_limit` không còn thấy họ.
        let gone = self.0.forget_gone().await?;
        let expired = self.0.expire_holds(now).await?;
        let fixed = self.0.reconcile().await?;
        let pruned = self.0.prune_records(now).await?;
        if gone + expired + fixed + pruned > 0 {
            tracing::info!(gone, expired, fixed, pruned, "usage upkeep done");
        }
        Ok(())
    }
}

/// The `kernel` module's part for limits: service, provider, routes, tools, job, schedule.
#[derive(Default)]
pub(crate) struct Wiring {
    service: Option<Arc<LimitService>>,
}

impl Wiring {
    /// Builds the service and offers it as the default provider (attached when no module publishes one).
    pub(crate) fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let handle = context.entitlements();
        let ttl = Duration::from_secs(context.tenancy().config().cache_seconds);
        let (registry, catalog, outbox) =
            (context.tenancy().clone(), handle.catalog().clone(), context.outbox()?);
        let service =
            Arc::new_cyclic(|me| LimitService::new(registry, catalog, outbox, ttl, me.clone()));
        // Ép kiểu sang `Arc<dyn Entitlements>`: cùng vùng nhớ với `service`, nên `Weak` trong handle sống chừng nào
        // module `kernel` còn giữ `service`.
        let provider: Arc<dyn Entitlements> = service.clone();
        handle.offer_default(&provider);
        // Route và tool đặt hạn mức chỉ có khi bên cung cấp đang dùng là bản này (biết sau khi mọi module khởi động).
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
        vec![JobRegistration::new(USAGE_UPKEEP, Arc::new(UpkeepRunner(service.clone())))]
    }

    /// Every 10 minutes, on the control database only; `single` mode has only the platform tenant, never limited.
    pub(crate) fn schedules(&self, multi: bool) -> Vec<Schedule> {
        if !multi || self.service.is_none() {
            return Vec::new();
        }
        let every = Duration::from_secs(600);
        vec![Schedule::new(USAGE_UPKEEP, USAGE_UPKEEP, every).on_control_only()]
    }
}

#[cfg(test)]
mod tests;
