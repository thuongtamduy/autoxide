//! Dormant mode: a module that is in the program but turned off
//! (`AUTOXIDE_MODULES`) still takes part in personal data and the tenant lifecycle, so its data is never
//! left out when a person asks for their data or for its deletion, or when a tenant is moved or deleted
//! (Vietnam, Personal Data Protection Law 91/2025/QH15 and Decree 356/2025/ND-CP; check the original texts).
//!
//! - A turned-off module never starts: no routes, no MCP tools, no jobs, no event other than
//!   [`USER_DELETED`](crate::privacy::USER_DELETED), no migrations on a database that never had its tables.
//!   The one exception is retention: a job registered with [`DormantContext::retention_job`] still runs on the
//!   module's own schedules, only on databases that have its tables, so data past its retention period is
//!   deleted even while the module is off.
//! - Instead the kernel calls [`Module::dormant`](super::Module::dormant) after every enabled module has
//!   started. The module registers there its part of a person's data export
//!   ([`DormantContext::personal_data`]), what it deletes when an account is deleted
//!   ([`DormantContext::on_user_deleted`]) and its part about people without an account
//!   ([`DormantContext::subject_data`]) — usually the same objects it registers in `start`.
//! - The kernel calls those parts only for a tenant whose database has the module's tables (its migration
//!   history): a database that never ran the module holds none of its data.
//! - The tenant lifecycle covers the tables of turned-off modules by their declarations: deleting, exporting and
//!   moving a tenant need nothing more from the module (`Manifest::retained_tables`,
//!   `Manifest::control_plane_tables`, `Manifest::relocation`, `Manifest::migrations`). What the module keeps
//!   OUTSIDE the tenant's database and storage it deletes in a hook run before a tenant is erased for good
//!   ([`DormantContext::before_tenant_erased`]).

use std::sync::Arc;

use super::{Apis, ModuleError};
use crate::error::Error;
use crate::event::{Delivered, EventHandler, Subscription};
use crate::i18n::Translations;
use crate::privacy::{PersonalData, PersonalDataExport, SubjectData, USER_DELETED};
use crate::tenancy::{DatabaseRegistry, TenantContext};

/// What a turned-off module can use and register in [`Module::dormant`](super::Module::dormant).
///
/// Boundary: a turned-off module reads its configuration and may open its own resources (e.g. its file store)
/// only to export, delete and move personal data. Nothing registered here serves requests: no routes, MCP
/// tools, events other than [`USER_DELETED`](crate::privacy::USER_DELETED), no trait for other modules, and no
/// jobs other than retention jobs ([`retention_job`](Self::retention_job)). [`tenancy`](Self::tenancy) hands out the whole database registry because a dormant part reads
/// a tenant's database at call time; a dormant part uses it only to reach tenant databases and the shared file
/// store, never to change the registry.
pub struct DormantContext<'a> {
    pub(super) module: &'static str,
    pub(super) apis: &'a Apis,
    pub(super) tenancy: DatabaseRegistry,
    pub(super) cross_tenant: Vec<crate::tenancy::CrossTenant>,
    pub(super) translations: &'a Translations,
    pub(super) personal_data: &'a PersonalDataExport,
    pub(super) subscriptions: &'a mut Vec<(&'static str, Subscription)>,
    pub(super) sync_keep: jiff::SignedDuration,
    pub(super) storage: &'a mut Option<SharedStorage>,
    pub(super) erase_hooks: &'a mut Vec<crate::tenancy::erasure::NamedEraseHook>,
    pub(super) jobs: &'a mut Vec<(&'static str, crate::job::JobRegistration)>,
    pub(super) checks: &'a mut Vec<Arc<dyn crate::tenancy::RelocationCheck>>,
    pub(super) entitlements: crate::entitlement::EntitlementsHandle,
}

/// What setting up the turned-off modules gives back.
#[derive(Default)]
pub(super) struct Started {
    /// Their account-deletion subscriptions.
    pub subscriptions: Vec<(&'static str, Subscription)>,
    /// The file store one of them opened, if any.
    pub storage: Option<SharedStorage>,
    /// What they do before a tenant is erased for good.
    pub erase_hooks: Vec<crate::tenancy::erasure::NamedEraseHook>,
    /// Their retention jobs.
    pub jobs: Vec<(&'static str, crate::job::JobRegistration)>,
    /// Their checks of split / merge runs.
    pub checks: Vec<Arc<dyn crate::tenancy::RelocationCheck>>,
}

/// The file store a turned-off module opened itself, with its opener of placement stores.
pub(super) type SharedStorage =
    (Arc<dyn crate::storage::Storage>, Option<Arc<dyn crate::storage::StorageOpener>>);

impl DormantContext<'_> {
    /// The name of the module being set up.
    pub fn module(&self) -> &'static str {
        self.module
    }

