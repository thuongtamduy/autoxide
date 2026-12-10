//! The feature flag service: evaluation through the cache, the views REST and MCP return, and the writes (each with
//! its event in the same transaction).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::rows::{SystemFlagRow, TenantFlagRow};
use super::{CatalogFlag, Flag, FlagCatalog, FlagSubject, bucket};
use crate::access::Principal;
use crate::db::{ControlPlane, Queries as _, TenantKey};
use crate::error::{Error, FieldError};
use crate::event::{Actor, Event, EventInfo, Outbox};
use crate::http::Validate;
use crate::pagination::{Page, PageRequest, page_of};
use crate::tenancy::{DatabaseRegistry, TenantContext, TenantId};
use crate::time::Timestamp;

pub(crate) const FLAG_CHANGED: EventInfo = EventInfo::of::<FlagChanged>(
    "The platform-wide default or rollout percentage of a feature flag changed (`before`, `after`).",
);
pub(crate) const TENANT_FLAG_CHANGED: EventInfo = EventInfo::of::<TenantFlagChanged>(
    "A tenant turned a feature flag on or off for itself, or removed its override.",
);

/// When the cache holds more tenants than this, expired entries are dropped when a new entry is added.
const CACHE_PRUNE_AT: usize = 10_000;

/// The platform-wide state of one flag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct Rollout {
    /// Platform-wide default replacing the declared one; `null`: the declared default.
    pub enabled: Option<bool>,
    /// Share of users (0 to 100) the flag is on for, picked by a stable hash of the flag and the user; `null`: no
    /// percentage rollout. Raising it never turns the flag off for anyone it was on for.
    #[schema(minimum = 0, maximum = 100)]
    pub rollout_percent: Option<u8>,
}

impl Rollout {
    fn of(row: &SystemFlagRow) -> Self {
        Rollout {
            enabled: row.enabled,
            rollout_percent: row.rollout_percent.and_then(|value| u8::try_from(value).ok()),
        }
    }
}

/// A feature flag a module declares, with its platform-wide rollout and your tenant's override.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = FeatureFlag)]
pub(crate) struct FlagView {
    /// `<module>.<name>`.
    #[schema(example = "notes.stats")]
    pub key: String,
    /// The module that declares it.
    pub module: String,
    pub description: String,
    /// What everyone gets when nothing else is set.
    pub declared_default: bool,
    #[serde(flatten)]
    pub rollout: Rollout,
    /// Your tenant turned it on (`true`) or off (`false`) for itself; `null`: no override. An override wins over the
    /// rollout and the defaults.
    pub tenant_override: Option<bool>,
}

/// A feature flag as it applies to you: show or hide the feature it guards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = MyFeatureFlag)]
pub(crate) struct MyFlag {
    #[schema(example = "notes.stats")]
    pub key: String,
    pub enabled: bool,
}

/// The platform-wide state to give a flag; both fields replace the stored ones (`null` clears).
#[derive(Debug, Clone, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = FeatureFlagRollout)]
pub(crate) struct RolloutInput {
    /// Platform-wide default replacing the declared one; `null` or left out: the declared default.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Share of users (0 to 100) to turn the flag on for; `null` or left out: no percentage rollout. While set, it
    /// decides for every user without a tenant override, so `enabled` applies only once it is cleared.
    #[serde(default)]
    #[schema(minimum = 0, maximum = 100)]
    pub rollout_percent: Option<u8>,
}

/// Turn a flag on or off for your tenant.
#[derive(Debug, Clone, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = TenantFeatureFlagInput)]
pub(crate) struct TenantInput {
    /// `true`: on for every user of your tenant; `false`: off for every user of your tenant.
    pub enabled: bool,
}

/// Payload of `kernel.feature_flag_changed`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FlagChanged {
    key: String,
    before: Rollout,
    after: Rollout,
}

impl Event for FlagChanged {
    const NAME: &'static str = "kernel.feature_flag_changed";
}

