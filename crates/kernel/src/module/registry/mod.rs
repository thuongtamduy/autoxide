//! The module registry: takes the binary's module list, checks names, collects permissions, events,
//! translations, configuration and migrations, then starts each module in start order (`order.rs`). The contract
//! with modules (the `Module` trait, `StartContext`) is in `module.rs`.

mod contributed;
mod order;
mod read;
mod resource_events;
mod start;

use jiff::SignedDuration;
use std::fmt;
use std::sync::Arc;

use crate::access::PermissionCatalog;
use crate::config::{ConfigReader, Invalid};
use crate::database::Database;
use crate::event::EventCatalog;
use crate::i18n::Translations;
use crate::privacy::PersonalDataExport;

use super::started::Loaded;
use super::{Apis, Module, module_name_problems};

mod runtime;

/// An error while registering modules.
#[derive(Debug)]
pub struct ModuleError(String);

impl ModuleError {
    pub(super) fn new(message: String) -> Self {
        ModuleError(message)
    }

    /// The error content, without the `modules:` prefix.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "modules: {}", self.0)
    }
}

impl std::error::Error for ModuleError {}

/// The set of registered modules, in registration order.
pub struct Modules {
    // `Box<dyn Module>`: mỗi module là một kiểu khác nhau; `dyn` cho phép để chung
    // một danh sách và gọi qua trait.
    modules: Vec<Loaded>,
    permissions: PermissionCatalog,
    events: EventCatalog,
    translations: Translations,
    /// The bell that wakes the event dispatcher, shared by every `Outbox`.
    wake: Arc<tokio::sync::Notify>,
    /// The traits modules have published; available after [`start`](Self::start).
    apis: Apis,
    /// The personal-data parts modules register at startup.
    personal_data: PersonalDataExport,
    /// Every module's data processors (`dyn DataProcessors`), asked per tenant.
    processors: crate::privacy::DataProcessorRegistry,
    retention: crate::privacy::RetentionCatalog,
    /// The object kinds modules register at startup.
    resources: crate::resource::directory::ResourceDirectory,
    /// Lifecycle events modules declare (`Manifest::resource_events`), already checked.
    resource_events: Vec<crate::resource::companions::ResourceEvent>,
    /// The registry of installed modules (served by the `kernel` module); filled in at the end of
    /// [`start`](Self::start).
    catalog: crate::module_catalog::ModuleCatalog,
    /// Configuration for the UI of every module, filled in after `start`.
    client_configs: crate::ops::client_config::ClientConfigs,
    /// Per-user flags of the `kernel` module, served under `/api/v1/me`.
    user_flags: crate::user_flags::Handle,
    /// The root key configuration (filled by the `kernel` module at `configure`), for data upgrades.
    keys: crate::secret::KeyConfig,
    /// The seeder of initial data for new tenants of every module; filled in after every module has
    /// started.
    seeds: crate::tenancy::admin::Seeds,
    /// The per-node settings of every module.
    org_settings: crate::tenancy::OrgSettingCatalog,
    /// Per-tenant entitlements: the feature / quota registry and the handle to the provider.
    entitlements: crate::entitlement::EntitlementsHandle,
    /// Feature flags of every module (`Manifest::flags`): the catalog filled here, the service by the kernel module.
    flags: crate::ops::flags::FeatureFlags,
    /// Importers of every module (`Manifest::importers`) and the handlers modules register at start.
    imports: crate::ops::imports::ImportRegistry,
    /// Exporters of every module (`Manifest::exporters`) and the handlers modules register at start.
    exports: crate::ops::exports::ExportRegistry,
    /// What every module lets a content scanner read (`Manifest::content`), and the sources modules contribute.
    contents: crate::contracts::content::Contents,
    /// The DNS lookup for a tenant's custom domains: the one a module publishes (`dyn DnsTxtLookup`),
    /// otherwise the operating system's resolver; filled in after every module has started.
    dns: crate::tenancy::domains::DnsSlot,
    /// The organization tree a module publishes, filled in after every module has started.
    orgs: crate::tenancy::domains::OrgSlot,
    /// What the lifecycle of a tenant needs (modules, control-plane tables, migrations); filled in after every module
    /// has started.
    setup: crate::tenancy::setup::TenantSetup,
    /// Modules that have job / event tables, for the backlog metrics over REST; filled in after
    /// startup.
    backlog: crate::job::backlog::BacklogModules,
    /// The database registry; available after [`start`](Self::start).
    tenancy: Option<crate::tenancy::DatabaseRegistry>,
    /// The retention period of the sync change stream (`AUTOXIDE_SYNC_RETENTION_DAYS`).
    sync_keep: SignedDuration,
    /// How long a row stays in a module's trash (`AUTOXIDE_TRASH_RETENTION_DAYS`).
    trash_keep: crate::time::Duration,
    /// Modules present in the binary but not enabled by `AUTOXIDE_MODULES` (`Modules::select`).
    pub(super) inactive: Vec<super::InactiveModule>,
    /// The turned-off modules themselves (dormant mode): their declarations (tables, migrations,
    /// sealed columns) and [`Module::dormant`](super::Module::dormant).
    pub(super) dormant: Vec<Loaded>,
    /// The account-deletion handlers turned-off modules registered in `dormant`, filled at `start`.
    dormant_subscriptions: Vec<(&'static str, crate::event::Subscription)>,
    /// The retention jobs turned-off modules registered in `dormant`, filled at `start`.
    dormant_jobs: Vec<(&'static str, crate::job::JobRegistration)>,
    /// `(module enabled along, module that needs it)` (`Modules::select`).
    pub(super) implied: Vec<(&'static str, &'static str)>,
    /// The verbatim `AUTOXIDE_MODULES` the installer wrote, if any.
    pub(super) selection_text: Option<String>,
}

impl Modules {
    /// Checks names then accepts the modules. A bad name is the module author's error, reported immediately
    /// at startup.
    ///
    /// Two internal modules are always added at the head of the list: `kernel` (the program's shared
    /// tables, e.g. signing keys) and `antispam` (spam protection). Any module can `require` what
    /// they publish.
    pub fn new(modules: Vec<Box<dyn Module>>) -> Result<Self, ModuleError> {
        Self::build(modules.into_iter().map(Loaded::new).collect())
    }

    /// [`new`](Self::new) for modules already wrapped for the registry.
    pub(super) fn build(modules: Vec<Loaded>) -> Result<Self, ModuleError> {
        let mut problems = Vec::new();
        // `me`: tiền tố `/api/v1/me` của các endpoint "của tôi" do kernel phục vụ.
        for reserved in [crate::builtin::NAME, crate::antispam::module::NAME, crate::user_flags::ME]
        {
            if modules.iter().any(|module| module.name() == reserved) {
                problems.push(format!("module name `{reserved}` is reserved for the kernel"));
            }
        }
        let catalog = crate::module_catalog::ModuleCatalog::default();
        let client_configs = crate::ops::client_config::ClientConfigs::default();
        let user_flags = crate::user_flags::Handle::default();
        let keys = crate::secret::KeyConfig::default();
        let settings = crate::tenancy::settings::Catalog::default();
        let seeds = crate::tenancy::admin::Seeds::default();
        let dns = crate::tenancy::domains::DnsSlot::default();
        let orgs = crate::tenancy::domains::OrgSlot::default();
        let setup = crate::tenancy::setup::TenantSetup::default();
        let backlog = crate::job::backlog::BacklogModules::default();
        let mut all: Vec<Loaded> = vec![
            Loaded::new(Box::new(crate::builtin::KernelModule::new(
                catalog.clone(),
                client_configs.clone(),
                user_flags.clone(),
                keys.clone(),
                settings.clone(),
                crate::tenancy::Slots {
                    seeds: seeds.clone(),
                    dns: dns.clone(),
                    orgs: orgs.clone(),
                    setup: setup.clone(),
                },
                backlog.clone(),
            ))),
            Loaded::new(Box::new(crate::antispam::module::AntispamModule::default())),
        ];
        all.extend(modules);
        let modules = all;
        let names: Vec<&str> = modules.iter().map(|module| module.name()).collect();
        problems.extend(module_name_problems(&names));
        let declared =
            modules.iter().map(|module| (module.name(), module.manifest().permissions)).collect();
        let permissions = PermissionCatalog::new(declared).unwrap_or_else(|errors| {
            problems.extend(errors);
            PermissionCatalog::default()
        });
        // Luật tách nhiệm vụ: kiểm sau danh mục, vì cặp xung đột trỏ tới permission của module khác.
        let duties =
            modules.iter().map(|module| (module.name(), module.manifest().conflicts)).collect();
        let permissions = permissions.clone().with_duties(duties).unwrap_or_else(|errors| {
            problems.extend(errors);
            permissions
        });
        let declared =
            modules.iter().map(|module| (module.name(), module.manifest().events)).collect();
        let events = EventCatalog::new(declared).unwrap_or_else(|errors| {
            problems.extend(errors);
            EventCatalog::default()
        });
        // Event stream được phải trỏ tới permission có thật.
        for (module, event) in events.streamable() {
            if let Some(permission) = event.stream_permission()
                && !permissions.contains(permission.name())
            {
                problems.push(format!(
                    "event `{}` of module `{module}` is streamable with permission `{}`, which no \
                     module declares",
                    event.name(),
                    permission.name()
                ));
            }
        }
        let resource_events =
            resource_events::checked_resource_events(&modules, &events, &mut problems);
        let mut seen = Vec::new();
        let mut declared_settings = Vec::new();
        for module in &modules {
            let declared = module.manifest().tenant_settings;
            problems.extend(crate::tenancy::settings::declaration_problems(
                module.name(),
                &declared,
                &mut seen,
            ));
            declared_settings.extend(declared);
        }
        for module in &modules {
            problems.extend(crate::tenancy::directory::reason_problems(
                module.name(),
                &module.manifest().cross_tenant,
            ));
        }
        // Một khoá chỉ ở một phạm vi của hệ cài đặt: tên cấu hình cấp khách không trùng khoá
        // cài đặt theo cây.
        let tenant_names: Vec<&'static str> =
            declared_settings.iter().map(|setting| setting.name()).collect();
        settings.fill(declared_settings);
        let mut seen = tenant_names;
        let mut declared_org_settings = Vec::new();
        for module in &modules {
            let declared = module.manifest().org_settings;
            problems.extend(crate::tenancy::org_settings::declaration_problems(
                module.name(),
                &declared,
                &mut seen,
            ));
            problems.extend(crate::tenancy::org_settings::guard_problems(
                module.name(),
                &declared,
                &permissions,
            ));
            declared_org_settings.extend(declared);
        }
        let org_settings = crate::tenancy::OrgSettingCatalog::new(declared_org_settings);
        let declared =
            modules.iter().map(|module| (module.name(), module.manifest().limits)).collect();
        let (entitlement_catalog, entitlement_problems) =
            crate::entitlement::EntitlementCatalog::build(declared);
        problems.extend(entitlement_problems);
        let entitlements = crate::entitlement::EntitlementsHandle::new(entitlement_catalog);
        let declared =
            modules.iter().map(|module| (module.name(), module.manifest().flags)).collect();
        let (flag_catalog, flag_problems) = crate::ops::flags::FlagCatalog::build(declared);
        problems.extend(flag_problems);
        let flags = crate::ops::flags::FeatureFlags::default();
        flags.fill_catalog(flag_catalog);
        let declared =
            modules.iter().map(|module| (module.name(), module.manifest().importers)).collect();
        let (imports, import_problems) = crate::ops::imports::ImportRegistry::build(declared);
        problems.extend(import_problems);
        let declared =
            modules.iter().map(|module| (module.name(), module.manifest().exporters)).collect();
        let (exports, export_problems) = crate::ops::exports::ExportRegistry::build(declared);
        problems.extend(export_problems);
        let declared = modules.iter().map(|module| (module.name(), module.manifest().content));
        let (contents, content_problems) =
            crate::contracts::content::Contents::build(declared.collect(), &events, &permissions);
        problems.extend(content_problems);
        for module in &modules {
            let manifest = module.manifest();
            for deprecation in manifest.deprecations {
                problems.extend(deprecation.problems(module.name()));
            }
            for name in manifest.cors_request_headers.iter().chain(&manifest.cors_response_headers)
            {
                problems.extend(crate::http::cors_header_problem(module.name(), name));
            }
        }
        let declared =
            modules.iter().map(|module| (module.name(), module.manifest().translations)).collect();
        let error_docs: Vec<_> = modules
            .iter()
            .filter_map(|module| module.manifest().error_docs.map(|page| (module.name(), page)))
            .collect();
        let translations = Translations::new(declared)
            .and_then(|translations| translations.with_error_docs(error_docs))
            .unwrap_or_else(|errors| {
                problems.extend(errors);
                Translations::default()
            });
        problems.extend(crate::sync::module_problems(&modules, &permissions));
        // Bảng control-plane chỉ là bảng của chính module: không khai bảng của module khác để mở đường đọc
        // không lọc theo khách (chốt `global` của `db`). Bảng có `tenant_id` vẫn được là control-plane
        // (sổ thuê bao, tên miền của khách), nhưng record `global` trên nó bị `check_records` chặn.
        for module in &modules {
            for table in module.manifest().control_plane_tables {
                problems.extend(crate::db::control_plane_prefix_problem(module.name(), table));
            }
        }
        if problems.is_empty() {
            // Sổ bảng control-plane cho chốt lúc chạy của `db`: record `global` chỉ dùng được trên các bảng này.
            crate::db::register_control_plane(
                modules.iter().flat_map(|module| module.manifest().control_plane_tables),
            );
            // Sổ bảng cấp khách cho chốt chặn lúc chạy của handle theo khách.
            crate::db::register_tenant_tables(modules.iter().flat_map(|module| {
                module
                    .manifest()
                    .records
                    .into_iter()
                    .filter(|record| record.tenant)
                    .map(|record| record.table)
            }));
            Ok(Modules {
                modules,
                permissions,
                events,
                translations,
                wake: Arc::new(tokio::sync::Notify::new()),
                personal_data: PersonalDataExport::default(),
                processors: crate::privacy::DataProcessorRegistry::default(),
                retention: crate::privacy::RetentionCatalog::default(),
                resources: crate::resource::directory::ResourceDirectory::default(),
                resource_events,
                apis: Apis::default(),
                catalog,
                client_configs,
                user_flags,
                keys,
                seeds,
                org_settings,
                entitlements,
                flags,
                imports,
                exports,
                contents,
                dns,
                orgs,
                setup,
                backlog,
                tenancy: None,
                sync_keep: SignedDuration::from_hours(24 * 30),
                trash_keep: crate::time::Duration::from_days(
                    crate::db::trash::DEFAULT_RETENTION_DAYS,
                ),
                inactive: Vec::new(),
                dormant: Vec::new(),
                dormant_subscriptions: Vec::new(),
                dormant_jobs: Vec::new(),
                implied: Vec::new(),
                selection_text: None,
            })
        } else {
            Err(ModuleError(problems.join("; ")))
        }
    }

    /// The names of the modules, in registration order.
    pub fn names(&self) -> Vec<&'static str> {
        self.modules.iter().map(|module| module.name()).collect()
    }

    /// The number of periodic schedules (`Manifest::schedules`) of each module, in registration order - for
    /// tests and tools to compare against the number of schedules actually declared instead of a
    /// hand-written constant.
    pub fn schedule_counts(&self) -> Vec<(&'static str, usize)> {
        self.modules
            .iter()
            .map(|module| (module.name(), module.manifest().schedules.len()))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        // Hai module nội bộ `kernel` và `antispam` luôn có, không tính.
        self.modules.len() <= 2
    }

    /// Lets each module read its configuration. A failing module does not stop other modules from reading -
    /// so every error is reported at once.
    pub fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        let mut result = crate::sync::read_retention(reader).map(|keep| self.sync_keep = keep);
        if let Ok(keep) = crate::db::trash::read_retention(reader) {
            self.trash_keep = keep;
        } else {
            result = Err(Invalid);
        }
        for module in &mut self.modules {
            if module.module_mut().configure(reader).is_err() {
                result = Err(Invalid);
            }
        }
        // Module đang tắt (chế độ "nghỉ") cũng đọc cấu hình của nó — vd `files` cần biết kho để xoá nội dung file
        // khi tài khoản bị xoá. Đọc ở reader riêng: cấu hình sai của module tắt chỉ là cảnh báo, không chặn khởi
        // động; phần "nghỉ" của nó tự xử lý khi thiếu cấu hình.
        for module in &mut self.dormant {
            let mut side = reader.sibling();
            if module.module_mut().configure(&mut side).is_err() {
                let problems: Vec<String> =
                    side.problems().iter().map(ToString::to_string).collect();
                tracing::warn!(
                    module = module.name(),
                    problems = %problems.join("; "),
                    "a turned-off module cannot read its configuration; its dormant part may not run"
                );
            }
        }
        result
    }

