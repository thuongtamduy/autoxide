//! The module contract: what a module declares to the core, and [`Modules`] - the set of modules registered
//! in the program.
//!
//! A module is a crate in `modules/<name>`. It exposes exactly two things (`cargo xtask check` verifies
//! this):
//!
//! - `pub fn module() -> impl Module` - for the binary to register it;
//! - `pub mod api` - traits and data types for other modules to use.
//!
//! The binary registers every module in ONE place (`crates/app/src/modules.rs`). The core does not know any
//! module name: it works only through the [`Module`] trait, so adding a module does not require changing
//! the core.
//!
//! A module declares itself in two places, one way for each concept:
//!
//! - [`Module::manifest`] returns a [`Manifest`]: everything known before the module starts (name,
//!   migrations, permissions, events, settings, translations, quotas, dependencies, tier…);
//! - [`Module::start`] builds the module's services and registers on [`StartContext`] what needs them: routes,
//!   MCP tools, subscriptions, jobs, traits for other modules.
//!
//! The contract grows by adding builder functions to [`Manifest`] and registration functions to
//! [`StartContext`], so existing modules keep compiling.

use jiff::SignedDuration;
use std::collections::BTreeSet;
use std::sync::Arc;

use crate::access::{Permission, PermissionCatalog};
use crate::config::{ConfigReader, Invalid};
use crate::database::Database;
use crate::error::Error;
use crate::event::{EventCatalog, Outbox};
use crate::i18n::Translations;
use crate::job::JobQueue;
use crate::privacy::PersonalDataExport;

mod apis;
mod contribute;
mod dormant;
mod later;
mod manifest;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) mod navigation;
pub(crate) mod registry;
mod started;

pub(crate) mod selection;

use apis::Apis;
pub use dormant::DormantContext;
pub(crate) use dormant::installed;
pub use later::Later;
pub(crate) use later::{WeakSlot, stopped};
pub use manifest::Manifest;
pub(crate) use registry::ModuleError;
// `Modules` (sổ module, thử nghiệm) mở ở `crate::unstable::module`; `Selection`… (chọn module bật, chỉ binary dùng)
// ở `crate::host::module`.
pub(crate) use registry::Modules;
pub(crate) use selection::InactiveModule;
pub use selection::Stability;
pub(crate) use started::Loaded;

/// What a module declares to the core.
///
/// ```
/// use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
/// use autoxide_kernel::module::{Manifest, Module};
///
/// const PAGE_SIZE: Setting =
///     Setting::new("AUTOXIDE_NOTES_PAGE_SIZE", "Notes returned per page.").with_default("50");
///
/// #[derive(Default)]
/// struct NotesModule {
///     page_size: u32,
/// }
///
/// impl Module for NotesModule {
///     fn manifest(&self) -> Manifest {
///         Manifest::new("notes", "Personal notes.")
///     }
///
///     fn configure(&mut self, reader: &mut ConfigReader) -> Result<(), Invalid> {
///         self.page_size = reader.get(&PAGE_SIZE)?;
///         Ok(())
///     }
/// }
///
/// // The only function the module crate exposes to the binary.
/// pub fn module() -> impl Module {
///     NotesModule::default()
/// }
/// ```
//
// `Send + Sync`: module được dùng từ nhiều thread của máy chủ. Trình biên dịch
// từ chối module chứa thứ không an toàn khi chia sẻ giữa các thread.
pub trait Module: Send + Sync {
    /// Everything the module declares before it starts (see [`Manifest`]): name, migrations, permissions,
    /// events, settings… The kernel may ask more than once (again after [`configure`](Self::configure)), so build
    /// it cheaply.
    fn manifest(&self) -> Manifest;

    /// Reads the module's own configuration and keeps it inside itself. Called once at startup, before
    /// anything else. Errors are recorded in `reader` and reported together, in one pass, with the kernel's
    /// and other modules' configuration errors.
    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        // `let _ =`: tham số không dùng tới trong cài đặt mặc định.
        let _ = reader;
        Ok(())
    }

    /// Starts the module: builds its service (with the database taken from `context`), publishes traits for
    /// other modules to use ([`StartContext::provide`]) and fetches traits of other modules
    /// ([`StartContext::require`]), then registers what needs the service: routes ([`StartContext::routes`]),
    /// MCP tools, subscriptions, jobs… Called once, after `configure`, in registration order - a module must be
    /// registered AFTER the modules it needs.
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let _ = context;
        Ok(())
    }

    /// Dormant mode (step 70 P9): called INSTEAD of `start` when the module is
    /// in the program but turned off (`AUTOXIDE_MODULES`), after every enabled module has started. A module
    /// that holds personal data registers here the same export part and account-deletion handler it
    /// registers when enabled, so a turned-off module's data is never left out of a person's export or
    /// deletion. Nothing else of the module runs. Does nothing by default.
    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        let _ = context;
        Ok(())
    }
}