    /// The database registry: a tenant's database through `tenancy().tenant(id)`.
    #[autoxide_macros::unstable_pub]
    pub fn tenancy(&self) -> DatabaseRegistry {
        self.tenancy.clone()
    }

    /// The module's door to other tenants ([`TenantDirectory`](crate::tenancy::TenantDirectory)), limited to the
    /// reasons it declares in `Manifest::cross_tenant`: a dormant part reaches the tenant it exports or erases, and
    /// the file stores, through it.
    #[autoxide_macros::unstable_pub]
    pub fn tenants(&self) -> crate::tenancy::TenantDirectory {
        crate::tenancy::TenantDirectory::new(
            self.tenancy.clone(),
            self.module,
            self.cross_tenant.iter().copied(),
            self.entitlements.clone(),
        )
    }

    /// Translations of every module.
    pub fn translations(&self) -> &Translations {
        self.translations
    }

    /// The trait `T` that the kernel or an ENABLED module published (e.g. `dyn Storage` of `files`,
    /// `SecretKey`); `None` when no enabled module publishes it. A turned-off module never publishes
    /// anything, so a dormant part must work without other turned-off modules.
    pub fn api<T>(&self) -> Option<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.apis.get::<T>()
    }

    /// Where the module writes the change stream for offline apps (`<module>_changes`), as in
    /// `StartContext::kernel::<SyncLog>()`: deleting a person's data records the
    /// deletions there too. Experimental tier (feature `unstable`).
    #[cfg(feature = "unstable")]
    pub fn sync_log(&self) -> crate::sync::SyncLog {
        // Chỉ ghi dấu xoá, không đọc luồng: không cần sổ loại chia sẻ.
        crate::sync::SyncLog::new(self.module, self.sync_keep, Default::default())
    }

    /// Traits that the kernel or ENABLED modules contribute to (`StartContext::contribute`), e.g. provider
    /// connectors a dormant part must call to delete a person's data held at the provider.
    pub fn contributions<T>(&self) -> Vec<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.apis.contributions::<T>()
    }

    /// Offers the file store the turned-off module opened from its own configuration (the `files` module
    /// does this): when no enabled module publishes `dyn Storage`, the kernel uses it for the tenant
    /// lifecycle and other dormant parts reach it through `tenancy().shared_storage()`, so stored content is
    /// deleted too. Only the first offer is kept.
    // Lối riêng cho `files` (module duy nhất mở kho): ẩn khỏi tài liệu công khai, không thuộc hợp đồng ổn định
    // (chính sách tương thích không cam kết phần `#[doc(hidden)]`).
    #[doc(hidden)]
    pub fn share_storage(
        &mut self,
        storage: Arc<dyn crate::storage::Storage>,
        opener: Option<Arc<dyn crate::storage::StorageOpener>>,
    ) {
        if self.storage.is_none() {
            *self.storage = Some((storage, opener));
        }
    }

    /// Registers the module's part of a person's data export (the same [`PersonalData`] it registers in
    /// `start`). Called only for tenants whose database has the module's tables.
    pub fn personal_data(&mut self, exporter: Arc<dyn PersonalData>) -> Result<(), Error> {
        self.personal_data.register_dormant(self.module, exporter)
    }

    /// Registers the module's part about people without an account (the same [`SubjectData`] it contributes in
    /// `start`). Called only for tenants whose database has the module's tables.
    pub fn subject_data(&mut self, part: Arc<dyn SubjectData>) -> Result<(), Error> {
        self.personal_data.subjects().register_dormant(self.module, part)
    }

    /// Registers what the module deletes or anonymizes when an account is deleted
    /// ([`USER_DELETED`]); the same handler it subscribes when enabled. Called only for events of tenants
    /// whose database has the module's tables. Must tolerate the same event twice, like every receiver.
    pub fn on_user_deleted(&mut self, handler: Arc<dyn EventHandler>) -> Result<(), Error> {
        if self.subscriptions.iter().any(|(module, _)| *module == self.module) {
            return Err(Error::internal(format!(
                "module `{}` registers its dormant `{USER_DELETED}` handler twice; register it once",
                self.module
            )));
        }
        let handler = Arc::new(WhenInstalled { module: self.module, inner: handler });
        self.subscriptions.push((self.module, Subscription::new(USER_DELETED, handler)));
        Ok(())
    }

    /// Registers a job that keeps the module's data within its retention periods while the module is off (e.g.
    /// deleting expired submissions and export files): the worker runs it on the module's own schedules
    /// (`Manifest::schedules`) for that job kind, and only on databases that have the module's tables. Nothing
    /// else of the module runs, so the job works without other turned-off modules and records no events (nobody
    /// delivers a turned-off module's events). Its kind starts with `<module>.`, like every job kind.
    pub fn retention_job(&mut self, job: crate::job::JobRegistration) -> Result<(), Error> {
        let kind = job.kind();
        if crate::job::module_of(kind) != Some(self.module) {
            return Err(Error::internal(format!(
                "module `{}` registers the dormant job kind `{kind}`; its job kinds must start with `{}.`",
                self.module, self.module
            )));
        }
        if self.jobs.iter().any(|(_, known)| known.kind() == kind) {
            return Err(Error::internal(format!(
                "module `{}` registers the dormant job kind `{kind}` twice",
                self.module
            )));
        }
        self.jobs.push((self.module, job));
        Ok(())
    }

    /// The tenants' plans and usage (the same handle as `StartContext::kernel::<EntitlementsHandle>()`), e.g. for a
    /// [`relocation_check`](Self::relocation_check) about a plan limit.
    #[autoxide_macros::unstable_pub]
    pub fn entitlements(&self) -> crate::entitlement::EntitlementsHandle {
        self.entitlements.clone()
    }

    /// Registers a check of split / merge runs (the same
    /// [`RelocationCheck`](crate::tenancy::RelocationCheck) it contributes in `start`): the module's rows still
    /// move while it is off, so a rule about them still holds. Asked only when the source database has the module's
    /// tables; the target may lack them.
    #[autoxide_macros::unstable_pub]
    pub fn relocation_check(&mut self, check: Arc<dyn crate::tenancy::RelocationCheck>) {
        self.checks.push(Arc::new(CheckWhenInstalled { module: self.module, inner: check }));
    }

    /// Registers what the module does before a tenant is erased for good (the same
    /// [`BeforeTenantErased`](crate::tenancy::BeforeTenantErased) it contributes in `start`), e.g. deleting call
    /// recordings still held by a provider. Called only for tenants whose database has the module's tables.
    #[autoxide_macros::unstable_pub]
    pub fn before_tenant_erased(
        &mut self,
        hook: Arc<dyn crate::tenancy::BeforeTenantErased>,
    ) -> Result<(), Error> {
        if self.erase_hooks.iter().any(|(module, _)| *module == self.module) {
            return Err(Error::internal(format!(
                "module `{}` registers its dormant tenant-erasure hook twice; register it once",
                self.module
            )));
        }
        let hook = Arc::new(EraseWhenInstalled { module: self.module, inner: hook });
        self.erase_hooks.push((self.module, hook));
        Ok(())
    }
}