    /// Checks the records every module declares (`Manifest::records`) against the live schema of `database`
    /// (migrations applied), and that the control-plane tables of turned-off modules are their own. Call it after the migrations and before serving; a mismatch is an error listing
    /// every problem.
    pub async fn check_records(&self, database: &Database) -> Result<(), ModuleError> {
        // Sổ bảng cấp khách của chốt chặn lúc chạy, từ schema thật.
        crate::db::register_live_tenant_tables(database).await.map_err(ModuleError)?;
        // Sổ bảng job / event đã có cột `traceparent`: chỉ những bảng đó mang trace từ request sang lần chạy.
        crate::telemetry::register_live_trace_tables(database).await.map_err(ModuleError)?;
        // Sổ bảng event đã có cột nguồn request (`h0002`) và cột "qua MCP" (`h0004`): chỉ những bảng đó ghi / đọc chúng.
        crate::event::origin::register_live_columns(database).await.map_err(ModuleError)?;
        // Sổ bảng job đã có cột `hidden` (`h0003`): chỉ những bảng đó ghi / lọc job ẩn khỏi nhân sự của khách.
        crate::job::migration::register_live_hidden_tables(database).await.map_err(ModuleError)?;
        let mut problems = Vec::new();
        // Module đang tắt không qua bước dựng `Modules`: kiểm tiền tố bảng control-plane của nó ở đây.
        for module in &self.dormant {
            for table in module.manifest().control_plane_tables {
                problems.extend(crate::db::control_plane_prefix_problem(module.name(), table));
            }
        }
        for module in &self.modules {
            let records = module.manifest().records;
            if records.is_empty() {
                continue;
            }
            problems.extend(
                crate::db::record_problems(
                    database,
                    module.name(),
                    &records,
                    &module.manifest().control_plane_tables,
                )
                .await
                .map_err(ModuleError)?,
            );
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(ModuleError(format!(
                "records do not match the database schema: {}",
                problems.join("; ")
            )))
        }
    }

