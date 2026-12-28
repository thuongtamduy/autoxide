//! The one door a module has to the data of a tenant other than the one it was handed: opening another
//! tenant, the platform tenant, every tenant, every database of the installation, every file store. Each door is a
//! method with its own name and takes a [`CrossTenant`] reason that the module declares in
//! [`Manifest::cross_tenant`](crate::module::Manifest::cross_tenant): a reason the module did not declare is
//! refused, and each use is counted in `kernel_cross_tenant_access_total{module, kind}`. The registry under it
//! (connection pools, raw databases) never reaches the module.
//!
//! What it does not promise: a module runs in the same process as the kernel, so a module written to do harm has
//! other ways out (see `docs/COMPATIBILITY.md`). The door makes a deliberate cross-tenant access visible — a name,
//! a declared reason, a metric, a baseline in review — and keeps an accidental one from compiling.

use std::sync::Arc;

use super::registry::homes::TenantHomes;
use super::registry::{ChildTenant, FileStore};
use super::relocate::{TenantRelatives, TenantSources};
use super::{DatabaseRegistry, PlacementId, TenancyMode, TenantContext, TenantId};
use crate::database::Database;
use crate::error::Error;
use crate::storage::Storage;

/// Why a module reaches data of other tenants: a key `<module>.<reason>` and one sentence for people. Declared in
/// [`Manifest::cross_tenant`](crate::module::Manifest::cross_tenant) and passed to every cross-tenant call, so each
/// access names its reason and the list of reasons of a module is in one place.
///
/// ```
/// use autoxide_kernel::tenancy::CrossTenant;
///
/// /// The nightly job that empties the notes trash of every tenant.
/// const PURGE_TRASH: CrossTenant =
///     CrossTenant::new("notes.purge_trash", "Empty the notes trash of every tenant.");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CrossTenant {
    key: &'static str,
    why: &'static str,
}

impl CrossTenant {
    /// A reason with key `key` (`<module>.<reason>`, lowercase letters, digits and `_`) and the sentence `why`.
    pub const fn new(key: &'static str, why: &'static str) -> Self {
        CrossTenant { key, why }
    }

    /// The key, `<module>.<reason>`.
    pub const fn key(&self) -> &'static str {
        self.key
    }

    /// The sentence that says why.
    pub const fn why(&self) -> &'static str {
        self.why
    }
}

/// The problems in the reasons `module` declares; empty means valid. Checked at startup, next to the other keys
/// of the manifest.
pub(crate) fn reason_problems(module: &str, reasons: &[CrossTenant]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for reason in reasons {
        let local = reason.key.strip_prefix(module).and_then(|rest| rest.strip_prefix('.'));
        if !local.is_some_and(crate::module::is_identifier) {
            problems.push(format!(
                "module `{module}` declares the cross-tenant reason `{}`: the key must be `{module}.<reason>` \
                 (lowercase letters, digits and `_`)",
                reason.key
            ));
        }
        if reason.why.trim().is_empty() {
            problems.push(format!(
                "module `{module}` declares the cross-tenant reason `{}` without a sentence saying why",
                reason.key
            ));
        }
        if !seen.insert(reason.key) {
            problems.push(format!(
                "module `{module}` declares the cross-tenant reason `{}` twice",
                reason.key
            ));
        }
    }
    problems
}

/// What a cross-tenant access was, for the label `kind` of `kernel_cross_tenant_access_total` (a small fixed set).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Tenant,
    Platform,
    EveryTenant,
    EveryDatabase,
    FileStore,
    /// Every tenant of one database: `ControlPlane::sweep_all_tenants` (the control database) and
    /// `JobContext::sweep_all_tenants` (the database a job of the whole database runs on),
    /// `UpgradeContext::sweep_all_tenants` (the database being upgraded).
    Sweep,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Tenant => "tenant",
            Kind::Platform => "platform",
            Kind::EveryTenant => "every_tenant",
            Kind::EveryDatabase => "every_database",
            Kind::FileStore => "file_store",
            Kind::Sweep => "sweep",
        }
    }
}