/// Calls [`Module::dormant`] of every turned-off module, after every enabled module has started; returns the
/// account-deletion subscriptions they registered.
pub(super) fn start(
    dormant: &[super::Loaded],
    apis: &Apis,
    tenancy: &DatabaseRegistry,
    translations: &Translations,
    personal_data: &PersonalDataExport,
    sync_keep: jiff::SignedDuration,
    entitlements: &crate::entitlement::EntitlementsHandle,
) -> Result<Started, ModuleError> {
    let mut started = Started::default();
    for module in dormant {
        let name = module.name();
        let mut context = DormantContext {
            module: name,
            apis,
            tenancy: tenancy.clone(),
            cross_tenant: module.manifest().cross_tenant,
            translations,
            personal_data,
            subscriptions: &mut started.subscriptions,
            sync_keep,
            storage: &mut started.storage,
            erase_hooks: &mut started.erase_hooks,
            jobs: &mut started.jobs,
            checks: &mut started.checks,
            entitlements: entitlements.clone(),
        };
        module.module().dormant(&mut context).map_err(|error| {
            ModuleError::new(format!(
                "turned-off module `{name}` failed to set up its dormant part: {error}"
            ))
        })?;
        // Kho module tắt vừa mở thì module tắt đăng ký sau thấy được ngay (vd `conversations` sau `files`).
        if let Some((shared, opener)) = &started.storage
            && apis.get::<dyn crate::storage::Storage>().is_none()
            && tenancy.shared_storage().is_none()
        {
            tenancy.use_storage(Some(shared.clone()), opener.clone());
        }
    }
    Ok(started)
}