/// Payload of `kernel.tenant_feature_flag_changed`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TenantFlagChanged {
    key: String,
    /// The override before the change; `null`: none.
    before: Option<bool>,
    /// The override after the change; `null`: removed.
    after: Option<bool>,
}

impl Event for TenantFlagChanged {
    const NAME: &'static str = "kernel.tenant_feature_flag_changed";
}

type SystemState = Arc<BTreeMap<String, Rollout>>;
type TenantState = Arc<BTreeMap<String, bool>>;

/// In-process cache of the platform-wide state (one read for every tenant) and of each tenant's overrides.
///
/// A read that started before a write does not store what it read (it could put back a value the write replaced):
/// a platform-wide write raises `system_generation`; a tenant's write raises `generation` and leaves a fence for that
/// tenant only, so reads of other tenants still fill the cache.
struct Cache {
    ttl: Duration,
    system_generation: AtomicU64,
    generation: AtomicU64,
    // `Mutex` chuẩn: chỉ giữ trong vài phép tính, không qua `.await`.
    system: Mutex<Option<(Instant, SystemState)>>,
    tenants: Mutex<TenantCache>,
}

/// Overrides cached per tenant, and the fence each tenant's last write left: `(generation, when)`.
#[derive(Default)]
struct TenantCache {
    entries: HashMap<TenantId, (Instant, TenantState)>,
    // Rào chỉ cần giữ một TTL: lần đọc bắt đầu trước rào mà xong sau một TTL thì lưu bản đã hết hạn sẵn (`read_at` là
    // lúc bắt đầu đọc), không ai dùng.
    fences: HashMap<TenantId, (u64, Instant)>,
}

impl Cache {
    fn system_generation(&self) -> u64 {
        self.system_generation.load(Ordering::SeqCst)
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn system(&self) -> Option<SystemState> {
        let cached = self.system.lock().unwrap_or_else(PoisonError::into_inner);
        cached.as_ref().filter(|(at, _)| at.elapsed() < self.ttl).map(|(_, state)| state.clone())
    }

    fn put_system(&self, generation: u64, read_at: Instant, state: SystemState) {
        let mut cached = self.system.lock().unwrap_or_else(PoisonError::into_inner);
        if self.system_generation() == generation {
            *cached = Some((read_at, state));
        }
    }

    fn tenant(&self, tenant: TenantId) -> Option<TenantState> {
        let cached = self.tenants.lock().unwrap_or_else(PoisonError::into_inner);
        cached
            .entries
            .get(&tenant)
            .filter(|(at, _)| at.elapsed() < self.ttl)
            .map(|(_, state)| state.clone())
    }

    fn put_tenant(&self, generation: u64, tenant: TenantId, read_at: Instant, state: TenantState) {
        let mut cached = self.tenants.lock().unwrap_or_else(PoisonError::into_inner);
        if cached.fences.get(&tenant).is_some_and(|(fence, _)| *fence > generation) {
            return;
        }
        let ttl = self.ttl;
        if cached.entries.len() >= CACHE_PRUNE_AT {
            cached.entries.retain(|_, (at, _)| at.elapsed() < ttl);
        }
        if cached.fences.len() >= CACHE_PRUNE_AT {
            cached.fences.retain(|_, (_, at)| at.elapsed() < ttl);
        }
        cached.entries.insert(tenant, (read_at, state));
    }

    fn clear_system(&self) {
        self.system_generation.fetch_add(1, Ordering::SeqCst);
        *self.system.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn forget(&self, tenant: TenantId) {
        let mut cached = self.tenants.lock().unwrap_or_else(PoisonError::into_inner);
        let fence = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        cached.fences.insert(tenant, (fence, Instant::now()));
        cached.entries.remove(&tenant);
    }
}

/// The service behind [`FeatureFlags`](super::FeatureFlags), the REST handlers and the MCP tools.
pub(crate) struct FlagService {
    catalog: FlagCatalog,
    registry: DatabaseRegistry,
    outbox: Outbox,
    cache: Cache,
}

impl std::fmt::Debug for FlagService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlagService").finish_non_exhaustive()
    }
}