/// The cross-tenant reasons a module declares, checked before each cross-tenant access. `any` (every reason
/// accepted) is for the kernel's own handles and for handles a test builds by hand; a module's handles always carry
/// the list from its manifest.
#[derive(Clone, Debug)]
pub(crate) struct DeclaredReasons(Option<Arc<[&'static str]>>);

impl DeclaredReasons {
    pub(crate) fn of(reasons: impl IntoIterator<Item = CrossTenant>) -> Self {
        DeclaredReasons(Some(reasons.into_iter().map(|reason| reason.key).collect()))
    }

    pub(crate) fn any() -> Self {
        DeclaredReasons(None)
    }

    /// The reasons `manifest` declares, as the kernel hands them to module `module`; nothing when the manifest is of
    /// another module or its reasons are ones the kernel refuses at startup (wrong prefix, twice, no sentence), so a
    /// test that loads them fails like the app would.
    pub(crate) fn of_manifest(module: &str, manifest: &crate::module::Manifest) -> Self {
        let valid = reason_problems(module, &manifest.cross_tenant).is_empty();
        if manifest.name == module && valid {
            DeclaredReasons::of(manifest.cross_tenant.iter().copied())
        } else {
            DeclaredReasons::of([])
        }
    }

    // Lý do phải được module khai (lỗi lập trình nếu không: báo rõ chỗ sửa). Không đếm: dùng khi chưa chắc có chạm
    // khách khác (token trong link chỉ chạm khách khác khi nó nêu khách).
    pub(crate) fn check(&self, module: &'static str, reason: &CrossTenant) -> Result<(), Error> {
        if let Some(declared) = &self.0
            && !declared.contains(&reason.key)
        {
            return Err(Error::internal(format!(
                "module `{module}` uses the cross-tenant reason `{}`, which it does not declare in \
                 `Manifest::cross_tenant`",
                reason.key
            )));
        }
        Ok(())
    }

    // Mọi cửa xuyên khách đi qua đây: kiểm lý do đã khai, rồi đếm.
    // `module` là `&'static str` nên nhãn của số đo không cấp phát chuỗi mới.
    pub(crate) fn admit(
        &self,
        module: &'static str,
        reason: &CrossTenant,
        kind: Kind,
    ) -> Result<(), Error> {
        self.check(module, reason)?;
        metrics::counter!(
            "kernel_cross_tenant_access_total",
            "module" => module,
            "kind" => kind.label()
        )
        .increment(1);
        tracing::debug!(module, reason = reason.key, kind = kind.label(), "cross-tenant access");
        Ok(())
    }
}

/// The door to other tenants of one module: `context.kernel::<TenantDirectory>()` at start. Cheap to clone.
///
/// Stable: finding the tenant of a link's token ([`resolve_link_token`](Self::resolve_link_token)) and checking that it
/// accepts writes ([`ensure_writable`](Self::ensure_writable)) and has the module
/// ([`module_enabled`](Self::module_enabled)). In power, the first opens a tenant by ID: whoever writes
/// the token picks the tenant, so it is safe only when the module then proves the raw part there. The other doors
/// (another tenant by a trusted ID, every tenant, every database, the file stores) need the kernel feature `unstable`.
#[derive(Clone)]
pub struct TenantDirectory {
    registry: DatabaseRegistry,
    module: &'static str,
    reasons: DeclaredReasons,
    /// Plans, for [`TenantDirectory::ensure_writable`] and [`TenantDirectory::module_enabled`].
    entitlements: crate::entitlement::EntitlementsHandle,
}

impl std::fmt::Debug for TenantDirectory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenantDirectory").field("module", &self.module).finish_non_exhaustive()
    }
}

impl TenantDirectory {
    // Kernel dựng cho từng module, từ danh sách lý do module khai trong Manifest.
    pub(crate) fn new(
        registry: DatabaseRegistry,
        module: &'static str,
        reasons: impl IntoIterator<Item = CrossTenant>,
        entitlements: crate::entitlement::EntitlementsHandle,
    ) -> Self {
        TenantDirectory { registry, module, reasons: DeclaredReasons::of(reasons), entitlements }
    }

