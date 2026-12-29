//! [`Manifest`]: everything a module declares that is known before it starts.
//!
//! The rule in one sentence: what the core needs to know without starting the module (migrations, permissions,
//! events, settings, translations, quotas, dependencies, tier…) goes into the manifest; what needs the module's
//! services (routes, MCP tools, subscriptions, jobs…) is registered on [`StartContext`](super::StartContext) in
//! [`Module::start`](super::Module::start).

use crate::access::Permission;
use crate::event::EventInfo;
use crate::migration::{DataUpgrade, Migration};

use super::Stability;
use super::navigation::Navigation;

// `Arc<dyn Fn…>`: manifest được dựng lại mỗi lần kernel hỏi, nên migration chỉ dựng khi cần (hàm chứ không phải
// danh sách). Closure (không chỉ con trỏ hàm) để module chọn migration theo cấu hình của chính nó; `Arc` để
// `Manifest` vẫn `Clone`.
/// Builds the module's migrations.
pub(crate) type MigrationsFn = std::sync::Arc<dyn Fn() -> Vec<Box<dyn Migration>> + Send + Sync>;
/// Builds the module's data upgrades.
pub(crate) type UpgradesFn = std::sync::Arc<dyn Fn() -> Vec<Box<dyn DataUpgrade>> + Send + Sync>;

/// What a module declares to the core before it starts: returned by
/// [`Module::manifest`](super::Module::manifest).
///
/// Built with one function per concept; every list function adds to what is already there, so a manifest can
/// be built in steps:
///
/// ```
/// use autoxide_kernel::module::{Manifest, Stability};
///
/// let manifest = Manifest::new("notes", "Personal notes.")
///     .stability(Stability::Experimental)
///     .depends_on(["mail"])
///     .translation("vi", r#"{"notes.not_found": "Note not found."}"#);
/// assert_eq!(manifest.name(), "notes");
/// ```
///
/// New concepts arrive as new builder functions, so a module written today keeps compiling. Concepts whose
/// shape may still change are declared through [`unstable`](Self::unstable).
//
// Trường `pub(crate)`: registry của kernel (`module/started.rs`, `registry/`) đọc thẳng; người ngoài crate
// chỉ thấy builder. `#[non_exhaustive]` không cần vì không có trường công khai — thêm trường không phá vỡ.
#[derive(Clone)]
pub struct Manifest {
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    pub(crate) stability: Stability,
    pub(crate) essential: bool,
    pub(crate) always_enabled: bool,
    pub(crate) depends_on: Vec<&'static str>,
    /// Traits this module publishes that others may use "if present" (`Manifest::provides`).
    pub(crate) provides: Vec<super::apis::Contract>,
    /// Traits this module uses if some module publishes them (`Manifest::optional`).
    pub(crate) optional: Vec<super::apis::Contract>,
    pub(crate) migrations: Option<MigrationsFn>,
    pub(crate) upgrades: Option<UpgradesFn>,
    pub(crate) records: Vec<crate::db::RecordInfo>,
    pub(crate) tenant_settings: Vec<crate::tenancy::TenantSetting>,
    pub(crate) org_settings: Vec<crate::tenancy::OrgSetting>,
    pub(crate) retained_tables: Vec<&'static str>,
    pub(crate) retained_keys: Vec<&'static str>,
    pub(crate) secret_columns: Vec<(&'static str, &'static str)>,
    pub(crate) unexported_tables: Vec<&'static str>,
    pub(crate) sealed: Vec<crate::secret::SealedColumn>,
    pub(crate) access_scoped: Vec<&'static str>,
    pub(crate) retention: Vec<crate::privacy::RetentionPolicy>,
    pub(crate) control_plane_tables: Vec<&'static str>,
    pub(crate) cross_tenant: Vec<crate::tenancy::CrossTenant>,
    pub(crate) features: Vec<crate::entitlement::Feature>,
    pub(crate) limits: Vec<crate::entitlement::Limit>,
    pub(crate) flags: Vec<crate::ops::flags::Flag>,
    pub(crate) importers: Vec<crate::ops::imports::Importer>,
    pub(crate) exporters: Vec<crate::ops::exports::Exporter>,
    pub(crate) permissions: Vec<Permission>,
    pub(crate) conflicts: Vec<crate::access::PermissionConflict>,
    pub(crate) events: Vec<EventInfo>,
    pub(crate) resource_events: Vec<crate::resource::ResourceEvent>,
    pub(crate) schedules: Vec<crate::job::Schedule>,
    pub(crate) after_missed_events: Option<&'static str>,
    pub(crate) deprecations: Vec<crate::http::Deprecation>,
    pub(crate) cors_request_headers: Vec<&'static str>,
    pub(crate) cors_response_headers: Vec<&'static str>,
    pub(crate) graphql: Vec<crate::graphql::Relation>,
    pub(crate) translations: Vec<(&'static str, &'static str)>,
    pub(crate) error_docs: Option<&'static str>,
    pub(crate) navigation: Navigation,
    pub(crate) unstable: UnstableManifest,
}