/// What a module receives at startup.
pub struct StartContext<'a> {
    module: &'static str,
    /// What the module registered in `start` (routes, tools, subscriptions…), see `started.rs`.
    registered: started::Registered,
    /// Registration steps that wait for the file storage (`StartContext::when_storage_known`, kernel only).
    later: Vec<started::Later>,
    database: &'a Database,
    permissions: &'a PermissionCatalog,
    events: &'a EventCatalog,
    translations: &'a Translations,
    wake: &'a Arc<tokio::sync::Notify>,
    apis: &'a mut Apis,
    personal_data: &'a PersonalDataExport,
    processors: &'a crate::privacy::DataProcessorRegistry,
    retention: &'a crate::privacy::RetentionCatalog,
    resources: &'a crate::resource::ResourceDirectory,
    work: &'a crate::ops::work::WorkSources,
    finders: &'a crate::ops::find::FinderSources,
    suggestions: &'a crate::ops::suggest::SuggestSources,
    metrics: &'a crate::ops::summary::SummaryMetrics,
    exports: &'a crate::ops::list_exports::ExportSources,
    bulk: &'a crate::ops::bulk::BulkActions,
    resolvers: &'a crate::ops::resolve::CodeResolvers,
    setup: &'a crate::ops::setup::SetupSteps,
    reasons: &'a crate::ops::reasons::ReasonCodes,
    probes: &'a crate::ops::connections::ConnectionProbes,
    taggables: &'a crate::ops::tags::Taggables,
    shareables: &'a crate::ops::shares::Shareables,
    texts: &'a crate::ops::texts::TextOverrides,
    custom_fields: &'a crate::ops::custom_fields::CustomFields,
    references: &'a crate::ops::usages::ReferenceSources,
    resource_events: &'a [crate::resource::ResourceEvent],
    verification: &'a crate::access::PostingVerification,
    tenancy: &'a crate::tenancy::DatabaseRegistry,
    /// The cross-tenant reasons the module declares (`Manifest::cross_tenant`), for its `TenantDirectory`.
    cross_tenant: Vec<crate::tenancy::CrossTenant>,
    org_settings: &'a crate::tenancy::OrgSettingCatalog,
    entitlements: &'a crate::entitlement::EntitlementsHandle,
    counters:
        &'a mut std::collections::BTreeMap<&'static str, Arc<dyn crate::entitlement::UsageCounter>>,
    #[cfg_attr(not(feature = "unstable"), allow(dead_code))]
    facts: &'a crate::report::FactCatalog,
    analytics: &'a crate::analytics::AnalyticsCatalog,
    blocks: &'a crate::blocks::Blocks,
    automations: &'a crate::automation::AutomationDirectory,
    sync_keep: SignedDuration,
    /// Wraps the partner contracts so the sandbox always uses the fake implementation (step 38).
    partners: &'a crate::tenancy::sandbox::PartnerGuard,
    /// The registry for sandbox copy / push of every module, filled in after every module has started.
    sandbox: &'a crate::tenancy::sandbox::SandboxCatalog,
}

