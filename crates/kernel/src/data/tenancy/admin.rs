//! Tenant management: create, seed initial
//! data, view, suspend / resume; the caller's current tenant.
//!
//! - Creating a tenant: writes `kernel_tenants` with status `provisioning` → calls the `TenantSeed` of
//!   every module in registration order (seeds the `admin` role, lock rows, the head of the audit chain...)
//!   → `active`. If it fails midway the tenant stays `provisioning`; `autoxide tenant provision <slug>`
//!   reruns it (every step is safe to rerun).
//! - Managing tenants is the job of the **platform tenant's staff** (the default tenant), not of the admin
//!   of an ordinary tenant: the `admin` role of every tenant has every permission, so checking permission
//!   alone is a hole; it also checks the caller's tenant ([`require_platform`]), and does not let platform
//!   staff who are "entering" another tenant with a header do this from inside that tenant.
//! - `single` mode: only the default tenant exists; creating a tenant is the error `tenant_single_mode`.

use crate::time::Timestamp;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use crate::http::Validate;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use super::{
    CurrentTenant, DEFAULT_TENANT, DatabaseRegistry, MAIN_PLACEMENT, PlacementId, PlacementKind,
    SchemaState, TenancyMode, TenantContext, TenantId, TenantStatus, errors,
};
use crate::access::{Permission, Principal, Risk};
use crate::db::Queries as _;
use crate::error::{Error, FieldError};
use crate::event::{Actor, Event, EventInfo, Outbox};
use crate::mcp::{NoInput, Tool};
use crate::pagination::{Page, PageQuery, PageRequest};
use crate::response::{Created, Data, Problem};
use crate::version::{IfMatch, Tagged};

pub const TENANTS_READ: Permission = Permission::new(
    "kernel.tenants.read",
    "See every tenant of the platform (platform staff only).",
);

pub const TENANTS_MANAGE: Permission = Permission::new(
    "kernel.tenants.manage",
    "Create tenants, rename them, suspend and resume them (platform staff only).",
)
.with_risk(Risk::Destructive);

pub const PLACEMENTS_READ: Permission = Permission::new(
    "kernel.placements.read",
    "See where tenants' data is kept (platform staff only); connection URLs are never shown.",
);

pub(crate) const TENANT_CREATED: EventInfo =
    EventInfo::of::<TenantCreated>("A tenant was created and is ready to use.");
pub(crate) const TENANT_UPDATED: EventInfo =
    EventInfo::of::<TenantUpdated>("A tenant was renamed, suspended or resumed.");

/// Seeds a module's initial data for a new tenant (e.g. role `admin`, lock rows). Must be safe to
/// rerun: a tenant whose provisioning failed midway is rerun from the start.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait TenantSeed: Send + Sync {
    async fn seed(&self, tenant: &TenantContext) -> Result<(), Error>;
}