impl Manifest {
    /// A manifest for the module `name` (lowercase letters, digits and `_`, starting with a letter; also the prefix
    /// of every table and configuration variable of the module), with one English sentence saying what the module
    /// does (for `/llms.txt` and the module registry).
    pub fn new(name: &'static str, description: &'static str) -> Self {
        Manifest {
            name,
            description,
            stability: Stability::Official,
            essential: false,
            always_enabled: false,
            depends_on: Vec::new(),
            provides: Vec::new(),
            optional: Vec::new(),
            migrations: None,
            upgrades: None,
            records: Vec::new(),
            tenant_settings: Vec::new(),
            org_settings: Vec::new(),
            retained_tables: Vec::new(),
            retained_keys: Vec::new(),
            secret_columns: Vec::new(),
            unexported_tables: Vec::new(),
            sealed: Vec::new(),
            access_scoped: Vec::new(),
            retention: Vec::new(),
            control_plane_tables: Vec::new(),
            cross_tenant: Vec::new(),
            features: Vec::new(),
            limits: Vec::new(),
            flags: Vec::new(),
            importers: Vec::new(),
            exporters: Vec::new(),
            permissions: Vec::new(),
            conflicts: Vec::new(),
            events: Vec::new(),
            resource_events: Vec::new(),
            schedules: Vec::new(),
            after_missed_events: None,
            deprecations: Vec::new(),
            cors_request_headers: Vec::new(),
            cors_response_headers: Vec::new(),
            graphql: Vec::new(),
            translations: Vec::new(),
            error_docs: None,
            navigation: Navigation::default(),
            unstable: UnstableManifest::default(),
        }
    }

