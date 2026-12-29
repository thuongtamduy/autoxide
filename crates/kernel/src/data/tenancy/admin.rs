//! Tenant management: create, seed initial
//! data, view, suspend / resume; the caller's current tenant.
//!
//! - Creating a tenant: writes `kernel_tenants` with status `provisioning` → calls the `TenantSeed` of
//!   every module in registration order (seeds the `admin` role, lock rows, the head of the audit chain...)
//!   → `active`. If it fails midway the tenant stays `provisioning`; `autoxide tenant provision <slug>`
//!   reruns it (every step is safe to rerun). The new tenant of a split that is not finished is provisioned by the
//!   split itself: provisioning it by hand is refused (`tenancy.relocation_in_progress`). `kernel.tenant_created`
//!   is recorded at the platform tenant, in the transaction that activates the tenant.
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

pub(crate) const TENANT_CREATED: EventInfo = EventInfo::of::<TenantCreated>(
    "A tenant was created and is ready to use (recorded at the platform tenant).",
);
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
        self.mark_dormant(registry, tenant).await?;
        for seed in self.all() {
            Self::seed_module(seed, tenant, &wrap).await?;
        }
        Ok(())
    }

    /// The first part of [`seed_tenant`](Self::seed_tenant): marks the modules turned off.
    pub(super) async fn mark_dormant(
        &self,
        registry: &DatabaseRegistry,
        tenant: &TenantContext,
    ) -> Result<(), Error> {
        super::dormant_seeds::mark(registry, self.dormant(), tenant.id()).await
    }

    /// One module's part of [`seed_tenant`](Self::seed_tenant), for a caller with something to ask between two modules.
    pub(super) async fn seed_module(
        (module, seed): &NamedSeed,
        tenant: &TenantContext,
        wrap: &impl Fn(&'static str, Error) -> Error,
    ) -> Result<(), Error> {
        seed.seed(tenant).await.map_err(|error| {
            tracing::error!(module, tenant_id = %tenant.id(), error = %error, "seeding a tenant failed");
            wrap(module, error)
        })
    }
}

/// The caller is platform-tenant staff, working inside the platform tenant itself.
//
// Kiểm khách, không chỉ permission: admin của khách nào cũng có mọi permission trong khách mình, nên permission một
// mình không tách được nhân sự nền tảng khỏi admin khách.
pub fn require_platform(principal: &Principal) -> Result<(), Error> {
    if principal.tenant_id() == DEFAULT_TENANT && principal.operator_from().is_none() {
        Ok(())
    } else {
        Err(errors::tenant_platform_only())
    }
}

mod keys;
mod list;
mod placement_list;
mod provision;
#[cfg(test)]
mod provision_tests;
mod rest;
pub(crate) mod view;
use provision::PROVISION_RENEW;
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
    /// The ids of the tenant's ancestors, root first, then its own (see [`tenant_path`]).
    pub path: String,
}

// Đường dẫn trong cây khách: id (32 chữ hex thường, không gạch) của từng tổ tiên từ gốc xuống, rồi id của chính khách,
// nối liền. Mỗi đoạn dài cố định nên con cháu của khách có đường dẫn `P` là đúng các dòng có đường dẫn bắt đầu bằng
// `P` và dài hơn: một khoảng liên tục của index `(path, id)` — trang keyset của con cháu không cần đi từng tầng.
/// The path of tenant `id` under a parent whose path is `parent` (`None`: a tenant with no parent).
pub(crate) fn tenant_path(parent: Option<&str>, id: Uuid) -> String {
    format!("{}{}", parent.unwrap_or(""), id.simple())
}

// Trần độ sâu cây khách. Đường dẫn dài 32 ký tự mỗi tầng; index `(path, id)` của Postgres giới hạn một khoá B-tree
// khoảng 2700 byte (~84 tầng), quá thì ghi lỗi giữa chừng. 32 tầng (đường dẫn 1024 byte) xa ngưỡng đó, mà dư cho mọi cây
// thật (tập đoàn → công ty → chi nhánh … hiếm khi quá chục tầng). Kiểm ở service khi tạo khách, tách giữ cha, gộp.
/// Most levels the tenant tree has, the root tenant included: a tenant at this level cannot get a child.
pub(crate) const MAX_TENANT_DEPTH: usize = 32;