/// One module's seeder, with the module name (so an error says which module failed).
pub(crate) type NamedSeed = (&'static str, Arc<dyn TenantSeed>);

/// The seeders of every module (initial data), in registration order, with the names of the modules turned on and off in this process; filled in after
/// every module has started. Cheap to clone.
#[derive(Clone, Default)]
pub(crate) struct Seeds(Arc<OnceLock<Filled>>);

struct Filled {
    seeds: Vec<NamedSeed>,
    enabled: Vec<&'static str>,
    dormant: Vec<&'static str>,
}

impl Seeds {
    pub(crate) fn fill(
        &self,
        seeds: Vec<NamedSeed>,
        enabled: Vec<&'static str>,
        dormant: Vec<&'static str>,
    ) {
        let _ = self.0.set(Filled { seeds, enabled, dormant });
    }

    pub(super) fn all(&self) -> &[NamedSeed] {
        self.0.get().map_or(&[], |filled| filled.seeds.as_slice())
    }

    /// The seeder of module `module`, when it is turned on and has one.
    pub(super) fn seeder(&self, module: &str) -> Option<&NamedSeed> {
        self.all().iter().find(|(name, _)| *name == module)
    }

    /// The modules turned on in this process.
    pub(super) fn enabled(&self) -> &[&'static str] {
        self.0.get().map_or(&[], |filled| filled.enabled.as_slice())
    }

    /// The modules turned off in this process: no seeder runs for them.
    pub(super) fn dormant(&self) -> &[&'static str] {
        self.0.get().map_or(&[], |filled| filled.dormant.as_slice())
    }

    /// Seeds every module turned on for `tenant`, after marking the modules turned off so they seed it once
    /// turned on again (`dormant_seeds`). A seeder's error goes through `wrap` with the module's name.
    pub(super) async fn seed_tenant(
        &self,
        registry: &DatabaseRegistry,
        tenant: &TenantContext,
        wrap: impl Fn(&'static str, Error) -> Error,
    ) -> Result<(), Error> {
        super::dormant_seeds::mark(registry, self.dormant(), tenant.id()).await?;
        for (module, seed) in self.all() {
            seed.seed(tenant).await.map_err(|error| {
                tracing::error!(module, tenant_id = %tenant.id(), error = %error, "seeding a tenant failed");
                wrap(module, error)
            })?;
        }
        Ok(())
    }
}

/// The caller is platform-tenant staff, working inside the platform tenant itself.
pub fn require_platform(principal: &Principal) -> Result<(), Error> {
    if principal.tenant_id() == DEFAULT_TENANT && principal.operator_from().is_none() {
        Ok(())
    } else {
        Err(errors::tenant_platform_only())
    }
}

mod list;
mod placement_list;
#[cfg(test)]
mod provision_tests;
mod rest;
pub(crate) mod view;
pub(crate) use rest::{routes, tools};
use view::describe;
pub(super) use view::describe_placement;
pub use view::{NewTenant, Placement, Tenant, TenantChanges, TenantExpanded, TenantFilter};

/// A row of `kernel_tenants` (control plane): the tenant register. The sandbox columns are read through
/// [`SandboxRow`](super::sandbox::entity::SandboxRow).
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_tenants", scope = global)]
pub(crate) struct TenantRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub status: String,
    pub parent_id: Option<Uuid>,
    pub placement_id: Uuid,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Read-only: reads work, every write is blocked (`tenant_read_only`); independent of `status`.
    pub read_only: bool,
}

/// A row of `kernel_placements` (control plane): where tenants' data is kept.
#[derive(crate::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "kernel_placements", scope = global)]
pub(crate) struct PlacementRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub backend: String,
    pub url_sealed: Option<String>,
    pub read_url_sealed: Option<String>,
    pub storage_sealed: Option<String>,
    pub schema_state: String,
    pub schema_checked_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// Handle control-plane của kernel trên database điều khiển `control`: sổ khách và placement qua lớp `db`.
pub(crate) fn plane(control: &crate::database::Database) -> crate::db::ControlPlane {
    crate::db::ControlPlane::new(control.clone(), "kernel")
}

/// Subscription status the filter accepts.
const SUBSCRIPTION_STATES: [&str; 6] =
    ["trialing", "active", "past_due", "suspended", "canceled", "deleted"];

/// What `expand` accepts.
const EXPANSIONS: [&str; 3] = ["placement", "subscription", "usage"];

/// A tenant before and after a change (`null` when it did not exist).
#[derive(Debug, Serialize, ToSchema)]
struct TenantChanged {
    /// The tenant before the change; `null` when it was created.
    before: Option<Tenant>,
    /// The tenant after the change.
    after: Option<Tenant>,
    /// Reason given by the person making the change (only on an edit).
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

/// Payload of `kernel.tenant_created`.
#[derive(Debug, Serialize, ToSchema)]
#[serde(transparent)]
struct TenantCreated(TenantChanged);

/// Payload of `kernel.tenant_updated`.
#[derive(Debug, Serialize, ToSchema)]
#[serde(transparent)]
struct TenantUpdated(TenantChanged);

impl Event for TenantCreated {
    const NAME: &'static str = "kernel.tenant_created";
}

impl Event for TenantUpdated {
    const NAME: &'static str = "kernel.tenant_updated";
}

/// The tenant management service. Published by the `kernel` module (`context.require::<TenantAdmin>()`).
pub struct TenantAdmin {
    registry: DatabaseRegistry,
    seeds: Seeds,
    outbox: Outbox,
    /// Plans and limits (the entitlements provider): filters `subscription_status`, `near_limit`.
    entitlements: crate::entitlement::EntitlementsHandle,
    /// Tables of the modules (for deleting a tenant for good); `None` when not attached.
    setup: Option<super::moves::MoveSetup>,
    /// Tenant keys: erasing a tenant destroys its key; `None` when not attached.
    data_keys: Option<crate::security::keys::DataKeys>,
    /// How often a running provisioning renews its stamp ([`PROVISION_RENEW`]; shorter in tests).
    provision_renew: std::time::Duration,
}

impl std::fmt::Debug for TenantAdmin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenantAdmin").finish_non_exhaustive()
    }
}