    /// The module name.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The one-sentence description.
    pub fn description(&self) -> &'static str {
        self.description
    }

    // Đọc lại thứ đã khai (cho lệnh `autoxide modules`, test): tên `declared_…` vì tên trơn đã là hàm builder.

    /// The declared tier.
    pub fn declared_stability(&self) -> Stability {
        self.stability
    }

    /// Whether the module is declared [`essential`](Self::essential).
    pub fn declared_essential(&self) -> bool {
        self.essential
    }

    /// The declared dependencies, in declaration order.
    pub fn declared_depends_on(&self) -> &[&'static str] {
        &self.depends_on
    }

    /// Whether the module declares migrations.
    pub fn has_migrations(&self) -> bool {
        self.migrations.as_ref().is_some_and(|build| !build().is_empty())
    }

    /// The declared permissions.
    pub fn declared_permissions(&self) -> &[Permission] {
        &self.permissions
    }

    /// The declared events.
    pub fn declared_events(&self) -> &[EventInfo] {
        &self.events
    }

    /// The declared lifecycle events of the module's object kinds.
    #[cfg(feature = "unstable")]
    pub fn declared_resource_events(&self) -> &[crate::resource::ResourceEvent] {
        &self.resource_events
    }

    /// The declared per-tenant settings.
    pub fn declared_tenant_settings(&self) -> &[crate::tenancy::TenantSetting] {
        &self.tenant_settings
    }

    /// The declared organization-tree settings.
    #[autoxide_macros::unstable_pub]
    pub fn declared_org_settings(&self) -> &[crate::tenancy::OrgSetting] {
        &self.org_settings
    }

    /// The declared translations: `(language, JSON content)`.
    pub fn declared_translations(&self) -> &[(&'static str, &'static str)] {
        &self.translations
    }

    /// The module's tier: `Official` (default) runs when the installer chooses nothing;
    /// `Experimental` - API and tables may still change - runs only when explicitly enabled in `AUTOXIDE_MODULES`.
    /// An official module may depend only on official modules.
    pub fn stability(mut self, stability: Stability) -> Self {
        self.stability = stability;
        self
    }

    /// The core cannot run without this module (login, idempotency...): always enabled, `-name` in
    /// `AUTOXIDE_MODULES` is rejected, and so are the modules it depends on. About the whole installation, unlike
    /// [`always_enabled`](Self::always_enabled).
    pub fn essential(mut self) -> Self {
        self.essential = true;
        self
    }

    /// A foundation module that a tenant's plan never blocks (login, files, audit...). Without it the module is
    /// governed by plans: while not enabled for a tenant, its routes, MCP tools, jobs and events are blocked.
    pub fn always_enabled(mut self) -> Self {
        self.always_enabled = true;
        self
    }

    /// Modules this module MUST have: every `context.require::<…>()?` to a trait of another module (and every
    /// event of another module that it listens to) names a module here. Enabling this module enables them.
    /// Things used "if present" (`.require::<…>().ok()`) are not declared here.
    pub fn depends_on(mut self, modules: impl IntoIterator<Item = &'static str>) -> Self {
        self.depends_on.extend(modules);
        self
    }

    /// Declares that this module publishes trait `T` in `start` (`context.provide::<T>(…)`), so modules that use
    /// `T` "if present" ([`optional`](Self::optional)) start after it, whatever the registration order.
    /// Starting without publishing a declared trait is an error. Not needed for traits only reached through
    /// [`StartContext::require`](crate::module::StartContext::require) or [`StartContext::later`](crate::module::StartContext::later).
    ///
    /// ```
    /// # use autoxide_kernel::module::Manifest;
    /// # trait Scanner: Send + Sync {}
    /// let manifest = Manifest::new("clamav", "Virus scanning with ClamAV.").provides::<dyn Scanner>();
    /// ```
    //
    // Hàm generic không tham số: gọi bằng `.provides::<dyn Trait>()`. Kernel chỉ giữ "danh tính" của kiểu (`TypeId`).
    pub fn provides<T>(mut self) -> Self
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.provides.push(super::apis::Contract::of::<T>());
        self
    }

    /// Declares that this module uses trait `T` if an enabled module publishes it, and runs without it otherwise:
    /// read it in `start` with [`StartContext::optional`](crate::module::StartContext::optional). The kernel starts every module that declares
    /// [`provides::<T>`](Self::provides) before this one; the provider is neither enabled with this module nor named
    /// in [`depends_on`](Self::depends_on).
    ///
    /// ```
    /// # use autoxide_kernel::module::Manifest;
    /// # trait Scanner: Send + Sync {}
    /// let manifest = Manifest::new("files", "File storage.").optional::<dyn Scanner>();
    /// ```
    pub fn optional<T>(mut self) -> Self
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.optional.push(super::apis::Contract::of::<T>());
        self
    }

    /// The function that builds the module's migrations (usually the module's own `migration::all`), in the
    /// order they are applied. Once committed a migration is never edited - add a new one at the end.
    pub fn migrations(
        mut self,
        migrations: impl Fn() -> Vec<Box<dyn Migration>> + Send + Sync + 'static,
    ) -> Self {
        self.migrations = Some(std::sync::Arc::new(migrations));
        self
    }

    /// The function that builds the module's data upgrades (usually the module's own `migration::upgrades`):
    /// upgrades that need the program's configuration, such as re-encrypting old secrets.
    pub fn upgrades(
        mut self,
        upgrades: impl Fn() -> Vec<Box<dyn DataUpgrade>> + Send + Sync + 'static,
    ) -> Self {
        self.upgrades = Some(std::sync::Arc::new(upgrades));
        self
    }

    /// The module's records (`#[derive(Record)]`), as `RecordInfo::of::<Note>()`: at startup the kernel checks each
    /// against the live schema and refuses to start on a mismatch.
    pub fn records(mut self, records: impl IntoIterator<Item = crate::db::RecordInfo>) -> Self {
        self.records.extend(records);
        self
    }

    /// Configuration the module accepts per tenant, named `<module>.<key>`; a tenant that has not set one
    /// falls back to the shared configuration.
    pub fn tenant_settings(
        mut self,
        settings: impl IntoIterator<Item = crate::tenancy::TenantSetting>,
    ) -> Self {
        self.tenant_settings.extend(settings);
        self
    }

    /// Settings inherited down the organization tree, named `<module>.<name>`.
    #[autoxide_macros::unstable_pub]
    pub fn org_settings(
        mut self,
        settings: impl IntoIterator<Item = crate::tenancy::OrgSetting>,
    ) -> Self {
        self.org_settings.extend(settings);
        self
    }

    /// Tenant-level tables that must be KEPT when a tenant is permanently deleted, such as accounting
    /// records kept for the period the law requires.
    pub fn retained_tables(mut self, tables: impl IntoIterator<Item = &'static str>) -> Self {
        self.retained_tables.extend(tables);
        self
    }

    /// Purposes of the data keys (`kernel_data_keys`, every kind) that protect values in the
    /// [`retained_tables`](Self::retained_tables): when a tenant is erased, their keys are kept and wrapped again
    /// with the installation key before the tenant key is destroyed, so the kept rows stay readable. Every other key
    /// of the tenant is deleted and the tenant key destroyed (crypto-shredding). A module that declares keys must
    /// declare at least one retained table, and only its own purposes (`<module>.…`); it discards the keys itself once the kept rows are gone
    /// (`DataKeysOn::discard`).
    #[autoxide_macros::unstable_pub]
    pub fn retained_keys(mut self, purposes: impl IntoIterator<Item = &'static str>) -> Self {
        self.retained_keys.extend(purposes);
        self
    }

    /// Columns (`(table, column)`) holding secrets that are not marked as such by their name or by sealing (a
    /// pick-up code, a sign-in ceremony state): left out of a tenant's data export. Tables are the module's own.
    pub fn secret_columns(
        mut self,
        columns: impl IntoIterator<Item = (&'static str, &'static str)>,
    ) -> Self {
        self.secret_columns.extend(columns);
        self
    }

    /// Tables left out of a tenant's data export entirely (no rows, no row count): data the tenant's own
    /// administrators must not read, such as mail whose sender hid the recipient from them. Each table must be one of
    /// the module's own [`records`](Self::records) or helper tables, or the modules do not start. Only the tables
    /// listed are left out: list the tables that hold details of their rows, or numbers derived from them, too.
    pub fn unexported_tables(mut self, tables: impl IntoIterator<Item = &'static str>) -> Self {
        self.unexported_tables.extend(tables);
        self
    }

    /// The kinds of personal data the module holds and how long each is kept. The manifest is
    /// read again after `configure`, so periods may come from the module's configuration.
    pub fn retention(
        mut self,
        policies: impl IntoIterator<Item = crate::privacy::RetentionPolicy>,
    ) -> Self {
        self.retention.extend(policies);
        self
    }

    /// Control-plane tables: shared across the platform, living only in the control database.
    /// Every other table of the module is tenant-level and must have `tenant_id`.
    pub fn control_plane_tables(mut self, tables: impl IntoIterator<Item = &'static str>) -> Self {
        self.control_plane_tables.extend(tables);
        self
    }

    /// Why the module reaches data of tenants other than the one it is handed (`<module>.<reason>`): every
    /// cross-tenant call (`TenantDirectory::open_other_tenant`, `every_database`…) names one of these, and a reason
    /// not declared here is refused when the call runs. The list is the module's whole cross-tenant surface, in one
    /// place for review.
    pub fn cross_tenant(
        mut self,
        reasons: impl IntoIterator<Item = crate::tenancy::CrossTenant>,
    ) -> Self {
        self.cross_tenant.extend(reasons);
        self
    }

    /// Plan-based on / off features (`<module>.<name>`).
    #[cfg(feature = "unstable")]
    pub fn features(
        mut self,
        features: impl IntoIterator<Item = crate::entitlement::Feature>,
    ) -> Self {
        self.features.extend(features);
        self
    }

    /// Plan-based quotas (`<module>.<name>`). A real counter for a quota is registered at start with
    /// [`StartContext::usage_counter`](super::StartContext::usage_counter).
    #[cfg(feature = "unstable")]
    pub fn limits(mut self, limits: impl IntoIterator<Item = crate::entitlement::Limit>) -> Self {
        self.limits.extend(limits);
        self
    }
    #[cfg(not(feature = "unstable"))]
    pub(crate) fn limits(
        mut self,
        limits: impl IntoIterator<Item = crate::entitlement::Limit>,
    ) -> Self {
        self.limits.extend(limits);
        self
    }

    /// The module's permissions, named `<module>.<action>`. A released permission is a contract: renaming it makes
    /// roles that hold the old name lose access.
    pub fn permissions(mut self, permissions: impl IntoIterator<Item = Permission>) -> Self {
        self.permissions.extend(permissions);
        self
    }

    /// Feature flags (`<module>.<name>`): a new feature turned on for a few tenants or a share of users first, then
    /// widened (`FeatureFlags::enabled`). Asking about a flag no module declares is an error. Not a plan feature:
    /// what a tenant buys is [`features`](Self::features).
    #[autoxide_macros::unstable_pub]
    pub fn flags(mut self, flags: impl IntoIterator<Item = crate::ops::flags::Flag>) -> Self {
        self.flags.extend(flags);
        self
    }

    /// Importers (`<module>.<kind>`): the module takes rows from CSV / Excel files through the kernel's bulk import
    /// (`POST /api/v1/kernel/imports`). Each needs a handler registered at start (`StartContext::import_handler`).
    pub fn importers(
        mut self,
        importers: impl IntoIterator<Item = crate::ops::imports::Importer>,
    ) -> Self {
        self.importers.extend(importers);
        self
    }

    /// Exporters (`<module>.<kind>`): the module hands out its rows as CSV files through the kernel's bulk export
    /// (`POST /api/v1/kernel/exports`). Each needs a handler registered at start (`StartContext::export_handler`).
    pub fn exporters(
        mut self,
        exporters: impl IntoIterator<Item = crate::ops::exports::Exporter>,
    ) -> Self {
        self.exporters.extend(exporters);
        self
    }

    /// Pairs of permissions one person should not hold together (separation of duties). Every permission
    /// named must exist (of any module). Saving a role that holds both is allowed but warned about.
    #[autoxide_macros::unstable_pub]
    pub fn conflicts(
        mut self,
        conflicts: impl IntoIterator<Item = crate::access::PermissionConflict>,
    ) -> Self {
        self.conflicts.extend(conflicts);
        self
    }

    /// The events the module emits. A module with events creates its `<module>_events` table (`migration::helper_tables`) and
    /// records events with the `Outbox` from [`StartContext::kernel`](super::StartContext::kernel).
    pub fn events(mut self, events: impl IntoIterator<Item = EventInfo>) -> Self {
        self.events.extend(events);
        self
    }

    /// Lifecycle events of the object kinds the module owns; each event must be one of the module's own
    /// [`events`](Self::events).
    #[cfg(feature = "unstable")]
    pub fn resource_events(
        mut self,
        events: impl IntoIterator<Item = crate::resource::ResourceEvent>,
    ) -> Self {
        self.resource_events.extend(events);
        self
    }

    /// Periodic schedules: each puts a job of a kind the module runs (registered at start with
    /// [`StartContext::job`](super::StartContext::job)) on the queue each turn, for the whole database or for each
    /// tenant ([`Schedule`](crate::job::Schedule)).
    pub fn schedules(mut self, schedules: impl IntoIterator<Item = crate::job::Schedule>) -> Self {
        self.schedules.extend(schedules);
        self
    }

    /// The job kind (`<module>.<action>`, registered at start with [`StartContext::job`](super::StartContext::job)) that
    /// brings the module back in line after events it was not handed: the kernel queues one job of it, with a `null`
    /// payload, for each tenant concerned. For a module that keeps a copy of other modules' state through events.
    ///
    /// A module gets no event while it is off for a tenant — turned off on the server (`AUTOXIDE_MODULES`), not in the
    /// tenant's plan, or held read-only by it — and the events are not delivered later.
    ///
    /// **Promised**: when at least one event was not handed to the module for that reason, the job runs for that tenant
    /// once the module is on again (at least once, like every job), however long it was off. It starts after the changes
    /// behind those events were committed, so reading the current state through the other modules' traits (as of now:
    /// `read_latest()` in the module's own tables) covers them. The job comes soon after a server starts with the
    /// module, and within `AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS` (an hour by default) after a plan includes it again.
    ///
    /// **Not promised**: which events were missed, how many, or the states in between (the outbox deletes them on its
    /// usual schedule); that events recorded from now on wait for the job to finish (compare `occurred_at`, as every
    /// receiver does). The job may also come when nothing the module subscribes to happened: while it is turned off on
    /// the server, any event of the tenant counts. The first installation of the module on a database is not a return,
    /// and a delivery that failed for good is in the dead-letter queue instead.
    ///
    /// The kind is neither `allowed_while_read_only` nor a retention job of the
    /// module's dormant part: it would run while the module is off.
    pub fn after_missed_events(mut self, kind: &'static str) -> Self {
        self.after_missed_events = Some(kind);
        self
    }

    /// Deprecated endpoints and tools: marked in OpenAPI, answered with `Deprecation` / `Sunset` /
    /// `Link` headers.
    pub fn deprecations(
        mut self,
        deprecations: impl IntoIterator<Item = crate::http::Deprecation>,
    ) -> Self {
        self.deprecations.extend(deprecations);
        self
    }

    /// GraphQL relations: fields added to the types projected from the module's OpenAPI schemas that
    /// follow an id to records of a list operation, loaded in batches. Optional: every REST operation is in the
    /// GraphQL schema without declaring anything.
    pub fn graphql(
        mut self,
        relations: impl IntoIterator<Item = crate::graphql::Relation>,
    ) -> Self {
        self.graphql.extend(relations);
        self
    }

    /// Translations of the module's error codes and texts for `language`, as JSON, usually
    /// `.translation("vi", include_str!("../locales/vi.json"))`. Every error `code` of the module must have one
    /// (`cargo xtask check` verifies this).
    pub fn translation(mut self, language: &'static str, json: &'static str) -> Self {
        self.translations.push((language, json));
        self
    }

    /// Request headers of the module's own that a web page may send, lowercase (`x-device-id`): a browser refuses to send a
    /// header the server does not list. The headers every endpoint shares (`authorization`, `idempotency-key`,
    /// `autoxide-tenant`…) are listed already. Which origins may call stays the operator's choice
    /// (`AUTOXIDE_HTTP_CORS_ORIGINS`). A name that is not a lowercase header name is a startup error.
    pub fn cors_request_headers(mut self, names: impl IntoIterator<Item = &'static str>) -> Self {
        self.cors_request_headers.extend(names);
        self
    }

    /// Response headers of the module's own that JavaScript of a web page may read, lowercase: a browser hides any other
    /// from it. Same rules as [`cors_request_headers`](Self::cors_request_headers).
    pub fn cors_response_headers(mut self, names: impl IntoIterator<Item = &'static str>) -> Self {
        self.cors_response_headers.extend(names);
        self
    }

    /// The page that documents the module's error codes, an absolute `http(s)` URL without `#`, e.g.
    /// `https://example.com/docs/errors`. The `type` of a problem whose `code` is the module's (`<module>.…`) becomes
    /// `<url>#<code>`, so the page needs an anchor per code. Without it, `type` points at Autoxide's error catalog,
    /// which only lists the codes of the modules in Autoxide's repository. A malformed URL is a startup error.
    pub fn error_docs(mut self, url: &'static str) -> Self {
        self.error_docs = Some(url);
        self
    }

    /// The declared error page ([`error_docs`](Self::error_docs)).
    pub fn declared_error_docs(&self) -> Option<&'static str> {
        self.error_docs
    }

    /// Sub-area groups and menu items for the UI.
    #[autoxide_macros::unstable_pub]
    pub fn navigation(mut self, navigation: Navigation) -> Self {
        self.navigation = navigation;
        self
    }

    /// Column `table.column` holds a secret encrypted per tenant with `purpose`
    /// ([`Sealer`](crate::secret::Sealer)), rows identified by `row_column` (usually `id`): what
    /// `autoxide secrets reseal` encrypts again after a rotation of the root key. Declare every sealed column. The
    /// table is the module's own.
    pub fn sealed(
        mut self,
        table: &'static str,
        column: &'static str,
        purpose: &'static str,
        row_column: &'static str,
    ) -> Self {
        let when = None;
        self.sealed.push(crate::secret::SealedColumn { table, column, purpose, row_column, when });
        self
    }

    /// Like [`sealed`](Self::sealed), for a column that holds a sealed value only where the boolean column `when`
    /// is true (plain values elsewhere).
    pub fn sealed_when(
        mut self,
        table: &'static str,
        column: &'static str,
        purpose: &'static str,
        row_column: &'static str,
        when: &'static str,
    ) -> Self {
        let when = Some(when);
        self.sealed.push(crate::secret::SealedColumn { table, column, purpose, row_column, when });
        self
    }

    /// The organization unit of the rows of `tables` decides what someone may do (a membership, the fence of an API
    /// key, an invitation, a delegation, a rule acting on a branch) rather than labelling data. Re-attaching such a
    /// row to another unit would grant access, so `autoxide tenant stray-units` never lists or re-attaches them: fix
    /// them through the module's own API. Tables are the module's own.
    pub fn access_scoped(mut self, tables: impl IntoIterator<Item = &'static str>) -> Self {
        self.access_scoped.extend(tables);
        self
    }

    /// Why nothing people type into one of the kernel's own modules is read by a content scanner
    /// ([`UnstableManifest::content`] for every other module).
    pub(crate) fn no_content(mut self, why: crate::contracts::content::ContentField) -> Self {
        let fields = vec![why];
        self.unstable.content =
            Some(crate::contracts::content::ContentDeclaration { kinds: Vec::new(), fields });
        self
    }

    /// Declarations of the experimental tier: their shape may change in a minor
    /// release. Needs the feature `unstable`.
    #[cfg(feature = "unstable")]
    pub fn unstable(mut self, build: impl FnOnce(UnstableManifest) -> UnstableManifest) -> Self {
        self.unstable = build(self.unstable);
        self
    }
}