/// The ids in a well-formed tenant path (see [`tenant_path`]), root first.
pub(crate) fn path_ids(path: &str) -> Result<Vec<Uuid>, Error> {
    path.as_bytes()
        .chunks(32)
        .map(|segment| {
            std::str::from_utf8(segment)
                .ok()
                .and_then(|segment| Uuid::try_parse(segment).ok())
                .ok_or_else(|| Error::internal(format!("tenant path `{path}` is not well-formed")))
        })
        .collect()
}

/// How many tenants a path holds: the tenant's level in the tree (a tenant with no parent is level 1).
pub(crate) const fn path_depth(path: &str) -> usize {
    path.len() / 32
}

/// Rows strictly below the tenant whose path is `path` (its descendants, not itself).
pub(crate) fn below(path: &str) -> crate::db::Cond<TenantRow> {
    // Khoảng `(path, path + "g")` cho index (mọi ký tự của đường dẫn là chữ hex, nhỏ hơn `g`); `starts_with_verbatim`
    // giữ đúng nghĩa "bắt đầu bằng" dù collation của database có so chuỗi khác thứ tự byte.
    crate::db::Cond::all()
        .with(TenantRow::PATH.gt(path.to_owned()))
        .with(TenantRow::PATH.lt(format!("{path}g")))
        .with(TenantRow::PATH.starts_with_verbatim(path))
}

/// The path of tenant `id` as `handle` sees it; `None` when there is no such tenant, or when its path is not a
/// well-formed path (never the empty prefix, which [`below`] would read as "every tenant").
pub(crate) async fn path_of(
    handle: &impl crate::db::Queries,
    id: Uuid,
) -> Result<Option<String>, Error> {
    let row = handle.find::<TenantRow>().filter(TenantRow::ID.eq(id)).one().await?;
    // Đường dẫn rỗng (cột mới có mặc định `''`) hay sai độ dài: coi như không có khách — `below("")` sẽ khớp mọi khách.
    Ok(row.map(|row| row.path).filter(|path| !path.is_empty() && path.len() % 32 == 0))
}

/// Locks the tenant tree until the end of `transaction`: every write that reads a tenant's path and then writes
/// another row's path (a tenant created under a parent, a split that keeps its parent, a merge that moves a branch)
/// takes it first, so they run one after another. Call it before reading any path. The lock is the row of the
/// platform tenant, which always exists (Postgres `FOR UPDATE`; on SQLite the write transaction already holds the
/// whole database).
// Postgres chạy READ COMMITTED: không khoá thì tạo khách dưới X đọc đường dẫn cũ của X trong lúc một lần gộp đang dời
// X, rồi ghi đường dẫn cũ — khách mới lạc khỏi cây mãi. Mỗi câu sau khi có khoá đọc bản đã commit mới nhất.
pub(crate) async fn lock_tree<A: crate::db::Access>(
    transaction: &crate::db::Tx<A>,
) -> Result<(), Error> {
    transaction
        .find::<TenantRow>()
        .for_update()
        .filter(TenantRow::ID.eq(DEFAULT_TENANT.as_uuid()))
        .one()
        .await?;
    Ok(())
}