    /// Uses `lookup` instead of the operating system's DNS resolver when verifying a tenant's custom
    /// domains. Call before [`start`](Self::start) (the testkit uses a fake, with no real DNS queries);
    /// later calls and any one a module publishes afterwards are ignored.
    #[cfg(feature = "unstable")]
    pub fn use_dns(&self, lookup: Arc<dyn crate::tenancy::DnsTxtLookup>) {
        self.dns.fill(Some(lookup));
    }

    /// The limits per tenant, as modules reserve and count against them.
    pub fn entitlements(&self) -> crate::entitlement::EntitlementsHandle {
        self.entitlements.clone()
    }

    /// What the modules declare as content, as a scanner gets it (`context.kernel::<Contents>()`).
    #[autoxide_macros::unstable_pub]
    pub fn contents(&self) -> crate::contracts::content::Contents {
        self.contents.clone()
    }

    /// The database registry used at startup; `None` before [`start`](Self::start).
    pub fn tenancy(&self) -> Option<crate::tenancy::DatabaseRegistry> {
        self.tenancy.clone()
    }

    /// Every sealed column the modules declare ([`Manifest::sealed`](super::Manifest::sealed), the kernel's and the
    /// turned-off modules' included): what `autoxide secrets reseal` encrypts again. Call after
    /// [`start`](Self::start).
    pub fn sealed_columns(&self) -> Result<Vec<crate::secret::SealedColumn>, ModuleError> {
        self.setup.sealed().map(<[_]>::to_vec).map_err(|error| ModuleError(error.message()))
    }