impl StartContext<'_> {
    /// The control-plane handles of this module (`crate::db`): global records only; sweeping every tenant
    /// is `all_tenants("reason")`. Tenant data goes through `tenant.db()`.
    pub(crate) fn control_plane(&self) -> crate::db::ControlPlane {
        crate::db::ControlPlane::declared(
            self.database.clone(),
            self.module,
            self.cross_tenant.iter().copied(),
        )
    }

    /// The database registry (step 33): the installation's mode and each tenant's database. A service gets
    /// the database for tenant-level data through [`TenantContext`](crate::tenancy::TenantContext), not
    /// through [`database`](Self::database).
    pub(crate) fn tenancy(&self) -> crate::tenancy::DatabaseRegistry {
        self.tenancy.clone()
    }

    /// The module's door to other tenants, limited to the reasons it declares.
    pub(crate) fn tenant_directory(&self) -> crate::tenancy::TenantDirectory {
        crate::tenancy::TenantDirectory::new(
            self.tenancy.clone(),
            self.module,
            self.cross_tenant.iter().copied(),
        )
    }

    /// The per-node settings that every module has declared (`Manifest::org_settings`), for modules to store
    /// values.
    pub(crate) fn org_settings(&self) -> crate::tenancy::OrgSettingCatalog {
        self.org_settings.clone()
    }

    /// Per-tenant entitlements (step 35): ask whether a module / feature is enabled, reserve quota.
    /// Available from the first module's start; before `plans` (or another provider) starts it means "no
    /// limit".
    pub(crate) fn entitlements(&self) -> crate::entitlement::EntitlementsHandle {
        self.entitlements.clone()
    }

    /// Registers a real counter for the quota `limit` of this module (the reconciliation job fixes any
    /// drift).
    #[cfg(feature = "unstable")]
    pub fn usage_counter(
        &mut self,
        limit: &crate::entitlement::Limit,
        counter: Arc<dyn crate::entitlement::UsageCounter>,
    ) -> Result<(), Error> {
        let owned = self
            .entitlements
            .catalog()
            .limit(limit.key())
            .is_some_and(|found| found.module == self.module);
        if !owned {
            return Err(Error::internal(format!(
                "module `{}` registers a usage counter for `{}`, which it does not declare in Manifest::limits",
                self.module,
                limit.key()
            )));
        }
        if self.counters.insert(limit.key(), counter).is_some() {
            return Err(Error::internal(format!(
                "usage counter for `{}` registered twice",
                limit.key()
            )));
        }
        Ok(())
    }

    // Database điều khiển thô, không lọc khách: chỉ kernel dùng (module đi qua `ControlPlane`, `tenant.db()` hay
    // `TenantDirectory`).
    pub(crate) fn database(&self) -> &Database {
        self.database
    }

    /// Every permission of every registered module (e.g. to check that a role is only granted permissions
    /// that exist).
    #[autoxide_macros::unstable_pub]
    pub fn permissions(&self) -> &PermissionCatalog {
        self.permissions
    }

    /// The translations of the kernel and every module (e.g. to fill in mail templates per language).
    pub fn translations(&self) -> &Translations {
        self.translations
    }

    /// Every event kind of every registered module (e.g. to validate event names a client sends).
    #[cfg(feature = "unstable")]
    pub fn events(&self) -> &EventCatalog {
        self.events
    }

    // Cho chính kernel (luồng SSE của module dựng sẵn): `events` chỉ có khi bật feature `unstable`.
    pub(crate) fn event_catalog(&self) -> &EventCatalog {
        self.events
    }

    /// The module's job queue (the `<name>_jobs` table).
    pub(crate) fn jobs(&self) -> JobQueue {
        JobQueue::new(self.module)
    }

    /// Where the module records its events. An error if the module declares no events (`Manifest::events`).
    pub(crate) fn outbox(&self) -> Result<Outbox, Error> {
        if !self.events.modules().contains(&self.module) {
            return Err(Error::internal(format!(
                "module `{}` asks for an outbox but declares no events in `Manifest::events`",
                self.module
            )));
        }
        Ok(Outbox::with_wake(self.module, Arc::clone(self.wake))
            .checking(self.events.unit_events(self.module), self.events.payload_types(self.module)))
    }

    /// Where the module writes and reads the change stream for offline apps (step 69 P2): the table
    /// `<module>_changes`, with retention per `AUTOXIDE_SYNC_RETENTION_DAYS`.
    pub(crate) fn sync_log(&self) -> crate::sync::SyncLog {
        crate::sync::SyncLog::new(self.module, self.sync_keep)
    }

    /// The registry of every module's personal data, for the account-management module to export data. The
    /// registry includes parts registered by modules that start later.
    pub(crate) fn personal_data_export(&self) -> PersonalDataExport {
        self.personal_data.clone()
    }

    pub(crate) fn data_processors(&self) -> crate::privacy::DataProcessorRegistry {
        self.processors.clone()
    }

    /// The registry of retention periods every module declares (`Manifest::retention`), complete even for
    /// modules registered later.
    pub(crate) fn retention_catalog(&self) -> crate::privacy::RetentionCatalog {
        self.retention.clone()
    }

    /// Registers an object kind `kind` (`<module>.<kind>`) of this module, with its lookup (see
    /// [`crate::resource`]).
    #[cfg(feature = "unstable")]
    pub fn resource_type(
        &mut self,
        kind: &'static str,
        resolver: Arc<dyn crate::resource::ResourceResolver>,
    ) -> Result<(), Error> {
        self.resources.register(self.module, kind, resolver)
    }

    /// The (shared) registry of suggestion sources: the module serving the suggestion endpoint holds it.
    /// Sources of modules registered later are still present at query time.
    pub(crate) fn suggest_sources(&self) -> crate::ops::suggest::SuggestSources {
        self.suggestions.clone()
    }

    /// Declares the module's searchable document kind (step 40 P7): `kind.kind` is `<module>.<kind>`,
    /// `source` reads documents from the module's tables. When a record changes, call
    /// `SearchIndex::enqueue` inside the change's transaction (obtained with
    /// `context.require::<SearchIndex>()`); a job syncs after commit.
    #[cfg(feature = "unstable")]
    pub fn search_documents(
        &mut self,
        kind: crate::search::SearchKind,
        source: Arc<dyn crate::search::SearchSource>,
    ) -> Result<(), Error> {
        self.require::<crate::search::SearchIndex>()?.register(self.module, kind, source)
    }

    /// Adds a search engine named `name` (an external engine module such as Meilisearch); used when
    /// `AUTOXIDE_SEARCH_BACKEND = name`. Business modules need no changes.
    #[cfg(feature = "unstable")]
    pub fn search_backend(
        &mut self,
        name: &str,
        backend: Arc<dyn crate::search::SearchBackend>,
    ) -> Result<(), Error> {
        self.require::<crate::search::SearchIndex>()?.add_backend(name, backend)
    }

    /// The registry of every module's summary metrics (step 51 P4): reads another module's metrics through
    /// a shared contract (the anomaly alerts of `automations`, step 58). It includes metrics of modules
    /// registered later.
    pub(crate) fn summary_metrics(&self) -> crate::ops::summary::SummaryMetrics {
        self.metrics.clone()
    }

    /// The reason lists of every module (step 51 P18): a service validates the code a user sends with
    /// `ReasonCodes::ensure`.
    pub(crate) fn reason_codes(&self) -> crate::ops::reasons::ReasonCodes {
        self.reasons.clone()
    }

    /// Allows internal labels (step 51 P20) on the module's record kind `kind` (must be in the object
    /// registry); `write`: the permission to write the record - needed to attach / detach labels.
    pub fn taggable(&mut self, kind: &'static str, write: Permission) -> Result<(), Error> {
        self.taggables.register(self.module, kind, write)
    }

    /// Lets records of the module's kind `kind` be shared (step 54): `target` finds a record's unit and owner.
    /// The module then checks access with `Principal::check_on` / `require_on` / `scope_on` (which also count
    /// the records' shares) and removes a deleted record's shares with `Shares::forget_object`.
    #[autoxide_macros::unstable_pub]
    pub fn shareable(
        &mut self,
        kind: crate::access::ShareKind,
        target: Arc<dyn crate::access::ShareTarget>,
    ) -> Result<(), Error> {
        self.shareables.register(self.module, kind, target, self.permissions)
    }

    /// The registry of shareable kinds (the kernel's share service holds it).
    pub(crate) fn shareables(&self) -> crate::ops::shares::Shareables {
        self.shareables.clone()
    }

    /// Custom fields (step 51 P19): validates values, writes filter indexes, builds filter conditions.
    pub(crate) fn custom_fields(&self) -> crate::ops::custom_fields::CustomFields {
        self.custom_fields.clone()
    }

    /// Tenant-customized texts (step 51 P21): looked up before the default text.
    pub(crate) fn text_overrides(&self) -> crate::ops::texts::TextOverrides {
        self.texts.clone()
    }

    /// Records the last use / error of an outbound connection (shown at `GET /api/v1/kernel/settings`).
    pub(crate) fn connection_status(&self) -> crate::ops::connections::ConnectionStatus {
        crate::ops::connections::ConnectionStatus
    }

    /// The object registry of every module, for looking up objects of other modules. The registry includes
    /// kinds registered by modules that start later.
    pub(crate) fn resources(&self) -> crate::resource::ResourceDirectory {
        self.resources.clone()
    }

    /// Registers an author-label calculator for object kind `kind` (of any module), with every label
    /// `codes` it may return (see [`crate::resource`]).
    #[cfg(feature = "unstable")]
    pub fn badge_source(
        &mut self,
        kind: &'static str,
        codes: &'static [&'static str],
        resolver: Arc<dyn crate::resource::BadgeResolver>,
    ) -> Result<(), Error> {
        self.resources.register_badges(self.module, kind, codes, resolver)
    }

    /// The block registry of every module (step 67): validates props, reads block data in batches. The
    /// registry includes the blocks of modules that start later.
    pub(crate) fn blocks(&self) -> crate::blocks::Blocks {
        self.blocks.clone()
    }

    /// Attaches a data provider `source` to the block `name` that this module declares with
    /// [`BlockType::with_data`](crate::blocks::BlockType::with_data). Experimental tier (feature `unstable`).
    #[cfg(feature = "unstable")]
    pub fn block_data(
        &mut self,
        name: &'static str,
        source: Arc<dyn crate::blocks::BlockData>,
    ) -> Result<(), Error> {
        self.blocks.register(self.module, name, source)
    }

    /// Lifecycle events of every module declared through [`Manifest::resource_events`] - complete from the
    /// very first module's start.
    #[cfg(feature = "unstable")]
    pub fn resource_events(&self) -> &[crate::resource::ResourceEvent] {
        self.resource_events
    }

    /// Where to ask whether an account is verified (also sees checkers registered by modules that start
    /// later).
    pub(crate) fn posting_verification(&self) -> crate::access::PostingVerification {
        self.verification.clone()
    }

    /// Publishes a trait for other modules to use. `T` is the `dyn Trait` type declared in the module's
    /// `api`: `context.provide::<dyn UserDirectory>(Arc::new(service))?`.
    ///
    /// Each trait has only one publisher; a second publication is an error. The kernel's partner contracts
    /// (payment, SMS, mail...) are wrapped by the kernel so the sandbox always uses the fake implementation.
    //
    // `T: ?Sized`: cho phép `T` là `dyn Trait` (kiểu không có kích thước cố định).
    pub fn provide<T>(&mut self, api: Arc<T>) -> Result<(), Error>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        let api = self.partners.wrap(api);
        self.apis.provide(self.module, api)
    }

    /// Fetches a trait published by a module registered BEFORE:
    /// `let users = context.require::<dyn UserDirectory>()?;`
    pub fn require<T>(&self) -> Result<Arc<T>, Error>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.apis.require(self.module)
    }

    /// A handle to the trait `T` published by any module - including one registered AFTER.
    /// The kernel fills it after every module has started; read it with
    /// [`Later::get`] while serving, not in `start`. No module publishes it (disabled, not installed) ->
    /// `None`. Use it when `require` is not possible because of the registration order, e.g. `auth` asking
    /// `orders`: `let phones = context.later::<dyn VerifiedPhoneTokens>();`
    pub fn later<T>(&mut self) -> Later<T>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.apis.later()
    }

    /// Contributes an implementation for a trait that MANY modules provide (step 36), e.g. each partner
    /// connector module contributes a `dyn PaymentGateway`:
    /// `context.contribute::<dyn PaymentGateway>(Arc::new(vnpay))?`. Unlike [`provide`](Self::provide)
    /// (exactly one publisher): any number of modules may contribute, and each module contributes each trait
    /// at most once.
    ///
    /// It is also the one way to plug into the kernel's extension points: initial data for a new tenant
    /// (`dyn TenantSeed`), sample data (`dyn SampleData`), sandbox copy (`dyn SandboxCopy`), personal data
    /// (`dyn PersonalData`), data processors (`dyn DataProcessors`), relocation switch hooks (`dyn SwitchHook`), work inbox, search, summary metrics,
    /// list exports, bulk actions, code resolvers,
    /// setup steps, connection probes, references and the posting verifier — see the table in the
    /// `module::contribute` source, and `docs/MODULE_GUIDE.md`. The older one-function-per-concept
    /// registrations (`personal_data`, `work_source`…) still work during the transition.
    ///
    /// Always name the trait: `contribute::<dyn Trait>(…)`. Without it the compiler picks the concrete type
    /// (`contribute(Arc::new(seed))` contributes a `Seed`, not a `dyn TenantSeed`) and nobody would ever read it;
    /// such a call is an error at start.
    pub fn contribute<T>(&mut self, api: Arc<T>) -> Result<(), Error>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        // Thiếu `::<dyn Trait>` thì `T` là kiểu cụ thể (có kích thước cố định): con trỏ tới nó là con trỏ "mỏng", bằng
        // con trỏ thường. Con trỏ tới `dyn Trait` là con trỏ "béo" (kèm bảng hàm) nên to gấp đôi. Không ai đọc đóng
        // góp theo kiểu cụ thể, nên chặn ngay thay vì để mất im lặng.
        if std::mem::size_of::<*const T>() == std::mem::size_of::<*const ()>() {
            return Err(Error::internal(format!(
                "module `{}` contributes `{}`, a concrete type, so nobody would read it: name the trait, \
                 `context.contribute::<dyn Trait>(Arc::new(…))`",
                self.module,
                std::any::type_name::<T>()
            )));
        }
        // `&api` (một `&Arc<T>`) tự đổi thành `&dyn Any` để kernel thử từng registry của nó.
        if let Some(registered) = self.contribute_to_kernel(&api) {
            return registered;
        }
        let api = self.partners.wrap(api);
        self.apis.contribute(self.module, api)
    }

    /// Every implementation of `T` contributed by modules registered BEFORE, in registration order; if
    /// nobody has contributed it is empty (the user decides whether that is an error).
    pub fn contributions<T>(&self) -> Vec<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.apis.contributions()
    }

    /// Every report fact source (`UnstableManifest::facts`) of every registered module - including modules registered
    /// later - with the module name, in registration order (step 38). The `reporting` module reads them to
    /// listen to exactly those events. Experimental tier (feature `unstable`).
    #[cfg(feature = "unstable")]
    pub fn fact_sources(&self) -> Vec<(&'static str, crate::report::FactSource)> {
        self.facts.sources()
    }

    /// Every analytics event kind and funnel of every registered module - including modules registered
    /// later (step 57). The `analytics` module reads them to know which events to accept.
    pub(crate) fn analytics_catalog(&self) -> crate::analytics::AnalyticsCatalog {
        self.analytics.clone()
    }

    /// The registry of MCP tools and automation rule templates of every module (step 58), filled in after
    /// EVERY module has started: hold the handle at `start`, read only while serving.
    pub(crate) fn automation_directory(&self) -> crate::automation::AutomationDirectory {
        self.automations.clone()
    }

    /// The sandbox copy / push registry of every module (used only by the kernel); read while serving, not
    /// at `start`.
    pub(crate) fn sandbox_catalog(&self) -> crate::tenancy::sandbox::SandboxCatalog {
        self.sandbox.clone()
    }
}