fn flag_not_found(key: &str) -> Error {
    Error::not_found(
        "feature_flag_not_found",
        "No feature flag `{key}` is declared by an installed module.",
    )
    .with_param("key", key)
}

/// The answer for `flag` from the stored state, first match wins: the tenant's override, the rollout percentage,
/// the platform-wide default, the declared default.
fn decide(flag: &Flag, unit: Uuid, rollout: Rollout, tenant: Option<bool>) -> bool {
    if let Some(enabled) = tenant {
        return enabled;
    }
    if let Some(percent) = rollout.rollout_percent {
        return bucket(flag.key(), unit) < percent;
    }
    rollout.enabled.unwrap_or(flag.default())
}

impl FlagService {
    pub(crate) fn new(
        catalog: FlagCatalog,
        registry: DatabaseRegistry,
        outbox: Outbox,
        ttl: Duration,
    ) -> Self {
        let cache = Cache {
            ttl,
            system_generation: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            system: Mutex::default(),
            tenants: Mutex::default(),
        };
        FlagService { catalog, registry, outbox, cache }
    }

    fn plane(&self) -> ControlPlane {
        crate::tenancy::admin::plane(self.registry.control())
    }

    /// The platform-wide state of every flag staff changed, through the cache.
    async fn system(&self) -> Result<SystemState, Error> {
        if let Some(state) = self.cache.system() {
            return Ok(state);
        }
        let generation = self.cache.system_generation();
        let read_at = Instant::now();
        // `read_latest`: bản sao trễ có thể trả giá trị trước lần ghi vừa xoá cache, rồi giữ nó trọn một TTL.
        let rows = self.plane().read_latest().find::<SystemFlagRow>().all().await?;
        let state: SystemState =
            Arc::new(rows.iter().map(|row| (row.key.clone(), Rollout::of(row))).collect());
        self.cache.put_system(generation, read_at, state.clone());
        Ok(state)
    }

    /// The overrides of tenant `tenant`, through the cache.
    async fn overrides(&self, tenant: &TenantContext) -> Result<TenantState, Error> {
        if let Some(state) = self.cache.tenant(tenant.id()) {
            return Ok(state);
        }
        let generation = self.cache.generation();
        let read_at = Instant::now();
        // `read_latest`: như trạng thái toàn hệ thống, không nạp cache từ bản sao trễ.
        let rows = tenant.db().read_latest().find::<TenantFlagRow>().all().await?;
        let state: TenantState =
            Arc::new(rows.into_iter().map(|row| (row.key, row.enabled)).collect());
        self.cache.put_tenant(generation, tenant.id(), read_at, state.clone());
        Ok(state)
    }

    /// The tenant's overrides, opening the tenant only when the cache does not hold them.
    async fn overrides_of(&self, tenant: TenantId) -> Result<TenantState, Error> {
        if let Some(state) = self.cache.tenant(tenant) {
            return Ok(state);
        }
        let context = self.registry.tenant(tenant).await?;
        self.overrides(&context).await
    }

    /// Whether `flag` is on for `subject`.
    pub(crate) async fn enabled(&self, flag: &Flag, subject: FlagSubject) -> Result<bool, Error> {
        self.catalog.declared(flag)?;
        let overrides = self.overrides_of(subject.tenant).await?;
        let system = self.system().await?;
        let rollout = system.get(flag.key()).copied().unwrap_or_default();
        Ok(decide(flag, subject.unit, rollout, overrides.get(flag.key()).copied()))
    }

    fn found(&self, key: &str) -> Result<CatalogFlag, Error> {
        self.catalog.get(key).copied().ok_or_else(|| flag_not_found(key))
    }