/// Holds tenant `id` as the parent of a new one until the end of `transaction`: refused once the tenant is merged,
/// deleted, set aside to be deleted or being erased, and before it is set up. Take it after the lock of the tenant tree.
//
// Gộp dời các khách con sang khách nhận ngay trong transaction đổi trạng thái: khách con ghi sau đó dưới khách đã gộp
// thì không ai dời nữa. Khoá dòng vì xoá hẳn đổi trạng thái mà không khoá cây. Khách của một lượt tách còn dựng dở thì bị bỏ
// khi lượt hỏng, khách con dưới nó sẽ mồ côi.
async fn hold_parent<A: crate::db::Access>(
    transaction: &crate::db::Tx<A>,
    id: Uuid,
) -> Result<(), Error> {
    let row = transaction
        .find::<TenantRow>()
        .for_update()
        .filter(TenantRow::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| errors::tenant_not_found(&id.to_string()))?;
    let status = TenantStatus::parse(&row.status);
    if status.is_none_or(|status| status.is_final() || status == TenantStatus::Provisioning) {
        return Err(errors::tenant_parent_unavailable(&row.slug, &row.status));
    }
    // Khách không phục vụ mà có bên giữ lease: đang bị xoá hẳn.
    if status != Some(TenantStatus::Active)
        && super::lease::is_held(&transaction.transaction, id).await?
    {
        return Err(errors::tenant_provisioning_busy());
    }
    Ok(())
}

/// Holds placement `id` as it is until the end of `transaction`, for a transaction that puts a tenant on it: whoever
/// changes the placement only while it has no tenant (`Placements::set_storage`) locks the same row, counts, then
/// writes, so the two run one after the other. Several tenants may be put on one placement at the same time (a
/// shared lock). Refused like at the first check when the placement went away or fell behind meanwhile. `main` never
/// changes. Take it before the lock of the tenant tree and those of tenants.
//
// Đếm rồi ghi mà không khoá: lệnh đổi nơi lưu file thấy "chưa có khách", khách vào ngay sau đó, và file của khách nằm ở
// nơi lưu cũ không ai đọc nữa.
pub(crate) async fn hold_placement<A: crate::db::Access>(
    transaction: &crate::db::Tx<A>,
    id: Uuid,
) -> Result<(), Error> {
    if id == MAIN_PLACEMENT.as_uuid() {
        return Ok(());
    }
    let row = transaction
        .find::<PlacementRow>()
        .for_share()
        .filter(PlacementRow::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| errors::tenant_placement_not_found(&id.to_string()))?;
    if row.schema_state != SchemaState::Ready.as_str() {
        return Err(errors::tenant_placement_behind(&row.name));
    }
    Ok(())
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
    /// Events of a tenant recorded in the transaction that changes its row.
    events: super::control_events::ControlEvents,
    /// Plans and limits (the entitlements provider): filters `subscription_status`, `near_limit`.
    entitlements: crate::entitlement::EntitlementsHandle,
    /// Tables of the modules (for deleting a tenant for good); `None` when not attached.
    setup: Option<super::moves::MoveSetup>,
    /// Tenant keys: erasing a tenant destroys its key; `None` when not attached.
    data_keys: Option<crate::security::keys::DataKeys>,
    /// How often a running provisioning renews its lease ([`PROVISION_RENEW`]; shorter in tests).
    provision_renew: std::time::Duration,
}