    // Sổ của module `manifest` cho test dựng service bằng tay (`host::testing::tenant_directory`): chỉ nhận lý do
    // manifest khai, như lúc chạy thật.
    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub(crate) fn declared_by(
        registry: DatabaseRegistry,
        manifest: &crate::module::Manifest,
        entitlements: crate::entitlement::EntitlementsHandle,
    ) -> Self {
        let module = manifest.name;
        TenantDirectory {
            registry,
            module,
            reasons: DeclaredReasons::of_manifest(module, manifest),
            entitlements,
        }
    }

    pub(crate) fn check(&self, reason: &CrossTenant) -> Result<(), Error> {
        self.reasons.check(self.module, reason)
    }

    pub(crate) fn admit(&self, reason: &CrossTenant, kind: Kind) -> Result<(), Error> {
        self.reasons.admit(self.module, reason, kind)
    }

    pub(crate) fn registry(&self) -> &DatabaseRegistry {
        &self.registry
    }

    pub(crate) fn entitlements(&self) -> &crate::entitlement::EntitlementsHandle {
        &self.entitlements
    }

    /// Whether the plan of `tenant` includes this module (the one this directory was handed to).
    ///
    /// Rarely needed: the kernel already refuses the module's routes, tools, jobs, events and inbound webhooks for a tenant
    /// whose plan leaves the module out, and [`Later::for_tenant`](crate::module::Later::for_tenant) leaves out what the
    /// module publishes to others. Ask here only where the kernel does not know the tenant: a public endpoint that takes it
    /// from the token of a link ([`resolve_link_token`](Self::resolve_link_token)), a trait other modules
    /// [`require`](crate::module::StartContext::require). Ask before `begin_write()`: it reads the plan.
    pub async fn module_enabled(&self, tenant: &TenantContext) -> Result<bool, Error> {
        self.entitlements.module_enabled(tenant.id(), self.module).await
    }

    /// The context of tenant `id`, which is not the tenant the caller was handed: a job that found rows of several
    /// tenants, a support or parent–child feature that checked its own permission first. Missing:
    /// `tenant_not_found`. Uses the registry's cache: no extra query on the hot path.
    #[autoxide_macros::unstable_pub]
    pub async fn open_other_tenant(
        &self,
        id: TenantId,
        reason: &CrossTenant,
    ) -> Result<TenantContext, Error> {
        self.admit(reason, Kind::Tenant)?;
        self.registry.tenant(id).await
    }

    /// The context of the tenant with short name `slug` (an operator command naming a tenant).
    #[autoxide_macros::unstable_pub]
    pub async fn open_tenant_by_slug(
        &self,
        slug: &str,
        reason: &CrossTenant,
    ) -> Result<TenantContext, Error> {
        self.admit(reason, Kind::Tenant)?;
        self.registry.tenant_by_slug(slug).await
    }

    /// The platform tenant (where the operator's staff live): system mail, platform-wide rule packs, notices to the
    /// operator.
    #[autoxide_macros::unstable_pub]
    pub fn platform_tenant(&self, reason: &CrossTenant) -> Result<TenantContext, Error> {
        self.admit(reason, Kind::Platform)?;
        Ok(self.registry.default_tenant())
    }

    /// Every tenant that still has data (`single` mode: the default tenant). A tenant that cannot be opened is
    /// skipped, with a log entry.
    #[autoxide_macros::unstable_pub]
    pub async fn every_tenant(&self, reason: &CrossTenant) -> Result<Vec<TenantContext>, Error> {
        self.admit(reason, Kind::EveryTenant)?;
        self.registry.all_tenants().await
    }