/// Names the database reserves as prefixes for system tables: SQLite reserves `sqlite_…`, Postgres reserves
/// `pg_…`. A module with such a name would create tables that are invalid on one of them.
const RESERVED_NAMES: [&str; 2] = ["sqlite", "pg"];

/// The problems in a list of module names; empty means valid.
pub(crate) fn module_name_problems(names: &[&str]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = BTreeSet::new();
    for name in names {
        if name.is_empty() {
            // Module không cài `manifest` (mặc định không tên) mà cũng không cài `name` cũ.
            problems.push(
                "module name `` must be lowercase letters, digits and `_`, starting with a letter: a module with \
                 no name does not implement `Module::manifest` (build it with `Manifest::new(name, …)`)"
                    .to_owned(),
            );
            continue;
        }
        if !is_identifier(name) {
            problems.push(format!(
                "module name `{name}` must be lowercase letters, digits and `_`, starting with a letter"
            ));
        }
        if RESERVED_NAMES.contains(name) {
            problems.push(format!(
                "module name `{name}` is reserved: its tables would use a prefix the database \
                 keeps for system tables"
            ));
        }
        if !seen.insert(*name) {
            problems.push(format!("module `{name}` is registered twice"));
        }
    }
    // `auth` và `auth_keys` cùng tồn tại thì bảng `auth_keys_x` thuộc về ai? Cấm
    // từ đầu để tiền tố bảng luôn chỉ ra đúng một module.
    for first in &seen {
        for second in &seen {
            if second.starts_with(&format!("{first}_")) {
                problems.push(format!(
                    "module names `{first}` and `{second}` are ambiguous: tables of `{second}` \
                     would also carry the prefix of `{first}`"
                ));
            }
        }
    }
    problems
}

/// Lowercase letters, digits and `_`; starts with a letter; does not end with `_`.
pub(crate) fn is_identifier(text: &str) -> bool {
    text.chars().next().is_some_and(|first| first.is_ascii_lowercase())
        && text.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !text.ends_with('_')
}
