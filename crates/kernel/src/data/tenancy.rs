//! Multi-tenancy foundation: one installation serves many **customers** (tenants) whose
//! data never mixes.
//!
//! - [`TenantId`]: the tenant's ID. [`DEFAULT_TENANT`] is the default tenant, which is also the platform tenant
//!   where the operator's accounts live; the data of an older installation belongs to it.
//! - [`TenantContext`]: the tenant of a request / job / event, with the database that holds the tenant's data.
//!   Every service function that touches tenant-level data takes it and gets the database through
//!   [`TenantContext::database`], so forgetting the tenant leaves no database to query.
//! - [`DatabaseRegistry`]: the database registry: the control database (`DATABASE_URL`) and the placements
//!   (data locations: `shared` or `dedicated`), opened lazily, with a limit.
//! - Mode ([`TenancyMode`], `AUTOXIDE_TENANCY_MODE`): `single` (the default: one tenant, no extra query
//!   per request) or `multi`.
//! - A tenant's own domains ([`TenantDomains`], `domains.rs`): verified with a TXT record; a request
//!   to a verified domain goes straight to the tenant.
//! - The token in an email link that carries the tenant ([`link_token`], [`TenantDirectory::resolve_link_token`],
//!   [`OptionalTenant`]): clicking a link on the main domain still reaches the right tenant.
//!
//! The control-plane tables (`kernel_tenants`, `kernel_placements`, `kernel_tenant_domains`) are created by the
//! internal `kernel` module (`schema.rs`); they hold data only in the control database.

pub(crate) mod admin;
mod caller_scope;
pub(crate) mod config;
pub(crate) mod control_events;
pub(crate) mod country;
mod current;
pub(crate) mod directory;
pub(crate) mod domains;
pub(crate) mod dormant_seeds;
pub(crate) mod erasure;
pub(crate) mod errors;
pub(crate) mod exports;
mod fence;
mod hold;
pub(crate) mod lease;
pub(crate) mod link_token;
pub(crate) mod migration_runs;
pub(crate) mod org_settings;
pub(crate) mod org_tree;
mod placement_health;
pub(crate) mod placements;
pub(crate) mod registry;
pub(crate) mod request;
mod request_domain;
pub(crate) mod sandbox;
pub(crate) mod settings;
pub(crate) mod setup;
pub(crate) mod status;
pub(crate) mod stray_units;
mod verified_domains;

use crate::time::Timestamp;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::database::Database;
use crate::error::Error;

// Hạng ổn định (`xtask/stable-surface.txt`): ngữ cảnh khách, ID, cây tổ chức, khởi tạo dữ liệu khách mới, thiết lập
// theo khách, người gọi và phạm vi đơn vị của nguồn (`find`, `figures`), token trong link của thư và link theo khách, cửa sang khách khác, và `migration` (nâng bảng lên dạng theo khách).
pub use admin::TenantSeed;
pub use caller_scope::{CallerScope, UnitScope};
pub use directory::{CrossTenant, TenantDirectory};
pub use link_token::{OptionalTenant, link_token, split_link_token};
pub use org_tree::{OrgTree, root_of};
pub use request_domain::RequestDomain;
pub use settings::{
    ProposedSetting, SettingChanged, SettingGuard, SettingValue, SiteLinks, TenantSetting,
    TenantSettings, parsed_setting,
};

// Phần thử nghiệm (mở ra ngoài ở `crate::unstable::tenancy`) và nội bộ (`crate::host::tenancy`, chỉ binary dùng);
// ở đây chỉ những tên mã trong kernel gọi `tenancy::X`.
pub(crate) use admin::{
    PLACEMENTS_READ, Placement, TENANTS_MANAGE, TENANTS_READ, TenantAdmin, TenantChanges,
    require_platform,
};
pub(crate) use config::TenancyConfig;
pub(crate) use current::CurrentTenant;
pub(crate) use domains::{DOMAINS_MANAGE, DnsTxtLookup, TenantDomains, normalize_domain};
pub(crate) use erasure::{BeforeTenantErased, TENANTS_DELETE};
pub(crate) use exports::{DATA_EXPORT, TenantExports};
pub(crate) use migration_runs::PlacementMigrationQueue;