impl std::fmt::Debug for Manifest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Manifest")
            .field("name", &self.name)
            .field("stability", &self.stability)
            .finish_non_exhaustive()
    }
}

/// The experimental part of a [`Manifest`]: concepts whose shape may still change in a minor release.
#[derive(Clone, Default)]
pub struct UnstableManifest {
    pub(crate) sync_resources: Vec<crate::sync::SyncResource>,
    /// What the module lets a content scanner read; `None`: it says nothing, so nothing is read.
    pub(crate) content: Option<crate::contracts::content::ContentDeclaration>,
}

// Chỉ có khi bật `unstable`: tắt feature thì module không khai được gì ở đây, kernel vẫn đọc các trường (rỗng).
#[cfg(feature = "unstable")]
impl UnstableManifest {
    /// Record kinds an offline app can sync: the module creates its `<module>_changes` table
    /// (`sync::create_table`, `sync::create_record_index`) in its migration and records changes with the `SyncLog` in the write transaction.
    pub fn sync_resources(
        mut self,
        resources: impl IntoIterator<Item = crate::sync::SyncResource>,
    ) -> Self {
        self.sync_resources.extend(resources);
        self
    }

    /// What people type into this module, for a content scanner: the kinds of records and how each input field may be
    /// read ([`crate::unstable::content`]). A module with nothing to read says why, with no kinds and
    /// `[ContentField::never_the_rest("…")]`. With kinds, the module contributes a
    /// [`ContentSource`](crate::unstable::content::ContentSource) in `start`. Once per module: a second call replaces the
    /// first.
    pub fn content(
        mut self,
        kinds: impl IntoIterator<Item = crate::contracts::content::ContentKind>,
        fields: impl IntoIterator<Item = crate::contracts::content::ContentField>,
    ) -> Self {
        self.content = Some(crate::contracts::content::ContentDeclaration {
            kinds: kinds.into_iter().collect(),
            fields: fields.into_iter().collect(),
        });
        self
    }
}

impl std::fmt::Debug for UnstableManifest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("UnstableManifest").finish_non_exhaustive()
    }
}