    /// The database registry, available after [`start`](Self::start).
    fn started(&self) -> Result<crate::tenancy::DatabaseRegistry, ModuleError> {
        self.tenancy.clone().ok_or_else(|| {
            ModuleError("start the modules (`Modules::start`) before building the worker".into())
        })
    }

    /// The trait `T` a module published at startup, if any. Used in the binary to fetch the traits the core
    /// needs (e.g. `dyn Authenticator`). Call after [`start`](Self::start).
    pub fn api<T>(&self) -> Option<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.apis.get()
    }

    /// The retention registry of every module (complete after `start`).
    pub fn retention(&self) -> crate::privacy::RetentionCatalog {
        self.retention.clone()
    }

    /// The registry of personal data the modules registered at [`start`](Self::start).
    pub fn personal_data(&self) -> PersonalDataExport {
        self.personal_data.clone()
    }

    /// The object registry the modules registered (call after [`start`](Self::start)).
    pub fn resources(&self) -> crate::resource::directory::ResourceDirectory {
        self.resources.clone()
    }

    /// Every permission of the registered modules.
    pub fn permissions(&self) -> &PermissionCatalog {
        &self.permissions
    }
}

// Bỏ sổ module thì giải phóng mọi service của module, và cùng chúng sổ khách và database.
//
// Các "sổ chung" của kernel (tài nguyên, dữ liệu cá nhân, …) được trao cho module lúc `start` và module cũng góp service của mình vào đó:
// service giữ sổ, sổ giữ service — một vòng `Arc` không bao giờ về 0. Sổ module là chủ thật của mọi service, nên khi
// nó bị bỏ thì dọn phần module góp vào các sổ chung, cắt vòng; sổ đã dọn thì từ chối (`shutting_down`), không trả lời như
// chưa ai góp gì (`module/release.rs`). Sổ mới thì thêm vào đây. Ô trỏ tới trait module công bố (`provide`) thì giữ
// `Weak` (`WeakSlot`), không cần dọn: `apis` ở đây giữ bản mạnh.
//
// `Drop`: Rust gọi `drop` khi giá trị ra khỏi scope (như `finally`), trước khi giải phóng từng trường.
impl Drop for Modules {
    fn drop(&mut self) {
        self.resources.release();
        self.personal_data.release();
        self.processors.release();
        self.imports.release();
        self.exports.release();
        self.contents.release();
        // Cài đặt (bộ kiểm, luật chéo, kho theo cây): hệ cài đặt do module `kernel` công bố, chưa khởi động thì chưa có.
        if let Some(settings) = self.apis.get::<crate::tenancy::SettingSystem>() {
            settings.release();
        }
        self.entitlements.catalog().release();
        self.seeds.release();
        self.setup.release();
        self.dns.release();
        self.catalog.release();
        if let Some(registry) = &self.tenancy {
            registry.release_storage();
        }
    }
}