/// The `kernel.placements` check of `autoxide doctor`.
pub(crate) fn placement_health(
    registry: DatabaseRegistry,
) -> std::sync::Arc<dyn crate::doctor::Probe> {
    std::sync::Arc::new(placement_health::PlacementHealth { registry })
}
pub(crate) use org_settings::{OrgSetting, OrgSettingCatalog};
pub(crate) use org_tree::{OrgNodes, nearest};
pub(crate) use placements::{Placements, SchemaState};
pub(crate) use registry::{DatabaseRegistry, PLACEMENT_URL, WorkPlacement};
pub(crate) use registry::{PLACEMENT_READ_URL, PLACEMENT_STORAGE};
pub(crate) use request::{SignedInTenant, TENANT_HEADER, TenantHint};
pub(crate) use sandbox::{SANDBOXES_LIMIT, SANDBOXES_MANAGE, SANDBOXES_READ, TenantKind};
pub(crate) use settings::{PUBLIC_URL, SETTINGS_MANAGE, SettingSystem};
pub(crate) use status::{
    DEFAULT_TENANT, MAIN_PLACEMENT, NO_TENANT, PlacementId, PlacementKind, TenancyMode,
    TenantStatus, ensure_serving,
};

pub(crate) use config::read_setting;

/// Where the `kernel` module receives what every module provides once they have started (filled by
/// `Modules::start_in`): the seeders for new tenants, the DNS lookup, the organization tree, and what erasing, exporting
/// and backing up a tenant need.
pub(crate) struct Slots {
    pub(crate) seeds: admin::Seeds,
    pub(crate) dns: domains::DnsSlot,
    pub(crate) orgs: domains::OrgSlot,
    pub(crate) setup: setup::TenantSetup,
}

/// The ID of a tenant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TenantId(Uuid);

impl TenantId {
    /// The tenant with ID `id`.
    pub const fn from_uuid(id: Uuid) -> Self {
        TenantId(id)
    }

    /// The tenant's UUID (to write into the `tenant_id` column).
    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<TenantId> for Uuid {
    fn from(id: TenantId) -> Self {
        id.0
    }
}

/// The ID of a node in a tenant's organization tree. A domain can be attached to a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OrgId(Uuid);

impl OrgId {
    pub const fn from_uuid(id: Uuid) -> Self {
        OrgId(id)
    }

    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl fmt::Display for OrgId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// `true` since every module has moved to per-tenant data: the `multi` mode can be
/// enabled with `AUTOXIDE_TENANCY_MODE`.
pub(crate) const MULTI_TENANT_READY: bool = true;

/// The tenant of a request, job or event, with the database that holds the tenant's data. Cheap to clone
/// (inside is an `Arc`); two contexts are equal when they have the same tenant.
#[derive(Clone)]
pub struct TenantContext(Arc<Inner>);

#[derive(Clone)]
struct Inner {
    id: TenantId,
    slug: String,
    name: String,
    status: TenantStatus,
    placement: PlacementId,
    database: Database,
    /// Whether the placement has applied all migrations (`schema_state = ready`); if not, the tenant gets
    /// `tenant_maintenance`.
    schema_ready: bool,
    /// The placement's own file store (`autoxide placement storage`); `None`: the shared store.
    storage: Option<Arc<dyn crate::storage::Storage>>,
    /// Read-only (`kernel_tenants.read_only`): writes are blocked where the request's tenant is resolved.
    read_only: bool,
    /// Sandbox: the original tenant and the expiry; `None` for a real tenant.
    sandbox: Option<(TenantId, Option<Timestamp>)>,
    /// Until when version 0.9 let the tenant hold rows in common with another one (`kernel_tenants.data_shared_until`).
    data_shared_until: Option<Timestamp>,
    /// The request came from a page on this tenant's own verified domain (CORS).
    from_page_origin: bool,
    /// The server's root key, shared with the database registry that built the context (it fills the cell when the
    /// `kernel` module starts); `None` for a context built by hand (tests, tools).
    secret: Option<Arc<std::sync::OnceLock<crate::secret::SecretKey>>>,
}

impl TenantContext {
    // Hàm nhận / trả kiểu thử nghiệm (trạng thái khách, placement, kho file riêng, loại khách): công khai khi bật
    // `unstable` (`#[autoxide_macros::unstable_pub]`).
    /// Context of tenant `id` on `database` (built by the database registry and testkit; modules do not build
    /// it themselves). Kernel and test kit only: a module receives its tenant context, it never builds one.
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn new(
        id: TenantId,
        slug: impl Into<String>,
        name: impl Into<String>,
        status: TenantStatus,
        placement: PlacementId,
        database: Database,
    ) -> Self {
        TenantContext(Arc::new(Inner {
            id,
            slug: slug.into(),
            name: name.into(),
            status,
            placement,
            database,
            schema_ready: true,
            storage: None,
            read_only: false,
            sandbox: None,
            data_shared_until: None,
            from_page_origin: false,
            secret: None,
        }))
    }