    fn view(found: &CatalogFlag, rollout: Rollout, tenant_override: Option<bool>) -> FlagView {
        FlagView {
            key: found.flag.key().to_owned(),
            module: found.module.to_owned(),
            description: found.flag.description().to_owned(),
            declared_default: found.flag.default(),
            rollout,
            tenant_override,
        }
    }

    /// One page of every declared flag, by key, with the platform-wide state and the overrides of `tenant`. The flags
    /// are declared in code (a fixed set per build), so the page is cut in memory.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<FlagView>, Error> {
        let system = self.system().await?;
        let overrides = self.overrides(tenant).await?;
        let views = self
            .catalog
            .all()
            .map(|found| {
                let key = found.flag.key();
                Self::view(
                    found,
                    system.get(key).copied().unwrap_or_default(),
                    overrides.get(key).copied(),
                )
            })
            .collect();
        page_of(views, |view: &FlagView| view.key.clone(), page)
    }

    /// One page of every declared flag as it applies to `principal`, by key.
    pub(crate) async fn mine(
        &self,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<MyFlag>, Error> {
        let subject = FlagSubject::from(principal);
        let overrides = self.overrides_of(subject.tenant).await?;
        let system = self.system().await?;
        let flags = self
            .catalog
            .all()
            .map(|found| {
                let key = found.flag.key();
                let rollout = system.get(key).copied().unwrap_or_default();
                MyFlag {
                    key: key.to_owned(),
                    enabled: decide(
                        &found.flag,
                        subject.unit,
                        rollout,
                        overrides.get(key).copied(),
                    ),
                }
            })
            .collect();
        page_of(flags, |flag: &MyFlag| flag.key.clone(), page)
    }

    /// Sets the platform-wide state of flag `key` (both parts replace the stored ones; both empty removes the row).
    /// The caller is platform staff (checked by REST / MCP).
    pub(crate) async fn set_rollout(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
        input: RolloutInput,
    ) -> Result<FlagView, Error> {
        let found = self.found(key)?;
        if input.rollout_percent.is_some_and(|percent| percent > 100) {
            return Err(Error::validation(vec![FieldError::new(
                "rollout_percent",
                "range",
                "must be from 0 to 100",
            )]));
        }
        let after = Rollout { enabled: input.enabled, rollout_percent: input.rollout_percent };
        let key = found.flag.key();
        let plane = self.plane();
        let tx = plane.begin_write().await?;
        let before = tx
            .find::<SystemFlagRow>()
            .filter(SystemFlagRow::KEY.eq(key.to_owned()))
            .one()
            .await?
            .map(|row| Rollout::of(&row))
            .unwrap_or_default();
        if after == Rollout::default() {
            tx.delete::<SystemFlagRow>()
                .filter(SystemFlagRow::KEY.eq(key.to_owned()))
                .exec()
                .await?;
        } else {
            let row = SystemFlagRow {
                key: key.to_owned(),
                enabled: after.enabled,
                rollout_percent: after.rollout_percent.map(i16::from),
                updated_by: Some(principal.user_id()),
                updated_at: Timestamp::now(),
            };
            tx.insert(row)
                .on_conflict_update(
                    [SystemFlagRow::KEY.key()],
                    [
                        SystemFlagRow::ENABLED.updated(),
                        SystemFlagRow::ROLLOUT_PERCENT.updated(),
                        SystemFlagRow::UPDATED_BY.updated(),
                        SystemFlagRow::UPDATED_AT.updated(),
                    ],
                )
                .exec()
                .await?;
        }
        if before != after {
            // Thay đổi toàn hệ thống: event ghi dưới khách nền tảng, cùng transaction trên database điều khiển.
            let platform = self.registry.default_tenant();
            let event = FlagChanged { key: key.to_owned(), before, after };
            self.outbox
                .record(
                    &crate::db::Raw::of(&tx.transaction),
                    &platform,
                    Actor::from(principal),
                    Some(subject(key)),
                    &event,
                )
                .await?;
        }
        tx.commit().await?;
        self.cache.clear_system();
        tracing::info!(flag = key, enabled = ?after.enabled, rollout_percent = ?after.rollout_percent, "feature flag rollout changed");
        let overrides = self.overrides(tenant).await?;
        Ok(Self::view(&found, after, overrides.get(key).copied()))
    }

    /// Turns flag `key` on or off for tenant `tenant` (`None`: removes the override).
    pub(crate) async fn set_override(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
        enabled: Option<bool>,
    ) -> Result<FlagView, Error> {
        let found = self.found(key)?;
        let key = found.flag.key();
        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<TenantFlagRow>()
            .filter(TenantFlagRow::KEY.eq(key.to_owned()))
            .one()
            .await?
            .map(|row| row.enabled);
        match enabled {
            Some(enabled) => {
                let row = TenantFlagRow {
                    tenant_id: TenantKey::new(tenant.id()),
                    key: key.to_owned(),
                    enabled,
                    updated_by: Some(principal.user_id()),
                    updated_at: Timestamp::now(),
                };
                transaction
                    .insert(row)
                    .on_conflict_update(
                        [TenantFlagRow::TENANT_ID.key(), TenantFlagRow::KEY.key()],
                        [
                            TenantFlagRow::ENABLED.updated(),
                            TenantFlagRow::UPDATED_BY.updated(),
                            TenantFlagRow::UPDATED_AT.updated(),
                        ],
                    )
                    .exec()
                    .await?;
            }
            None => {
                transaction
                    .delete::<TenantFlagRow>()
                    .filter(TenantFlagRow::KEY.eq(key.to_owned()))
                    .exec()
                    .await?;
            }
        }
        if before != enabled {
            let event = TenantFlagChanged { key: key.to_owned(), before, after: enabled };
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), Some(subject(key)), &event)
                .await?;
        }
        transaction.commit().await?;
        self.cache.forget(tenant.id());
        tracing::info!(flag = key, tenant_id = %tenant.id(), enabled = ?enabled, "tenant feature flag override changed");
        let system = self.system().await?;
        Ok(Self::view(&found, system.get(key).copied().unwrap_or_default(), enabled))
    }
}