impl std::fmt::Debug for TenantAdmin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenantAdmin").finish_non_exhaustive()
    }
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
            events: super::control_events::ControlEvents::new(registry.clone(), outbox.clone()),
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
        let now = Timestamp::now();
        let id = Uuid::now_v7();
        // Hai yêu cầu cùng slug cùng lúc: khoá unique của bảng chặn bên sau.
        let tx = plane.begin_write().await?;
        hold_placement(&tx, placement).await?;
        // Đường dẫn của cha đọc sau khoá cây, trong cùng transaction ghi: không lệch với lần dời cây (gộp khách) xen giữa.
        let parent_path = match input.parent_id {
            None => None,
            Some(parent) => {
                lock_tree(&tx).await?;
                hold_parent(&tx, parent).await?;
                let path = path_of(&tx, parent)
                    .await?
                    .ok_or_else(|| errors::tenant_not_found(&parent.to_string()))?;
                // Kiểm dưới khoá cây: một lần gộp xen giữa có thể đã dời cha xuống sâu hơn.
                if path_depth(&path) >= MAX_TENANT_DEPTH {
                    return Err(errors::tenant_too_deep(MAX_TENANT_DEPTH));
                }
                Some(path)
            }
        };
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
            path: tenant_path(parent_path.as_deref(), id),
        };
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
        crate::version::require(row.updated_at, expected)?;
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
        // Tên placement đọc TRƯỚC transaction ghi: `before` và `after` của event dùng chung.
        let placements = self.placement_names().await?;
        let before = describe(row.clone(), &placements);
        let plane = plane(self.control());
        let tx = plane.begin_write().await?;
        let mut update = tx.update::<TenantRow>().set(TenantRow::UPDATED_AT, Timestamp::now());
        if let Some(name) = name {
            update = update.set(TenantRow::NAME, name);
        }
        if let Some(Some(status)) = status {
            update = update.set(TenantRow::STATUS, status.as_str().to_owned());
        }
        if let Some(read_only) = changes.read_only {
            update = update.set(TenantRow::READ_ONLY, read_only);
        }
        // Đúng bản đã đọc (ghi trong điều kiện `UPDATE`): hai người sửa cùng lúc không đè nhau (`before` của event là
        // đúng bản bị ghi đè), và khách vừa bị gộp / xoá / bỏ dở giữa lúc đọc và lúc ghi không bị mở lại. So các trường
        // lệnh này đổi được cùng trạng thái (đổi placement, khách cha đi kèm trạng thái `moving` / `maintenance`), không
        // so `updated_at` (lệnh sửa tên không đua với lệnh khác chỉ đổi `updated_at`). Có `If-Match` thì so cả
        // `updated_at` (người gọi đòi đúng phiên bản đó).
        let mut update = update
            .filter(TenantRow::ID.eq(id))
            .filter(TenantRow::STATUS.eq(row.status.clone()))
            .filter(TenantRow::NAME.eq(row.name.clone()))
            .filter(TenantRow::READ_ONLY.eq(row.read_only));
        if expected.is_some() {
            update = update.filter(TenantRow::UPDATED_AT.eq(row.updated_at));
        }
        let after_status = status.flatten();
        let updated = update.exec().await?;
        if updated == 0 {
            tx.rollback().await?;
            // Thua cuộc đua: khách vừa thành trạng thái cuối (gộp, xoá hẳn, bỏ dở) thì nói rõ, không chỉ "đã đổi".
            let now = self.latest(id).await?;
            if TenantStatus::parse(&now.status).is_some_and(TenantStatus::is_final) {
                return Err(errors::tenant_status_final(&now.status));
            }
            return Err(crate::version::changed());
        }
        // Mở lại khách: lần xoá hẳn đang giữ khách thì phải chờ (dữ liệu có thể đã xoá dở); lần xoá đã treo quá hạn thì mất
        // khách luôn, để nó không xoá tiếp khi khách lại bị tạm khoá sau này.
        let reopened = row.status == TenantStatus::Suspended.as_str()
            && after_status == Some(TenantStatus::Active);
        if reopened && !super::lease::end_lapsed(&tx.transaction, id).await? {
            tx.rollback().await?;
            return Err(errors::tenant_provisioning_busy());
        }
        // Đọc qua chính transaction: kết quả và `after` của event là đúng bản vừa ghi.
        let after = tx
            .find::<TenantRow>()
            .filter(TenantRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::tenant_not_found(&id.to_string()))?;
        let after = describe(after, &placements);
        let tenant_id = TenantId::from_uuid(id);
        let event = TenantUpdated(TenantChanged {
            before: Some(before),
            after: Some(after.clone()),
            reason,
        });
        // Event cùng transaction với thay đổi: ai khoá khách, vì sao, luôn có trong nhật ký — kể cả khi database riêng của
        // khách đang hỏng, đúng lúc người vận hành hay phải khoá khách nhất.
        self.events.record(&tx, tenant_id, actor, subject(id), &event).await?;
        tx.commit().await?;
        self.registry.invalidate(tenant_id);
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