    /// Same tenant, with files stored at `storage` (the placement's own store) instead of the shared store.
    /// Built by the database registry; tests build it to try a placement with its own store. Kernel and test kit
    /// only: a module never moves a tenant's files to another store.
    #[must_use]
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn with_storage(self, storage: Arc<dyn crate::storage::Storage>) -> Self {
        let inner = Arc::unwrap_or_clone(self.0);
        TenantContext(Arc::new(Inner { storage: Some(storage), ..inner }))
    }

    /// The own file store of the tenant's placement; `None`: the tenant uses the shared store.
    /// [`TenantStorage::new`](crate::storage::TenantStorage::new) chooses it automatically.
    #[autoxide_macros::unstable_pub]
    pub fn own_storage(&self) -> Option<&Arc<dyn crate::storage::Storage>> {
        self.0.storage.as_ref()
    }

    /// The placement with its own store that the tenant uses; `None`: the tenant uses the shared store. The
    /// job that cleans up orphan files compares against `FileStore::placement` so it only considers
    /// tenants of the store being scanned.
    #[autoxide_macros::unstable_pub]
    pub fn storage_placement(&self) -> Option<PlacementId> {
        self.0.storage.as_ref().map(|_| self.0.placement)
    }

    /// Same tenant, with the server's root key cell of the database registry (filled at startup).
    #[must_use]
    pub(crate) fn with_secret(
        self,
        secret: Arc<std::sync::OnceLock<crate::secret::SecretKey>>,
    ) -> Self {
        let inner = Arc::unwrap_or_clone(self.0);
        TenantContext(Arc::new(Inner { secret: Some(secret), ..inner }))
    }

    /// The server's root key, when the context comes from the database registry of a started server; `None` for a
    /// context built by hand. Kernel helpers that key what they store (limiter keys) use it.
    pub(crate) fn secret(&self) -> Option<&crate::secret::SecretKey> {
        self.0.secret.as_ref().and_then(|cell| cell.get())
    }

    /// Same tenant, marked as reached from a page on its own verified domain.
    #[must_use]
    pub(crate) fn reached_from_page(self) -> Self {
        let inner = Arc::unwrap_or_clone(self.0);
        TenantContext(Arc::new(Inner { from_page_origin: true, ..inner }))
    }

    /// Whether the request came from a page on this tenant's own verified domain (CORS).
    pub(crate) fn is_from_page_origin(&self) -> bool {
        self.0.from_page_origin
    }

    /// Same tenant, marked as having a placement that has not applied all migrations (built by the database
    /// registry when the placement's `schema_state` is not `ready`). Kernel and test kit only: a module never changes
    /// what the registry read for the tenant.
    #[must_use]
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn with_schema_ready(self, ready: bool) -> Self {
        let inner = Arc::unwrap_or_clone(self.0);
        TenantContext(Arc::new(Inner { schema_ready: ready, ..inner }))
    }