    /// Every database this server runs jobs for (`single` mode: the control database), each as a
    /// [`DatabaseSweep`]: for a check that must look at the data of every tenant on every database.
    #[autoxide_macros::unstable_pub]
    pub async fn every_database(&self, reason: &CrossTenant) -> Result<Vec<DatabaseSweep>, Error> {
        self.admit(reason, Kind::EveryDatabase)?;
        Ok(self
            .registry
            .databases()
            .await?
            .into_iter()
            .map(|(placement, name, database)| {
                DatabaseSweep::new(placement, name, database, self.module, *reason)
            })
            .collect())
    }

    /// Every place a tenant with data lives, also on databases this server runs no jobs for: to look someone up in the
    /// whole installation when "nowhere" must be right. See [`TenantHomes`] for how to read it.
    #[autoxide_macros::unstable_pub]
    pub async fn tenant_homes(&self, reason: &CrossTenant) -> Result<TenantHomes, Error> {
        self.admit(reason, Kind::EveryDatabase)?;
        TenantHomes::open(self.registry.clone(), self.module, *reason).await
    }

    /// Handles across every tenant on the database of `tenant` (a tenant this module already opened): for work that
    /// must change rows of several tenants on that one database in one transaction (moving a tenant's report
    /// figures between two root tenants' stores that share a database). Counted like
    /// [`ControlPlane::sweep_all_tenants`](crate::db::ControlPlane::sweep_all_tenants).
    #[autoxide_macros::unstable_pub]
    pub fn sweep_database_of<'t>(
        &self,
        tenant: &'t TenantContext,
        reason: &CrossTenant,
    ) -> Result<crate::db::AllTenants<'t>, Error> {
        self.admit(reason, Kind::Sweep)?;
        Ok(crate::db::AllTenants::counted(tenant.database(), self.module, reason))
    }

    /// The shared file store (of the `files` module), holding the files of every tenant that has no store of its
    /// own; `None` when no module publishes one.
    #[autoxide_macros::unstable_pub]
    pub fn shared_file_store(
        &self,
        reason: &CrossTenant,
    ) -> Result<Option<Arc<dyn Storage>>, Error> {
        self.admit(reason, Kind::FileStore)?;
        Ok(self.registry.shared_storage())
    }

    /// Every file store: `shared`, then each placement's own store (the orphan-file cleanup scans each one).
    #[autoxide_macros::unstable_pub]
    pub async fn every_file_store(
        &self,
        shared: Arc<dyn Storage>,
        reason: &CrossTenant,
    ) -> Result<Vec<FileStore>, Error> {
        self.admit(reason, Kind::FileStore)?;
        self.registry.file_stores(shared).await
    }

    /// Whether the installation runs one tenant or many.
    #[autoxide_macros::unstable_pub]
    pub fn tenancy_mode(&self) -> TenancyMode {
        self.registry.mode()
    }

    /// The ancestor tenants of tenant `id`, parent first (IDs only, no data).
    #[autoxide_macros::unstable_pub]
    pub async fn tenant_ancestors(&self, id: TenantId) -> Result<Vec<TenantId>, Error> {
        self.registry.tenant_ancestors(id).await
    }

    /// Which of the tenants `ids` were erased for good (IDs only, no data). Asked before opening tenants that may be long gone: an erased
    /// one keeps its row in the register, but the database it was in may not exist any more, so opening it can fail for ever.
    #[autoxide_macros::unstable_pub]
    pub async fn erased_tenants(
        &self,
        ids: &[TenantId],
    ) -> Result<std::collections::HashSet<TenantId>, Error> {
        self.registry.erased_tenants(ids).await
    }

    /// Where the rows of tenant `id` may come from: the tenants it was split off from or received in a merge, theirs
    /// included (IDs only, no data). For a module that must know whether something recorded about a person in another tenant
    /// says anything about the rows here: since the split, the two are separate controllers of them.
    #[autoxide_macros::unstable_pub]
    pub async fn tenant_sources(&self, id: TenantId) -> Result<TenantSources, Error> {
        crate::tenancy::relocate::sources_of(self.registry.control(), id).await
    }

    /// The tenants related to tenant `id` by splits and merges that were erased or are suspended (IDs and a time, no data). For a
    /// module that found no row with some ID in any tenant and must know whether one may have gone with its tenant.
    #[autoxide_macros::unstable_pub]
    pub async fn tenant_relatives(&self, id: TenantId) -> Result<TenantRelatives, Error> {
        crate::tenancy::relocate::relatives_of(self.registry.control(), id).await
    }

    /// One page of the descendant tenants of tenant `id` (IDs and names only, no data), in tree order: each tenant
    /// right after its parent, the children of one parent by tenant id.
    #[autoxide_macros::unstable_pub]
    pub async fn tenant_descendants_page(
        &self,
        id: TenantId,
        page: &crate::pagination::PageRequest,
    ) -> Result<crate::pagination::Page<ChildTenant>, Error> {
        self.registry.tenant_descendants_page(id, page).await
    }
}