/// One migrator per turned-off module (its own migrations only), keyed on the control database like the
/// placements' migrator: a move applies them only where the module already has tables.
pub(super) fn migrators(
    dormant: &[super::Loaded],
    keys: &crate::secret::KeyConfig,
    tenancy: &DatabaseRegistry,
) -> Result<Vec<(&'static str, crate::migration::Migrator)>, ModuleError> {
    dormant
        .iter()
        .map(|module| {
            let migrations = crate::migration::ModuleMigrations::of_manifest(module.manifest());
            let migrator = crate::migration::Migrator::new(vec![migrations])
                .map_err(|error| ModuleError::new(error.to_string()))?
                .with_keys(keys.clone())
                .keyed_on(tenancy.control());
            Ok((module.name(), migrator))
        })
        .collect()
}

/// Whether the tables of module `module` exist in the database of `tenant` (it has the module's migration history).
/// Code that reads its own tables while its module may be turned off asks first: a database that never ran the module
/// has none of them.
pub async fn installed(module: &str, tenant: &TenantContext) -> Result<bool, Error> {
    let history = format!("{module}_migrations");
    Ok(crate::migration::module_installed(tenant.database().read(), &history).await?)
}

/// Calls the dormant handler only when the tenant's database has the module's tables; otherwise there is
/// nothing to delete and the event counts as delivered.
struct WhenInstalled {
    module: &'static str,
    inner: Arc<dyn EventHandler>,
}

/// Calls the dormant tenant-erasure hook only when the tenant's database has the module's tables.
struct EraseWhenInstalled {
    module: &'static str,
    inner: Arc<dyn crate::tenancy::BeforeTenantErased>,
}

/// Asks a turned-off module's check only when the source database has the module's tables: otherwise none of its
/// rows move.
struct CheckWhenInstalled {
    module: &'static str,
    inner: Arc<dyn crate::tenancy::RelocationCheck>,
}

#[async_trait::async_trait]
impl crate::tenancy::RelocationCheck for CheckWhenInstalled {
    fn applies(&self, kind: crate::tenancy::relocate::RelocationKind) -> bool {
        self.inner.applies(kind)
    }

    async fn refusals(
        &self,
        context: &crate::tenancy::relocate::RelocationContext,
    ) -> Result<Vec<Error>, Error> {
        if context.source_has_module(self.module).await? {
            self.inner.refusals(context).await
        } else {
            Ok(Vec::new())
        }
    }

    async fn before_freeze(&self, tenant: &TenantContext) -> Result<bool, Error> {
        if installed(self.module, tenant).await? {
            self.inner.before_freeze(tenant).await
        } else {
            Ok(false)
        }
    }

    async fn narrow(
        &self,
        context: &crate::tenancy::relocate::RelocationContext,
    ) -> Result<crate::tenancy::relocate::Narrowed, Error> {
        if context.source_has_module(self.module).await? {
            self.inner.narrow(context).await
        } else {
            Ok(crate::tenancy::relocate::Narrowed::default())
        }
    }

    async fn split_warnings(
        &self,
        context: &crate::tenancy::relocate::RelocationContext,
    ) -> Result<Vec<crate::tenancy::relocate::RelocationWarning>, Error> {
        if context.source_has_module(self.module).await? {
            self.inner.split_warnings(context).await
        } else {
            Ok(Vec::new())
        }
    }

    async fn complete_split(
        &self,
        context: &crate::tenancy::relocate::RelocationContext,
        created: &crate::db::TenantTx,
    ) -> Result<(), Error> {
        if context.source_has_module(self.module).await? {
            self.inner.complete_split(context, created).await
        } else {
            Ok(())
        }
    }

    async fn complete_merge(
        &self,
        context: &crate::tenancy::relocate::RelocationContext,
        receiving: &crate::db::TenantTx,
    ) -> Result<(), Error> {
        if context.source_has_module(self.module).await? {
            self.inner.complete_merge(context, receiving).await
        } else {
            Ok(())
        }
    }

    async fn keep_on_split(
        &self,
        context: &crate::tenancy::relocate::RelocationContext,
        source: &crate::db::TenantTx,
    ) -> Result<(), Error> {
        if context.source_has_module(self.module).await? {
            self.inner.keep_on_split(context, source).await
        } else {
            Ok(())
        }
    }
}

#[async_trait::async_trait]
impl crate::tenancy::BeforeTenantErased for EraseWhenInstalled {
    async fn before_erase(&self, tenant: &TenantContext) -> Result<(), Error> {
        if installed(self.module, tenant).await? {
            self.inner.before_erase(tenant).await
        } else {
            Ok(())
        }
    }
}

#[async_trait::async_trait]
impl EventHandler for WhenInstalled {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if installed(self.module, &event.tenant).await? {
            self.inner.handle(event).await
        } else {
            Ok(())
        }
    }
}