    /// Whether the tenant's placement has applied all migrations.
    pub fn schema_ready(&self) -> bool {
        self.0.schema_ready
    }

    /// Same tenant, marked read-only (built by the database registry from `kernel_tenants.read_only`; tests
    /// build it). Kernel and test kit only: a module cannot lift the write block of a read-only tenant.
    #[must_use]
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn with_read_only(self, read_only: bool) -> Self {
        let inner = Arc::unwrap_or_clone(self.0);
        TenantContext(Arc::new(Inner { read_only, ..inner }))
    }

    /// Read-only tenant: reads work, writes through REST / MCP are blocked (`tenant_read_only`). The
    /// tenant's jobs and events still run (work accepted earlier, cleanup as the rules require).
    pub fn read_only(&self) -> bool {
        self.0.read_only
    }

    /// Same tenant, as a sandbox of tenant `of`, expiring at `expires_at` (built by the database registry from
    /// `kernel_tenants`; tests build it). Kernel and test kit only.
    #[must_use]
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn with_sandbox_of(self, of: TenantId, expires_at: Option<Timestamp>) -> Self {
        let inner = Arc::unwrap_or_clone(self.0);
        TenantContext(Arc::new(Inner { sandbox: Some((of, expires_at)), ..inner }))
    }

    /// Same tenant, whose rows 0.9 last brought in from or handed to another tenant at `until` (built by the database
    /// registry; tests build it). Kernel and test kit only.
    #[must_use]
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn with_data_shared_until(self, until: Option<Timestamp>) -> Self {
        let inner = Arc::unwrap_or_clone(self.0);
        TenantContext(Arc::new(Inner { data_shared_until: until, ..inner }))
    }

    /// When 0.9 last brought rows into or out of this tenant (a split or a merge); `None`: never.
    pub(crate) fn data_shared_until(&self) -> Option<Timestamp> {
        self.0.data_shared_until
    }

    /// A test tenant (sandbox): partners are always simulated, mail and webhooks do not leave.
    pub fn is_sandbox(&self) -> bool {
        self.0.sandbox.is_some()
    }

    /// The original tenant of the sandbox; `None` for a real tenant.
    pub fn sandbox_of(&self) -> Option<TenantId> {
        self.0.sandbox.map(|(of, _)| of)
    }

    /// Expiry of the sandbox; `None` for a real tenant.
    pub fn sandbox_expires_at(&self) -> Option<Timestamp> {
        self.0.sandbox.and_then(|(_, at)| at)
    }

    /// Kind of tenant.
    #[autoxide_macros::unstable_pub]
    pub fn kind(&self) -> TenantKind {
        if self.is_sandbox() { TenantKind::Sandbox } else { TenantKind::Production }
    }

    /// The default tenant on `database`: `single` mode, and the transition path for code that has not yet
    /// received a tenant context. Kernel and test kit only: a module receives its tenant context, it never builds
    /// one (the default tenant is also the platform tenant).
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn default_on(database: Database) -> Self {
        Self::new(
            DEFAULT_TENANT,
            "default",
            "Default",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            database,
        )
    }

    pub fn id(&self) -> TenantId {
        self.0.id
    }

    /// Short name (lowercase, digits, `-`), unique across the platform.
    pub fn slug(&self) -> &str {
        &self.0.slug
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// The tenant's status (suspended, being provisioned…); a request to a tenant that is not serving never
    /// reaches a module.
    #[autoxide_macros::unstable_pub]
    pub fn status(&self) -> TenantStatus {
        self.0.status
    }

    /// The placement (database) that holds the tenant's data.
    #[autoxide_macros::unstable_pub]
    pub fn placement(&self) -> PlacementId {
        self.0.placement
    }

    /// The tenant's database handles (`crate::db`): every tenant record is filtered by this tenant.
    pub fn db(&self) -> crate::db::TenantDb<'_> {
        crate::db::TenantDb::new(self)
    }

    /// The size of the read pool of the tenant's database ([`Database::read_pool_size`]): a module that limits its
    /// own concurrent reads keeps below it.
    pub fn read_pool_size(&self) -> u32 {
        self.0.database.read_pool_size()
    }