/// One database of the installation (the control database or a placement), from
/// [`TenantDirectory::every_database`]. It never hands out the database itself: only handles of `db` across its
/// tenants.
pub struct DatabaseSweep {
    placement: PlacementId,
    name: String,
    database: Database,
    module: &'static str,
    reason: CrossTenant,
}

impl std::fmt::Debug for DatabaseSweep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseSweep").field("name", &self.name).finish_non_exhaustive()
    }
}

impl DatabaseSweep {
    pub(crate) fn new(
        placement: PlacementId,
        name: String,
        database: Database,
        module: &'static str,
        reason: CrossTenant,
    ) -> Self {
        DatabaseSweep { placement, name, database, module, reason }
    }

    /// The placement of the database (`MAIN_PLACEMENT` for the control database).
    pub fn placement(&self) -> PlacementId {
        self.placement
    }

    /// The placement's name (`main` for the control database).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Handles that read and write tenant records of every tenant on this database, counted like
    /// [`ControlPlane::sweep_all_tenants`](crate::db::ControlPlane::sweep_all_tenants) under the reason given to
    /// [`TenantDirectory::every_database`].
    pub fn all_tenants(&self) -> crate::db::AllTenants<'_> {
        crate::db::AllTenants::counted(&self.database, self.module, &self.reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: CrossTenant = CrossTenant::new("notes.sweep", "Sweep old notes of every tenant.");

    #[test]
    fn ly_do_phai_mang_ten_module_co_cau_va_khong_trung() {
        assert!(reason_problems("notes", &[GOOD]).is_empty());
        let wrong = CrossTenant::new("other.sweep", "x");
        assert_eq!(reason_problems("notes", &[wrong]).len(), 1);
        let bare = CrossTenant::new("notes", "x");
        assert_eq!(reason_problems("notes", &[bare]).len(), 1);
        let upper = CrossTenant::new("notes.Sweep", "x");
        assert_eq!(reason_problems("notes", &[upper]).len(), 1);
        let silent = CrossTenant::new("notes.quiet", "  ");
        assert_eq!(reason_problems("notes", &[silent]).len(), 1);
        assert_eq!(reason_problems("notes", &[GOOD, GOOD]).len(), 1);
        // `notes_extra.x` không thuộc `notes` dù cùng tiền tố chữ.
        let prefix = CrossTenant::new("notes_extra.x", "x");
        assert_eq!(reason_problems("notes", &[prefix]).len(), 1);
    }

    #[tokio::test]
    async fn ly_do_chua_khai_bi_tu_choi_truoc_khi_cham_so() {
        let registry = DatabaseRegistry::single(Database::detached());
        let directory = TenantDirectory::new(registry, "notes", [GOOD], Default::default());
        let other = CrossTenant::new("notes.other", "Not declared.");
        let refused = directory.platform_tenant(&other).unwrap_err();
        // Lỗi nội bộ: câu trả cho client là câu chung, chi tiết (để sửa) nằm trong lỗi.
        assert_eq!(refused.code(), "internal_error");
        assert!(format!("{refused:?}").contains("does not declare"), "{refused:?}");
        // Lý do đã khai: được (sổ một khách trả khách mặc định, không chạm database).
        assert!(directory.platform_tenant(&GOOD).unwrap().is_platform());
        assert!(directory.every_database(&other).await.is_err());
        assert!(directory.tenant_homes(&other).await.is_err());
        let platform = directory.platform_tenant(&GOOD).unwrap();
        assert!(directory.sweep_database_of(&platform, &other).is_err());
        assert!(directory.sweep_database_of(&platform, &GOOD).is_ok());
        assert!(
            directory
                .open_other_tenant(TenantId::from_uuid(uuid::Uuid::nil()), &other)
                .await
                .is_err()
        );
    }

    // Sổ test dựng từ manifest: chỉ nhận lý do manifest khai; manifest khai sai (sẽ làm app không khởi động) thì không
    // nhận lý do nào.
    #[test]
    fn so_dung_tu_manifest_chi_nhan_ly_do_da_khai() {
        let registry = DatabaseRegistry::single(Database::detached());
        let manifest = crate::module::Manifest::new("notes", "").cross_tenant([GOOD]);
        let directory =
            TenantDirectory::declared_by(registry.clone(), &manifest, Default::default());
        assert!(directory.platform_tenant(&GOOD).is_ok());
        let other = CrossTenant::new("notes.other", "Not declared.");
        assert!(directory.platform_tenant(&other).is_err());
        let broken = crate::module::Manifest::new("notes", "").cross_tenant([GOOD, GOOD]);
        assert!(
            TenantDirectory::declared_by(registry, &broken, Default::default())
                .platform_tenant(&GOOD)
                .is_err()
        );
    }

    // Cửa đi qua sổ thật ở cả hai chế độ, trên cả hai database: mọi database là database điều khiển (`main`) khi chưa
    // có placement nào, khách nền tảng mở được, và `DatabaseSweep` chỉ trao handle của `db`.
    #[tokio::test]
    async fn moi_database_va_khach_nen_tang_qua_so_that() {
        use crate::config::{ConfigReader, ConfigSource};
        use crate::migration::{Migrator, ModuleMigrations};
        use autoxide_testkit::TestDatabase;

        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = crate::config::Config::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            let database = Database::connect(&config.database).await.unwrap();
            let migrations = crate::ops::builtin::migrations();
            Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
                .unwrap()
                .up(&database)
                .await
                .unwrap();
            for mode in [TenancyMode::Single, TenancyMode::Multi] {
                let tenancy = super::super::TenancyConfig { mode, ..Default::default() };
                let registry = crate::host::tenancy::registry(
                    database.clone(),
                    config.database.clone(),
                    tenancy,
                );
                let directory = TenantDirectory::new(registry, "notes", [GOOD], Default::default());
                assert_eq!(directory.tenancy_mode(), mode);
                let sweeps = directory.every_database(&GOOD).await.unwrap();
                let names: Vec<&str> = sweeps.iter().map(DatabaseSweep::name).collect();
                assert_eq!(names, ["main"], "{mode:?}");
                assert_eq!(sweeps[0].placement(), super::super::MAIN_PLACEMENT);
                let _handle = sweeps[0].all_tenants().read();
                let platform = directory.platform_tenant(&GOOD).unwrap();
                assert!(platform.is_platform());
                // Quét database của một khách đã mở: đúng database của khách đó.
                let sweep = directory.sweep_database_of(&platform, &GOOD).unwrap();
                assert!(std::ptr::eq(sweep.database, platform.database()));
                // Chế độ nhiều khách đọc `kernel_tenants` đủ cột (cần mọi migration của kernel): chỉ mở ở chế độ một
                // khách, nơi sổ trả thẳng khách mặc định.
                if mode == TenancyMode::Single {
                    let opened = directory.open_other_tenant(platform.id(), &GOOD).await.unwrap();
                    assert_eq!(opened.id(), platform.id());
                }
            }
        })
        .await
        .unwrap();
    }
}