fn subject(key: &str) -> String {
    format!("kernel.feature_flag:{key}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache() -> Cache {
        Cache {
            ttl: Duration::from_secs(60),
            system_generation: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            system: Mutex::default(),
            tenants: Mutex::default(),
        }
    }

    fn state() -> TenantState {
        Arc::new(BTreeMap::from([("lab.beta".to_owned(), true)]))
    }

    /// Ghi của một khách chỉ chặn lần đọc đang dở của CHÍNH khách đó: lần đọc của khách khác và trạng thái toàn hệ thống
    /// vẫn được lưu vào cache; ghi toàn hệ thống không chặn lần đọc của khách.
    #[test]
    fn ghi_mot_khach_khong_lam_cac_khach_khac_doc_lai() {
        let cache = cache();
        let (acme, beta) =
            (TenantId::from_uuid(Uuid::now_v7()), TenantId::from_uuid(Uuid::now_v7()));

        let (generation, system) = (cache.generation(), cache.system_generation());
        cache.forget(beta);
        cache.put_tenant(generation, acme, Instant::now(), state());
        cache.put_tenant(generation, beta, Instant::now(), state());
        cache.put_system(system, Instant::now(), Arc::new(BTreeMap::new()));
        assert!(cache.tenant(acme).is_some(), "khách khác vẫn lưu được");
        assert!(
            cache.tenant(beta).is_none(),
            "lần đọc bắt đầu trước lần ghi của chính khách đó bị bỏ"
        );
        assert!(cache.system().is_some(), "ghi của khách không chặn trạng thái toàn hệ thống");

        let generation = cache.generation();
        cache.clear_system();
        cache.put_tenant(generation, beta, Instant::now(), state());
        assert!(cache.tenant(beta).is_some(), "ghi toàn hệ thống không chặn lần đọc của khách");
        assert!(cache.system().is_none());
    }
}