    /// The database that holds the tenant's data, unfiltered. Kernel-only (a module goes through [`db`](Self::db),
    /// which filters by tenant); tests reach it with the `testing` feature.
    #[doc(hidden)]
    #[autoxide_macros::unstable_pub(feature = "testing")]
    pub fn database(&self) -> &Database {
        &self.0.database
    }

    /// This tenant with every read seeing the last commit ([`Database::reading_latest`]).
    pub(crate) fn reading_latest(&self) -> TenantContext {
        let inner = (*self.0).clone();
        let database = inner.database.reading_latest();
        TenantContext(Arc::new(Inner { database, ..inner }))
    }

    /// The platform tenant (the default tenant): where the operator's staff live.
    pub fn is_platform(&self) -> bool {
        self.0.id == DEFAULT_TENANT
    }

    /// Prefix of the tenant's file-store keys: empty for the default tenant (old files need not move),
    /// `tenants/<id>/` for other tenants.
    pub fn storage_prefix(&self) -> String {
        if self.is_platform() { String::new() } else { format!("tenants/{}/", self.0.id) }
    }
}

impl PartialEq for TenantContext {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}

impl Eq for TenantContext {}

impl fmt::Debug for TenantContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantContext")
            .field("id", &self.0.id)
            .field("slug", &self.0.slug)
            .field("status", &self.0.status)
            .field("read_only", &self.0.read_only)
            .field("placement", &self.0.placement)
            .finish_non_exhaustive()
    }
}

/// The default tenant on a database that connects nowhere: for kernel unit tests that run no queries.
#[cfg(test)]
pub(crate) fn test_tenant() -> TenantContext {
    TenantContext::default_on(Database::detached())
}

/// On a request that can still write when the tenant is read-only: login, refresh / end session, password
/// reset, links in email (confirm, unsubscribe: withdrawing consent must always work), data export. A module marks the
/// routes that hold exactly those endpoints with `Routes::allowed_while_read_only`; the kernel puts this on their
/// requests (`http::route_marks`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct AllowedWhileReadOnly;

/// Checks whether a request (`method`, `extensions`) is allowed for `tenant`: a read-only tenant accepts
/// only `GET`, `HEAD`, `OPTIONS`, and routes marked [`AllowedWhileReadOnly`]; anything else gets
/// `tenant_read_only`. The kernel calls it where the request's tenant is resolved (extractors
/// `TenantContext`, `OptionalTenant`); MCP tools check by the tool's `read_only` and
/// `allowed_while_read_only` marks.
pub(crate) fn ensure_writable(
    tenant: &TenantContext,
    method: &axum::http::Method,
    extensions: &axum::http::Extensions,
) -> Result<(), Error> {
    use axum::http::Method;
    if !tenant.read_only()
        || [Method::GET, Method::HEAD, Method::OPTIONS].contains(method)
        || extensions.get::<AllowedWhileReadOnly>().is_some()
    {
        return Ok(());
    }
    Err(errors::tenant_read_only())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_co_dinh_dung_dang_uuid_v7() {
        assert_eq!(DEFAULT_TENANT.to_string(), "00000000-0000-7000-8000-000000000001");
        assert_eq!(DEFAULT_TENANT.as_uuid().get_version_num(), 7);
        assert_eq!(MAIN_PLACEMENT.as_uuid().get_version_num(), 7);
        assert!(NO_TENANT.as_uuid().is_nil());
    }

    #[test]
    fn trang_thai_doc_ghi_du() {
        for status in [
            TenantStatus::Provisioning,
            TenantStatus::Active,
            TenantStatus::Suspended,
            TenantStatus::Deleted,
            TenantStatus::Abandoned,
        ] {
            assert_eq!(TenantStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(TenantStatus::parse("gone"), None);
        for kind in [PlacementKind::Shared, PlacementKind::Dedicated] {
            assert_eq!(PlacementKind::parse(kind.as_str()), Some(kind));
        }
    }
}