impl fmt::Debug for Modules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Modules").field(&self.names()).finish()
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::config::{ConfigSource, Setting};

    const LIMIT: Setting = Setting::new("AUTOXIDE_NOTES_LIMIT", "Limit.").with_default("10");
    const KEY: Setting = Setting::new("AUTOXIDE_TAGS_KEY", "Key.");

    /// A module that declares nothing but its name: uses every default implementation of the contract.
    struct Bare(&'static str);

    impl Module for Bare {
        fn manifest(&self) -> crate::module::Manifest {
            crate::module::Manifest::new(self.0, "")
        }
    }

    /// A module that reads a variable that has a default.
    #[derive(Default)]
    struct Notes {
        limit: u32,
    }

    impl Module for Notes {
        fn manifest(&self) -> crate::module::Manifest {
            crate::module::Manifest::new("notes", "")
        }

        fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
            self.limit = reader.get(&LIMIT)?;
            Ok(())
        }
    }

    /// A module that owns object `shop.item` and declares a lifecycle event.
    struct Shop(Vec<crate::resource::companions::ResourceEvent>);

    impl Module for Shop {
        fn manifest(&self) -> crate::module::Manifest {
            crate::module::Manifest::new("shop", "")
                .events([crate::event::EventInfo::new("shop.item_deleted", "An item was deleted.")])
                .resource_events(self.0.clone())
        }
    }

    #[test]
    fn event_vong_doi_duoc_kiem_luc_khoi_dong() {
        use crate::resource::companions::{ResourceChange, ResourceEvent};
        let good = ResourceEvent::new("shop.item_deleted", "shop.item", ResourceChange::Removed);
        let modules = Modules::new(vec![Box::new(Shop(vec![good]))]).unwrap();
        assert_eq!(modules.resource_events, [good]);
        for bad in [
            ResourceEvent::new("shop.item_gone", "shop.item", ResourceChange::Removed),
            ResourceEvent::new("shop.item_deleted", "media.item", ResourceChange::Removed),
        ] {
            let error = Modules::new(vec![Box::new(Shop(vec![bad]))]).unwrap_err();
            assert!(error.to_string().contains("lifecycle event"), "{error}");
        }
        let error = Modules::new(vec![Box::new(Shop(vec![good, good]))]).unwrap_err();
        assert!(error.to_string().contains("declared twice"), "{error}");
    }

    /// A module that reads a required variable.
    struct Tags;

    impl Module for Tags {
        fn manifest(&self) -> crate::module::Manifest {
            crate::module::Manifest::new("tags", "")
        }

        fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
            reader.get::<String>(&KEY).map(|_| ())
        }
    }

    fn bare(names: &[&'static str]) -> Vec<Box<dyn Module>> {
        names.iter().map(|name| Box::new(Bare(name)) as Box<dyn Module>).collect()
    }

    fn error(names: &[&'static str]) -> String {
        Modules::new(bare(names)).unwrap_err().to_string()
    }

    #[test]
    fn giu_thu_tu_dang_ky() {
        let modules = Modules::new(bare(&["notes", "auth", "tags"])).unwrap();
        assert_eq!(modules.names(), ["kernel", "antispam", "notes", "auth", "tags"]);
        assert!(!modules.is_empty());
        assert_eq!(
            format!("{modules:?}"),
            r#"Modules(["kernel", "antispam", "notes", "auth", "tags"])"#
        );
        assert!(Modules::new(Vec::new()).unwrap().is_empty());
    }

    #[test]
    fn ten_module_sai_dang_bi_tu_choi() {
        for name in ["", "Auth", "1auth", "auth-keys", "auth_", "au th"] {
            let message = error(&[name]);
            assert!(message.contains("must be lowercase letters, digits and `_`"), "{message}");
        }
    }

    #[test]
    fn ten_danh_rieng_cua_database_bi_tu_choi() {
        for name in ["sqlite", "pg"] {
            assert!(error(&[name]).contains("is reserved"), "{name}");
        }
        // Chỉ đúng hai tên đó; tên chứa chúng thì không sao.
        assert!(Modules::new(bare(&["pgqueue", "sqlitex"])).is_ok());
    }

    #[test]
    fn dang_ky_trung_hoac_ten_long_nhau_bi_tu_choi() {
        assert!(error(&["auth", "auth"]).contains("module `auth` is registered twice"));
        assert!(error(&["auth", "auth_keys"]).contains("`auth` and `auth_keys` are ambiguous"));
        // `auth` và `authz`: tiền tố bảng là `auth_` và `authz_`, không đụng nhau.
        assert!(Modules::new(bare(&["auth", "authz"])).is_ok());
    }

    #[test]
    fn moi_loi_ten_duoc_bao_cung_luc() {
        let message = error(&["Auth", "notes", "notes"]);
        assert!(message.starts_with("modules: "), "{message}");
        assert!(message.contains("`Auth`") && message.contains("registered twice"), "{message}");
    }

    #[test]
    fn tung_module_doc_cau_hinh_cua_minh() {
        let source = ConfigSource::from_pairs([("AUTOXIDE_NOTES_LIMIT", "25")]);
        let mut reader = ConfigReader::new(&source);
        let mut notes = Notes::default();

        assert_eq!(notes.configure(&mut reader), Ok(()));

        assert_eq!(notes.limit, 25);
    }

    #[test]
    fn loi_cau_hinh_cua_moi_module_duoc_gom_chung() {
        // `notes` nhận giá trị sai, `tags` thiếu biến bắt buộc: cả hai phải có mặt
        // trong cùng một thông báo, dù `notes` đứng trước và đã hỏng.
        let source = ConfigSource::from_pairs([("AUTOXIDE_NOTES_LIMIT", "many")]);
        let mut reader = ConfigReader::new(&source);
        let mut modules =
            Modules::new(vec![Box::new(Notes::default()), Box::new(Tags), Box::new(Bare("auth"))])
                .unwrap();

        let configured = modules.configure(&mut reader);

        assert_eq!(configured, Err(Invalid));
        let message = reader.finish(configured).unwrap_err().to_string();
        assert!(message.contains("invalid configuration (2 problems):"), "{message}");
        assert!(message.contains("AUTOXIDE_NOTES_LIMIT:"), "{message}");
        assert!(message.contains("AUTOXIDE_TAGS_KEY: is required but not set"), "{message}");
    }

    /// `multi` mode or production (an `https://` public URL) without `AUTOXIDE_SECRET_KEY` set: a configuration
    /// error that says plainly what to do; a development server does not require it.
    #[test]
    fn che_do_multi_bat_buoc_khoa_goc() {
        let check = |pairs: &[(&str, &str)]| {
            let source = ConfigSource::from_pairs(pairs.iter().copied());
            let mut reader = ConfigReader::new(&source);
            let kernel = crate::config::Config::read(&mut reader);
            let mut modules = Modules::new(bare(&["auth"])).unwrap();
            let configured = modules.configure(&mut reader).and(kernel.map(|_| ()));
            reader.finish(configured).map(|_| ()).map_err(|error| error.to_string())
        };
        let error = check(&[("AUTOXIDE_TENANCY_MODE", "multi")]).unwrap_err();
        assert!(error.contains("AUTOXIDE_SECRET_KEY: is required when"), "{error}");
        let key = "k".repeat(40);
        check(&[("AUTOXIDE_TENANCY_MODE", "multi"), ("AUTOXIDE_SECRET_KEY", key.as_str())])
            .unwrap();
        check(&[]).unwrap();
        // Production (URL công khai `https://`) cũng bắt buộc; máy phát triển (`http://`, không đặt URL) thì không.
        let https = ("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com");
        let error = check(&[https]).unwrap_err();
        assert!(error.contains("AUTOXIDE_SECRET_KEY: is required in production"), "{error}");
        assert!(error.contains("openssl rand -base64 48"), "{error}");
        check(&[https, ("AUTOXIDE_SECRET_KEY", key.as_str())]).unwrap();
        check(&[("AUTOXIDE_HTTP_PUBLIC_URL", "http://localhost:8080")]).unwrap();
        // Lược đồ URL không phân biệt hoa thường: `HTTPS://` cũng là production.
        let upper = check(&[("AUTOXIDE_HTTP_PUBLIC_URL", "HTTPS://api.example.com")]).unwrap_err();
        assert!(upper.contains("AUTOXIDE_SECRET_KEY: is required in production"), "{upper}");
    }

    #[test]
    fn module_khong_khai_gi_thi_khong_co_migration_va_cau_hinh() {
        // Biến của các module nội bộ (`kernel`, `antispam`…) đổi theo kernel; so với một bộ module
        // KHÔNG có module người dùng nào thay vì giữ danh sách tên viết tay: module `auth` rỗng
        // không được thêm biến nào.
        let names_with = |modules: &[&'static str]| {
            let source = ConfigSource::default();
            let mut reader = ConfigReader::new(&source);
            let mut registry = Modules::new(bare(modules)).unwrap();
            assert_eq!(registry.configure(&mut reader), Ok(()));
            let names: Vec<&str> = reader.values().iter().map(|value| value.setting.name).collect();
            (registry, names.into_iter().map(str::to_owned).collect::<Vec<String>>())
        };
        let (_, baseline) = names_with(&[]);
        let (modules, names) = names_with(&["auth"]);
        assert_eq!(names, baseline, "a module that declares nothing must not add settings");
        assert!(modules.migrator().is_ok());
    }
}