fn now() -> Timestamp {
    Timestamp::now()
}

/// How long a provisioning stamp (`updated_at` of a `provisioning` tenant) keeps an erasure away: longer than any
/// seeding; a provisioning that stopped can be erased once it has passed.
pub(crate) const PROVISION_LEASE: std::time::Duration = std::time::Duration::from_secs(600);

/// How often a provisioning renews its stamp while seeding: well under [`PROVISION_LEASE`], so a live provisioning
/// never looks stopped however long its seeding takes.
const PROVISION_RENEW: std::time::Duration = std::time::Duration::from_secs(120);

/// What renewing a provisioning lease found.
enum Renewed {
    /// Still provisioning: stamped again.
    Held,
    /// Provisioned meanwhile (another provisioning finished).
    Active,
    /// Set aside or otherwise no longer provisioning: the refusal.
    Refused(Error),
}

pub(super) fn is_slug(slug: &str) -> bool {
    (1..=63).contains(&slug.len())
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl TenantAdmin {
    pub(crate) fn new(registry: DatabaseRegistry, seeds: Seeds, outbox: Outbox) -> Self {
        TenantAdmin {
            registry,
            seeds,
            outbox,
            entitlements: Default::default(),
            setup: None,
            data_keys: None,
            provision_renew: PROVISION_RENEW,
        }
    }

    #[cfg(test)]
    pub(super) fn with_provision_renew(mut self, every: std::time::Duration) -> Self {
        self.provision_renew = every;
        self
    }

    /// Tenant keys: erasing a tenant destroys its key (crypto-shredding).
    pub(crate) fn with_data_keys(mut self, keys: crate::security::keys::DataKeys) -> Self {
        self.data_keys = Some(keys);
        self
    }

    pub(super) fn data_keys(&self) -> Option<&crate::security::keys::DataKeys> {
        self.data_keys.as_ref()
    }

    /// Tables of the modules, for deleting a tenant for good.
    pub(crate) fn with_setup(mut self, setup: super::moves::MoveSetup) -> Self {
        self.setup = Some(setup);
        self
    }

    pub(super) fn setup(&self) -> Result<&super::moves::MoveSetup, Error> {
        self.setup.as_ref().ok_or_else(|| Error::internal("tenant deletion is not set up"))
    }

    pub(super) fn registry(&self) -> &DatabaseRegistry {
        &self.registry
    }

    pub(super) fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    /// Subscription and limits for the tenant-list filters.
    pub(crate) fn with_entitlements(
        mut self,
        entitlements: crate::entitlement::EntitlementsHandle,
    ) -> Self {
        self.entitlements = entitlements;
        self
    }

    fn control(&self) -> &crate::database::Database {
        self.registry.control()
    }

    async fn placement_names(&self) -> Result<Vec<PlacementRow>, Error> {
        plane(self.control()).read().find::<PlacementRow>().all().await
    }

    async fn describe(&self, row: TenantRow) -> Result<Tenant, Error> {
        let placements = self.placement_names().await?;
        Ok(describe(row, &placements))
    }

    /// Tenant `id` from the latest committed rows (state that decides a write).
    async fn latest(&self, id: Uuid) -> Result<TenantRow, Error> {
        plane(self.control())
            .read_latest()
            .find::<TenantRow>()
            .filter(TenantRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::tenant_not_found(&id.to_string()))
    }

    /// Stamps `updated_at` of tenant `row` while it is still `provisioning` and unchanged since `row` was read: the
    /// provisioning lease an erasure respects ([`PROVISION_LEASE`]). Changed meanwhile (set aside to be erased):
    /// the refusal of [`Self::provisioned`] for its current status.
    async fn hold_provisioning(&self, row: &TenantRow) -> Result<TenantRow, Error> {
        let at = now();
        let tx = plane(self.control()).begin_write().await?;
        let held = tx
            .update::<TenantRow>()
            .set(TenantRow::UPDATED_AT, at)
            .filter(TenantRow::ID.eq(row.id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()))
            .filter(TenantRow::UPDATED_AT.eq(row.updated_at))
            .exec()
            .await?;
        tx.commit().await?;
        if held == 0 {
            let now = self.latest(row.id).await?;
            if now.status == TenantStatus::Provisioning.as_str() {
                // Một lượt dựng khác vừa đóng dấu cùng lúc: lượt này không bắt đầu (lượt bắt đầu sau lúc đó vẫn có thể
                // chạy chồng — gieo chạy lại an toàn).
                return Err(errors::tenant_status_locked(
                    &now.status,
                    TenantStatus::Active.as_str(),
                ));
            }
            self.provisioned(now).await?;
            return Err(Error::internal("tenant provisioned meanwhile"));
        }
        Ok(TenantRow { updated_at: at, ..row.clone() })
    }

    /// Runs `work` while renewing the provisioning stamp of tenant `id` every `provision_renew`: an erasure waits for
    /// a live provisioning however long it takes. A renewal that finds the tenant set aside (to be erased) stops
    /// `work` and returns the refusal of [`Self::provisioned`]; one that fails for another reason (database busy) is
    /// retried at the next tick — the lease lasts several ticks.
    //
    // `select!` chạy song song cả hai: `work` vẫn được chạy tiếp trong lúc lần làm mới chờ kết nối ghi (SQLite chỉ có
    // một kết nối ghi — dừng `work` lúc nó đang giữ transaction thì lần làm mới chờ mãi). `work` xong thì trả kết quả;
    // lần làm mới thấy khách bị bỏ dở thì bỏ (drop) `work` — huỷ nó, transaction đang mở của nó tự rollback.
    async fn renewing<T>(
        &self,
        id: Uuid,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let renew = async {
            loop {
                tokio::time::sleep(self.provision_renew).await;
                match self.renew_provisioning(id).await {
                    Ok(Renewed::Held) => {}
                    // Lượt dựng khác vừa xong: không còn gì để giữ; chờ `work` xong (gieo chạy lại an toàn).
                    Ok(Renewed::Active) => std::future::pending::<()>().await,
                    Ok(Renewed::Refused(error)) => return Err::<T, Error>(error),
                    Err(error) => {
                        tracing::warn!(tenant_id = %id, code = error.code(), "renewing a provisioning lease failed; retrying");
                    }
                }
            }
        };
        tokio::select! {
            done = work => done,
            failed = renew => failed,
        }
    }

    /// Stamps `updated_at` of tenant `id` again while it is still `provisioning` (whoever stamped it last: a `PATCH`
    /// of its name, or another provisioning of it, does not stop this one — seeding is safe to run again).
    async fn renew_provisioning(&self, id: Uuid) -> Result<Renewed, Error> {
        let tx = plane(self.control()).begin_write().await?;
        let held = tx
            .update::<TenantRow>()
            .set(TenantRow::UPDATED_AT, now())
            .filter(TenantRow::ID.eq(id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()))
            .exec()
            .await?;
        tx.commit().await?;
        if held > 0 {
            return Ok(Renewed::Held);
        }
        Ok(match self.provisioned(self.latest(id).await?).await {
            Ok(_) => Renewed::Active,
            Err(refused) => Renewed::Refused(refused),
        })
    }

    /// `None`: tenant `row` is still provisioning. An active tenant is already provisioned (returned as is); any other
    /// status is refused (deleted / merged / abandoned: final; suspended, maintenance…: never activated by
    /// provisioning).
    async fn provisioned(&self, row: TenantRow) -> Result<Option<Tenant>, Error> {
        match TenantStatus::parse(&row.status) {
            Some(TenantStatus::Provisioning) => Ok(None),
            Some(TenantStatus::Active) => Ok(Some(self.describe(row).await?)),
            Some(status) if status.is_final() => Err(errors::tenant_status_final(&row.status)),
            _ => Err(errors::tenant_status_locked(&row.status, TenantStatus::Active.as_str())),
        }
    }

    async fn find(&self, id: Uuid) -> Result<TenantRow, Error> {
        plane(self.control())
            .read()
            .find::<TenantRow>()
            .filter(TenantRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::tenant_not_found(&id.to_string()))
    }

    async fn find_slug(&self, slug: &str) -> Result<TenantRow, Error> {
        plane(self.control())
            .read()
            .find::<TenantRow>()
            .filter(TenantRow::SLUG.eq(slug.to_owned()))
            .one()
            .await?
            .ok_or_else(|| errors::tenant_not_found(slug))
    }

    /// A tenant by ID or slug.
    pub async fn get(&self, id_or_slug: &str) -> Result<Tenant, Error> {
        let row = match id_or_slug.parse::<Uuid>() {
            Ok(id) => self.find(id).await?,
            Err(_) => self.find_slug(id_or_slug).await?,
        };
        self.describe(row).await
    }

    /// Creates a tenant then provisions it (seeds every module's data); `single` mode: `tenant_single_mode`.
    pub async fn create(&self, actor: Actor, input: NewTenant) -> Result<Tenant, Error> {
        if self.registry.mode() == TenancyMode::Single {
            return Err(errors::tenant_single_mode());
        }
        let slug = input.slug.trim().to_owned();
        let name = input.name.trim().to_owned();
        let mut problems = Vec::new();
        if !is_slug(&slug) {
            problems.push(FieldError::new(
                "slug",
                "invalid",
                "must be 1 to 63 lower-case letters, digits and `-`, not starting or ending with `-`",
            ));
        }
        if name.is_empty() || name.chars().count() > 200 {
            problems.push(FieldError::new("name", "length", "must be 1 to 200 characters long"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let placements = self.placement_names().await?;
        let placement = match input.placement.as_deref() {
            None => MAIN_PLACEMENT.as_uuid(),
            Some(wanted) => {
                let found = placements
                    .iter()
                    .find(|placement| placement.name == wanted)
                    .ok_or_else(|| errors::tenant_placement_not_found(wanted))?;
                // Gieo dữ liệu vào placement thiếu bảng sẽ hỏng giữa chừng: báo cách sửa trước.
                if found.id != MAIN_PLACEMENT.as_uuid() && found.schema_state != "ready" {
                    return Err(errors::tenant_placement_behind(wanted));
                }
                found.id
            }
        };
        if let Some(parent) = input.parent_id {
            self.find(parent).await?;
        }
        let plane = plane(self.control());
        let taken = plane
            .read()
            .find::<TenantRow>()
            .filter(TenantRow::SLUG.eq(slug.clone()))
            .exists()
            .await?;
        if taken {
            return Err(errors::tenant_slug_taken(&slug));
        }
        let now = now();
        let id = Uuid::now_v7();
        let row = TenantRow {
            id,
            slug: slug.clone(),
            name,
            status: TenantStatus::Provisioning.as_str().to_owned(),
            parent_id: input.parent_id,
            placement_id: placement,
            created_at: now,
            updated_at: now,
            read_only: false,
        };
        // Hai yêu cầu cùng slug cùng lúc: khoá unique của bảng chặn bên sau.
        let tx = plane.begin_write().await?;
        tx.insert(row).exec().await.map_err(|error| {
            if crate::db::is_unique_violation(&error) {
                errors::tenant_slug_taken(&slug)
            } else {
                error
            }
        })?;
        tx.commit().await?;
        tracing::info!(tenant_id = %id, slug = %slug, "tenant created; provisioning");
        self.provision_id(actor, id).await
    }

    /// Reprovisions tenant `id_or_slug` that is `provisioning` (safe to rerun; an `active` tenant is seeded again
    /// and stays active). Any other status is refused: `tenant_status_final` (deleted, merged, abandoned) or
    /// `tenant_status_locked`.
    pub async fn provision(&self, actor: Actor, id_or_slug: &str) -> Result<Tenant, Error> {
        let row = match id_or_slug.parse::<Uuid>() {
            Ok(id) => self.latest(id).await?,
            Err(_) => self.find_slug(id_or_slug).await?,
        };
        self.provision_id(actor, row.id).await
    }

    async fn provision_id(&self, actor: Actor, id: Uuid) -> Result<Tenant, Error> {
        let tenant_id = TenantId::from_uuid(id);
        self.registry.invalidate(tenant_id);
        // Chỉ khách đang dựng hay đã dựng xong mới gieo dữ liệu: khách đã xoá / đã gộp / bị
        // bỏ dở (tạm khoá để xoá hẳn) thì dòng mới của nó không còn ai xoá. Đọc bản vừa commit (quyết định một lần ghi).
        // Khách đã dựng xong (`active`) thì gieo lại được (seed chạy lại an toàn), như trước.
        let before = self.latest(id).await?;
        self.provisioned(before.clone()).await?;
        // Khách đang dựng: giữ "lease" (đóng dấu `updated_at`, làm mới định kỳ trong lúc gieo) — xoá hẳn không bỏ
        // dở khách có dấu mới (`PROVISION_LEASE`), và lượt dựng không chạy tiếp khi khách đã bị bỏ dở.
        let provisioning = before.status == TenantStatus::Provisioning.as_str();
        if provisioning {
            self.hold_provisioning(&before).await?;
        }
        let context = self.registry.tenant(tenant_id).await?;
        let seeding = self.seeds.seed_tenant(&self.registry, &context, |_, error| error);
        if provisioning {
            self.renewing(id, seeding).await?;
        } else {
            seeding.await?;
        }
        let row = self.latest(id).await?;
        let row = match self.provisioned(row.clone()).await? {
            Some(done) => return Ok(done),
            None => row,
        };
        // Gieo xong: đóng dấu lại trước khi tạo khoá (có thể gọi nhà cung cấp khoá qua mạng).
        let row = self.hold_provisioning(&row).await?;
        // Có kho khoá thì khách mới có tenant key ngay (không phải chạy lại `autoxide keys init`), trước khi phục vụ.
        // Gọi ngoài transaction ghi; chạy lại `provision` an toàn (không bao giờ thay khoá đã ghi nhận).
        if let Some(keys) = self.data_keys()
            && keys.store().is_some()
        {
            keys.init_tenant(context.database(), tenant_id).await?;
        }
        let row = TenantRow {
            status: TenantStatus::Active.as_str().to_owned(),
            updated_at: now(),
            ..row
        };
        let tx = plane(self.control()).begin_write().await?;
        // Chỉ khi khách vẫn `provisioning`: bị tạm khoá rồi xoá hẳn trong lúc tạo khoá thì không ghi đè thành `active`.
        let activated = tx
            .update::<TenantRow>()
            .set(TenantRow::STATUS, row.status.clone())
            .set(TenantRow::UPDATED_AT, row.updated_at)
            .filter(TenantRow::ID.eq(id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()))
            .exec()
            .await?;
        tx.commit().await?;
        self.registry.invalidate(tenant_id);
        if activated == 0 {
            // Trạng thái đổi giữa chừng (khách bị bỏ dở để xoá hẳn): báo lỗi, không coi là đã dựng xong.
            let now = self.latest(id).await?;
            return match self.provisioned(now).await? {
                Some(done) => Ok(done),
                None => Err(Error::internal("tenant still provisioning after activation")),
            };
        }
        let tenant = self.describe(row).await?;
        let context = self.registry.tenant(tenant_id).await?;
        let event = TenantCreated(TenantChanged {
            before: None,
            after: Some(tenant.clone()),
            reason: None,
        });
        self.outbox
            .record(
                &crate::db::Raw::of(context.database().write()),
                &context,
                actor,
                Some(subject(id)),
                &event,
            )
            .await?;
        tracing::info!(tenant_id = %id, "tenant provisioned");
        Ok(tenant)
    }

    /// Changes the name, status (`active` / `suspended`) or read-only flag of tenant `id`.
    pub async fn update(
        &self,
        actor: Actor,
        id: Uuid,
        changes: TenantChanges,
        expected: Option<Timestamp>,
    ) -> Result<Tenant, Error> {
        // Bản vừa commit (không phải bản sao có thể trễ): trạng thái đọc ở đây quyết định có được ghi không.
        let row = self.latest(id).await?;
        // Trạng thái cuối: dữ liệu đã xoá, đã sang khách nhận khi gộp, hay khách dựng dở đã bị bỏ để xoá hẳn — mở lại
        // thì khách "sống" mà không có dữ liệu (hay hai khách cùng giữ một dữ liệu); đổi tên, chỉ đọc cũng không còn
        // nghĩa.
        let current = TenantStatus::parse(&row.status);
        if current.is_some_and(TenantStatus::is_final) {
            return Err(errors::tenant_status_final(&row.status));
        }
        if expected.is_some_and(|expected| expected != row.updated_at) {
            return Err(crate::version::changed());
        }
        // Dữ liệu của khách đang được chép: đổi gì (kể cả mở lại) cũng ghi vào database cũ.
        if row.status == TenantStatus::Moving.as_str() {
            return Err(errors::tenant_moving());
        }
        let mut problems = Vec::new();
        let name = changes.name.map(|name| name.trim().to_owned());
        if name.as_ref().is_some_and(|name| name.is_empty() || name.chars().count() > 200) {
            problems.push(FieldError::new("name", "length", "must be 1 to 200 characters long"));
        }
        let status = changes.status.as_deref().map(TenantStatus::parse);
        match status {
            Some(Some(TenantStatus::Active | TenantStatus::Suspended)) | None => {}
            Some(_) => problems.push(FieldError::new(
                "status",
                "invalid",
                "must be `active` or `suspended`",
            )),
        }
        // Chỉ khách `active` / `suspended` đổi trạng thái tay được. Khách `provisioning` thành `active` chỉ qua
        // `provision` (dữ liệu đầu, khoá) — kể cả đi vòng qua `suspended`; bỏ dở thì xoá hẳn thẳng. Khách
        // `maintenance` do lượt tách / gộp giữ, đổi tay làm lượt đó hỏng.
        if let Some(Some(wanted)) = status
            && !matches!(current, Some(TenantStatus::Active | TenantStatus::Suspended))
        {
            return Err(errors::tenant_status_locked(&row.status, wanted.as_str()));
        }
        if id == DEFAULT_TENANT.as_uuid() && status == Some(Some(TenantStatus::Suspended)) {
            problems.push(FieldError::new(
                "status",
                "invalid",
                "the platform tenant cannot be suspended",
            ));
        }
        // Khách nền tảng chỉ đọc thì không ai gỡ được qua API (nhân sự nền tảng sống ở đó).
        if id == DEFAULT_TENANT.as_uuid() && changes.read_only == Some(true) {
            problems.push(FieldError::new(
                "read_only",
                "invalid",
                "the platform tenant cannot be made read-only",
            ));
        }
        let reason = changes
            .reason
            .map(|reason| reason.trim().to_owned())
            .filter(|reason| !reason.is_empty());
        if reason.as_ref().is_some_and(|reason| reason.chars().count() > 500) {
            problems.push(FieldError::new("reason", "length", "must be 1 to 500 characters long"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let before = self.describe(row.clone()).await?;
        let tx = plane(self.control()).begin_write().await?;
        let mut update = tx.update::<TenantRow>().set(TenantRow::UPDATED_AT, now());
        if let Some(name) = name {
            update = update.set(TenantRow::NAME, name);
        }
        if let Some(Some(status)) = status {
            update = update.set(TenantRow::STATUS, status.as_str().to_owned());
        }
        if let Some(read_only) = changes.read_only {
            update = update.set(TenantRow::READ_ONLY, read_only);
        }
        // Đúng phiên bản và trạng thái đã đọc (ghi trong điều kiện `UPDATE`): hai người sửa cùng lúc không đè nhau, và
        // khách vừa bị gộp / xoá / bỏ dở giữa lúc đọc và lúc ghi không bị mở lại.
        let updated = update
            .filter(TenantRow::ID.eq(id))
            .filter(TenantRow::UPDATED_AT.eq(before.updated_at))
            .filter(TenantRow::STATUS.eq(row.status.clone()))
            .exec()
            .await?;
        tx.commit().await?;
        if updated == 0 {
            // Thua cuộc đua: khách vừa thành trạng thái cuối (gộp, xoá hẳn, bỏ dở) thì nói rõ, không chỉ "đã đổi".
            let now = self.latest(id).await?;
            if TenantStatus::parse(&now.status).is_some_and(TenantStatus::is_final) {
                return Err(errors::tenant_status_final(&now.status));
            }
            return Err(crate::version::changed());
        }
        let tenant_id = TenantId::from_uuid(id);
        self.registry.invalidate(tenant_id);
        let after = self.get(&id.to_string()).await?;
        let context = self.registry.tenant(tenant_id).await?;
        let event = TenantUpdated(TenantChanged {
            before: Some(before),
            after: Some(after.clone()),
            reason,
        });
        self.outbox
            .record(
                &crate::db::Raw::of(context.database().write()),
                &context,
                actor,
                Some(subject(id)),
                &event,
            )
            .await?;
        tracing::info!(
            tenant_id = %id,
            status = %after.status,
            read_only = after.read_only,
            "tenant updated"
        );
        Ok(after)
    }

    /// Every placement, by name.
    pub async fn placements(&self) -> Result<Vec<Placement>, Error> {
        let mut rows = self.placement_names().await?;
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        let mut all = Vec::with_capacity(rows.len());
        for row in rows {
            all.push(describe_placement(&self.registry, row).await);
        }
        Ok(all)
    }
}

fn subject(id: Uuid) -> String {
    format!("kernel.tenant:{id}")
}

// --- Migration ------------------------------------------------------------------------------
