//! The start-time half of the module contract: what a module built with a
//! [`Manifest`](super::Manifest) registers on [`StartContext`] in `start` (routes, MCP tools, subscriptions, jobs…),
//! and [`StartContext::kernel`], the one way to get a handle of the kernel.

// Cài đặt: module đăng ký trong `start` vào `Registered` của `StartContext`; sau `start`, registry giữ nó trong
// [`Loaded`] cạnh module, và kernel đọc thẳng từ đó (cùng `Loaded::manifest` cho phần khai báo tĩnh).

use crate::error::Error;
use crate::event::Subscription;
use crate::job::JobRegistration;

use super::{ClientSection, Manifest, Module, StartContext};

/// What a module built with a manifest registered in `start`.
#[derive(Clone, Default)]
pub(crate) struct Registered {
    pub(crate) subscriptions: Vec<Subscription>,
    pub(crate) routes: Option<crate::http::Routes>,
    pub(crate) tools: Vec<crate::mcp::Tool>,
    pub(crate) jobs: Vec<JobRegistration>,
    pub(crate) tasks: Vec<crate::task::Task>,
    pub(crate) checks: Vec<crate::doctor::Check>,
    pub(crate) prompts: Vec<crate::mcp::Prompt>,
    pub(crate) mcp_resources: Vec<crate::mcp::McpResource>,
    pub(crate) client_config: Option<ClientSection>,
    /// What a module still on the old functions answered through them (empty for a module with a manifest).
    pub(crate) legacy: Legacy,
}

/// A registration step that runs once the file storage is known, after every module has started.
pub(crate) type Later = Box<dyn FnOnce(&mut Registered) + Send + Sync>;

/// The old start-time answers that have no place in [`Registered`] (gone with the old functions).
#[derive(Clone, Default)]
pub(crate) struct Legacy {
    pub(crate) routes: Option<utoipa_axum::router::OpenApiRouter>,
    /// The error `Module::client_config` returned (the section is then left out).
    pub(crate) client_config_error: Option<String>,
    pub(crate) seed_tenant: Option<std::sync::Arc<dyn crate::tenancy::TenantSeed>>,
    pub(crate) sample_data: Option<std::sync::Arc<dyn crate::tenancy::TenantSeed>>,
    pub(crate) sandbox_copy: Option<std::sync::Arc<dyn crate::tenancy::sandbox::SandboxCopy>>,
}

impl StartContext<'_> {
    // Một khái niệm một đường: module còn khai bằng hàm cũ của `Module` thì không được đăng ký kiểu mới (kernel
    // sẽ không đọc chỗ đó), báo lỗi rõ thay vì lặng lẽ bỏ qua.
    fn registered(&mut self, what: &str) -> Result<&mut Registered, Error> {
        if !self.declared {
            return Err(Error::internal(format!(
                "module `{}` registers {what} in `start` but does not implement `Module::manifest`: a module \
                 declares itself either with a manifest (and registers in `start`) or with the old `Module` \
                 functions, not both",
                self.module
            )));
        }
        Ok(&mut self.registered)
    }

    /// Subscribes the module to an event (of any module, including itself); the handler must accept the same
    /// event twice.
    pub fn subscribe(&mut self, subscription: Subscription) -> Result<(), Error> {
        self.registered("a subscription (`StartContext::subscribe`)")?
            .subscriptions
            .push(subscription);
        Ok(())
    }

    /// The module's REST endpoints (functions with `#[endpoint]`, listed in [`routes!`](crate::routes)), mounted
    /// under `/api/v1/<module name>`: `/` and `/{id}` of module `notes` become `/api/v1/notes` and
    /// `/api/v1/notes/{id}`. Usually called once; a second call adds to the first, and is an error when a route
    /// (path and method, a path the router cannot hold next to an earlier one) or a webhook name collides.
    pub fn routes(&mut self, routes: crate::http::Routes) -> Result<(), Error> {
        let module = self.module;
        let registered = self.registered("routes (`StartContext::routes`)")?;
        let merged = match registered.routes.take() {
            Some(earlier) => {
                // axum dừng tiến trình khi gộp hai route trùng: báo lỗi khởi động rõ ràng thay vì để panic.
                let collisions =
                    crate::http::route_collisions(earlier.as_router(), routes.as_router());
                if !collisions.is_empty() {
                    registered.routes = Some(earlier);
                    return Err(Error::internal(format!(
                        "routes of module `{module}` collide: {}; keep one route per path and method, one \
                         webhook per name",
                        collisions.join(", ")
                    )));
                }
                earlier.merge(routes)
            }
            None => routes,
        };
        registered.routes = Some(merged);
        Ok(())
    }

    /// The module's MCP tools. Names are declared short (`create_note`); the kernel adds `<module>.`.
    pub fn tools(
        &mut self,
        tools: impl IntoIterator<Item = crate::mcp::Tool>,
    ) -> Result<(), Error> {
        self.registered("MCP tools (`StartContext::tools`)")?.tools.extend(tools);
        Ok(())
    }

    /// A runner for one of the module's job kinds (`<module>.<action>`). With jobs the module adds
    /// `job::jobs_migration` to its migrations.
    pub fn job(&mut self, job: JobRegistration) -> Result<(), Error> {
        self.registered("a job (`StartContext::job`)")?.jobs.push(job);
        Ok(())
    }

    /// An admin command for `autoxide task`, declared short; the kernel adds `<module>.`.
    pub fn task(&mut self, task: crate::task::Task) -> Result<(), Error> {
        self.registered("a task (`StartContext::task`)")?.tasks.push(task);
        Ok(())
    }

    /// An installation check for `autoxide doctor`, declared short; the kernel adds `<module>.`. A check
    /// is read-only, or cleans up whatever it wrote as a probe.
    pub fn check(&mut self, check: crate::doctor::Check) -> Result<(), Error> {
        self.registered("a doctor check (`StartContext::check`)")?.checks.push(check);
        Ok(())
    }

    /// An MCP prompt template (step 40 P2), declared short; the kernel adds `<module>.`.
    pub fn prompt(&mut self, prompt: crate::mcp::Prompt) -> Result<(), Error> {
        self.registered("an MCP prompt (`StartContext::prompt`)")?.prompts.push(prompt);
        Ok(())
    }

    /// A read-only MCP resource (step 40 P2); the kernel serves it at `autoxide://<module>/<path>`.
    pub fn mcp_resource(&mut self, resource: crate::mcp::McpResource) -> Result<(), Error> {
        self.registered("an MCP resource (`StartContext::mcp_resource`)")?
            .mcp_resources
            .push(resource);
        Ok(())
    }

    /// Non-secret configuration the UI needs, served without sign-in at `GET /api/v1/kernel/client-config` under
    /// the module name: only values anyone may see.
    pub fn client_config(&mut self, section: ClientSection) -> Result<(), Error> {
        let registered = self.registered("client configuration (`StartContext::client_config`)")?;
        if registered.client_config.replace(section).is_some() {
            return Err(Error::internal("client configuration registered twice".to_owned()));
        }
        Ok(())
    }

    /// Runs `step` on what this module registered once every module has started and the file storage is known (the
    /// files module publishes it at its own start), with the client configuration of every module collected: for
    /// the kernel's own routes, tools and jobs that depend on those.
    pub(crate) fn when_storage_known(
        &mut self,
        step: impl FnOnce(&mut Registered) + Send + Sync + 'static,
    ) {
        self.later.push(Box::new(step));
    }

    /// A handle of the kernel for this module: `context.kernel::<Outbox>()?`, `context.kernel::<SyncLog>()?`,
    /// `context.kernel::<EntitlementsHandle>()?`… (the types that implement [`KernelHandle`]).
    pub fn kernel<H: KernelHandle>(&self) -> Result<H, Error> {
        H::from_context(self)
    }
}

mod sealed {
    pub trait Sealed {}
}

/// A handle the kernel hands to a module at start through [`StartContext::kernel`]. Sealed: only the kernel's
/// own handles implement it.
//
// `Sealed`: trait riêng tư làm "khoá" — crate ngoài không cài được `KernelHandle`, nên thêm hàm vào nó sau này
// không phá vỡ ai.
pub trait KernelHandle: Sized + sealed::Sealed {
    #[doc(hidden)]
    fn from_context(context: &StartContext<'_>) -> Result<Self, Error>;
}

// Mỗi handle một dòng: kiểu, và cách lấy từ `StartContext` (đúng getter cũ, để hai đường trả cùng một thứ).
macro_rules! kernel_handles {
    ($($handle:ty => |$context:ident| $get:expr;)+) => {$(
        impl sealed::Sealed for $handle {}
        impl KernelHandle for $handle {
            fn from_context($context: &StartContext<'_>) -> Result<Self, Error> {
                $get
            }
        }
    )+};
}

kernel_handles! {
    crate::event::Outbox => |context| context.outbox();
    crate::job::JobQueue => |context| Ok(context.jobs());
    crate::sync::SyncLog => |context| Ok(context.sync_log());
    crate::db::ControlPlane => |context| Ok(context.control_plane());
    crate::tenancy::DatabaseRegistry => |context| Ok(context.tenancy());
    crate::tenancy::OrgSettingCatalog => |context| Ok(context.org_settings());
    crate::entitlement::EntitlementsHandle => |context| Ok(context.entitlements());
    crate::privacy::PersonalDataExport => |context| Ok(context.personal_data_export());
    crate::privacy::RetentionCatalog => |context| Ok(context.retention_catalog());
    crate::resource::ResourceDirectory => |context| Ok(context.resources());
    crate::access::PostingVerification => |context| Ok(context.posting_verification());
    crate::ops::suggest::SuggestSources => |context| Ok(context.suggest_sources());
    crate::ops::summary::SummaryMetrics => |context| Ok(context.summary_metrics());
    crate::ops::reasons::ReasonCodes => |context| Ok(context.reason_codes());
    crate::ops::custom_fields::CustomFields => |context| Ok(context.custom_fields());
    crate::ops::texts::TextOverrides => |context| Ok(context.text_overrides());
    crate::ops::connections::ConnectionStatus => |context| Ok(context.connection_status());
    crate::blocks::Blocks => |context| Ok(context.blocks());
    crate::analytics::AnalyticsCatalog => |context| Ok(context.analytics_catalog());
    crate::automation::AutomationDirectory => |context| Ok(context.automation_directory());
    crate::tenancy::distribution::Distributor => |context| Ok(context.distributor());
}

/// A module in the registry: the module itself, its name, and what it registered on [`StartContext`] in `start`.
/// The kernel reads the module's declarations through [`manifest`](Self::manifest) and its start-time registrations
/// through [`registered`](Self::registered) - never through the module's other functions.
pub(crate) struct Loaded {
    name: &'static str,
    module: Box<dyn Module>,
    registered: Registered,
    later: Vec<Later>,
}

impl Loaded {
    pub(crate) fn new(module: Box<dyn Module>) -> Self {
        let name = manifest_of(module.as_ref()).name;
        Loaded { name, module, registered: Registered::default(), later: Vec::new() }
    }

    /// The module name (from the manifest, read once: it never changes).
    pub(crate) fn name(&self) -> &'static str {
        self.name
    }

    /// Everything the module declares. Read anew on every call, like the module answers it: part of it may come
    /// from the module's configuration (retention periods, body limits…).
    pub(crate) fn manifest(&self) -> Manifest {
        manifest_of(self.module.as_ref())
    }

    /// The module's migrations, in order.
    pub(crate) fn migrations(&self) -> Vec<Box<dyn crate::migration::MigrationTrait>> {
        let manifest = self.module.manifest();
        if manifest.declared {
            manifest.migrations.map(|build| build()).unwrap_or_default()
        } else {
            self.module.migrations()
        }
    }

    /// The module's data upgrades, in order.
    pub(crate) fn upgrades(&self) -> Vec<Box<dyn crate::migration::DataUpgrade>> {
        let manifest = self.module.manifest();
        if manifest.declared {
            manifest.upgrades.map(|build| build()).unwrap_or_default()
        } else {
            self.module.upgrades()
        }
    }

    /// What the module registered in `start` (empty before `start`, and for a turned-off module). A module still
    /// on the old functions registers nothing in `start` (see `StartContext::registered`): its old start-time
    /// functions are asked instead, on every call, as before - their answers may change after its `start` (the
    /// kernel module's export routes appear once the file storage is known).
    pub(crate) fn registered(&self) -> Registered {
        if self.module.manifest().declared {
            self.registered.clone()
        } else {
            legacy_registered(self.module.as_ref())
        }
    }

    pub(crate) fn module(&self) -> &dyn Module {
        self.module.as_ref()
    }

    pub(crate) fn module_mut(&mut self) -> &mut dyn Module {
        self.module.as_mut()
    }

    /// Keeps what the module registered in its `start`. A module with a manifest that still implements old
    /// start-time functions is an error.
    pub(crate) fn started(
        &mut self,
        registered: Registered,
        later: Vec<Later>,
    ) -> Result<(), String> {
        if !self.module.manifest().declared {
            return Ok(());
        }
        // Kernel chỉ đọc thứ đăng ký trong `start`: module còn cài hàm cũ "gọi sau start" thì phần đó sẽ mất im
        // lặng — báo lỗi khởi động thay vì bỏ qua.
        let old = runtime_overrides(self.module.as_ref());
        if !old.is_empty() {
            return Err(mixed_message(self.name, &old));
        }
        self.registered = registered;
        self.later = later;
        Ok(())
    }

    /// Runs the registration steps that waited for the file storage (see `StartContext::when_storage_known`).
    pub(crate) fn run_later(&mut self) {
        for step in std::mem::take(&mut self.later) {
            step(&mut self.registered);
        }
    }
}

// Đường cũ (gỡ khi mọi module trong kernel và test đã khai bằng manifest): hai hàm dưới là chỗ DUY NHẤT kernel còn
// gọi hàm khai báo cũ của `Module`.

/// The manifest of `module`: its own, or - for a module still on the old functions - one assembled from them.
pub(crate) fn manifest_of(module: &dyn Module) -> Manifest {
    let manifest = module.manifest();
    if manifest.declared {
        return manifest;
    }
    Manifest {
        name: module.name(),
        description: module.description(),
        declared: false,
        stability: module.stability(),
        essential: module.essential(),
        always_enabled: module.always_enabled(),
        depends_on: module.depends_on(),
        // Không dựng được con trỏ hàm từ `&dyn Module`: migration đọc qua `Loaded::migrations` / `upgrades`.
        migrations: None,
        upgrades: None,
        records: module.records(),
        tenant_settings: module.tenant_settings(),
        org_settings: module.org_settings(),
        retained_tables: module.retained_tables(),
        retention: module.retention(),
        control_plane_tables: module.control_plane_tables(),
        features: module.features(),
        limits: module.limits(),
        permissions: module.permissions(),
        events: module.events(),
        resource_events: module.resource_events(),
        schedules: module.schedules(),
        deprecations: module.deprecations(),
        body_limits: module.body_limits(),
        translations: module.translations(),
        navigation: module.navigation(),
        reason_lists: module.reason_lists(),
        overridable_texts: module.overridable_texts(),
        relocation: module.relocation(),
        unstable: super::UnstableManifest {
            custom_field_targets: module.custom_field_targets(),
            facts: module.facts(),
            analytics_events: module.analytics_events(),
            funnels: module.funnels(),
            automation_templates: module.automation_templates(),
            promotable: module.promotable(),
            sync_resources: module.sync_resources(),
            blocks: module.blocks(),
        },
    }
}

/// What a module still on the old functions answers through its start-time functions.
fn legacy_registered(module: &dyn Module) -> Registered {
    let (client_config, client_config_error) = match module.client_config() {
        Ok(section) => (section, None),
        Err(error) => (None, Some(error.to_string())),
    };
    Registered {
        subscriptions: module.subscriptions(),
        routes: Some(module.endpoints()),
        tools: module.tools(),
        jobs: module.jobs(),
        tasks: module.tasks(),
        checks: module.checks(),
        prompts: module.prompts(),
        mcp_resources: module.mcp_resources(),
        client_config,
        legacy: Legacy {
            routes: Some(module.routes()),
            client_config_error,
            seed_tenant: module.seed_tenant(),
            sample_data: module.sample_data(),
            sandbox_copy: module.sandbox_copy(),
        },
    }
}

/// The message for a module that implements `Module::manifest` and old declaration functions too.
pub(crate) fn mixed_message(module: &str, old: &[&str]) -> String {
    let list = old.iter().map(|name| format!("`Module::{name}`")).collect::<Vec<_>>().join(", ");
    format!(
        "module `{module}` implements `Module::manifest` and also {list}: the core reads only one of them; declare \
         it in the manifest (or register it on `StartContext` in `start`) and remove the old function"
    )
}

/// Old declaration functions that a module with a manifest still implements, found by comparing each one with its
/// manifest (the default of an old function reads the manifest, so the two differ only when the function is
/// overridden). Lists are compared by length, which every element type supports.
pub(crate) fn static_overrides(module: &dyn Module) -> Vec<&'static str> {
    let manifest = module.manifest();
    if !manifest.declared {
        return Vec::new();
    }
    let unstable = &manifest.unstable;
    let mut old = Vec::new();
    let mut differs = |name: &'static str, different: bool| {
        if different {
            old.push(name);
        }
    };
    differs("name", module.name() != manifest.name);
    differs("description", module.description() != manifest.description);
    differs("stability", module.stability() != manifest.stability);
    differs("essential", module.essential() != manifest.essential);
    differs("always_enabled", module.always_enabled() != manifest.always_enabled);
    differs("depends_on", module.depends_on() != manifest.depends_on);
    differs(
        "migrations",
        module.migrations().len() != manifest.migrations.map_or(0, |build| build().len()),
    );
    differs(
        "upgrades",
        module.upgrades().len() != manifest.upgrades.map_or(0, |build| build().len()),
    );
    differs("records", module.records() != manifest.records);
    differs("tenant_settings", module.tenant_settings().len() != manifest.tenant_settings.len());
    differs("org_settings", module.org_settings().len() != manifest.org_settings.len());
    differs("retained_tables", module.retained_tables() != manifest.retained_tables);
    differs("retention", module.retention() != manifest.retention);
    differs("control_plane_tables", module.control_plane_tables() != manifest.control_plane_tables);
    differs("features", module.features() != manifest.features);
    differs("limits", module.limits() != manifest.limits);
    differs("permissions", module.permissions() != manifest.permissions);
    differs("events", module.events() != manifest.events);
    differs("resource_events", module.resource_events() != manifest.resource_events);
    differs("schedules", module.schedules() != manifest.schedules);
    differs("deprecations", module.deprecations() != manifest.deprecations);
    differs("body_limits", module.body_limits() != manifest.body_limits);
    differs("translations", module.translations() != manifest.translations);
    differs("navigation", module.navigation() != manifest.navigation);
    differs("reason_lists", module.reason_lists() != manifest.reason_lists);
    differs("overridable_texts", module.overridable_texts() != manifest.overridable_texts);
    differs("custom_field_targets", module.custom_field_targets() != unstable.custom_field_targets);
    differs("facts", module.facts().len() != unstable.facts.len());
    differs("analytics_events", module.analytics_events().len() != unstable.analytics_events.len());
    differs("funnels", module.funnels() != unstable.funnels);
    differs("automation_templates", module.automation_templates() != unstable.automation_templates);
    differs("promotable", module.promotable().len() != unstable.promotable.len());
    differs("sync_resources", module.sync_resources() != unstable.sync_resources);
    differs("blocks", module.blocks().len() != unstable.blocks.len());
    old
}

/// Old "after start" functions that a module with a manifest still implements: their defaults are empty, so
/// anything there comes from an override. Called after the module's `start`, when such functions have data.
fn runtime_overrides(module: &dyn Module) -> Vec<&'static str> {
    let has_paths =
        |router: utoipa_axum::router::OpenApiRouter| !router.get_openapi().paths.paths.is_empty();
    let mut old = Vec::new();
    let mut found = |name: &'static str, present: bool| {
        if present {
            old.push(name);
        }
    };
    found("subscriptions", !module.subscriptions().is_empty());
    found("routes", has_paths(module.routes()));
    found("endpoints", has_paths(module.endpoints().into_router()));
    found("tools", !module.tools().is_empty());
    found("jobs", !module.jobs().is_empty());
    found("tasks", !module.tasks().is_empty());
    found("checks", !module.checks().is_empty());
    found("prompts", !module.prompts().is_empty());
    found("mcp_resources", !module.mcp_resources().is_empty());
    found("client_config", !matches!(module.client_config(), Ok(None)));
    found("seed_tenant", module.seed_tenant().is_some());
    found("sample_data", module.sample_data().is_some());
    found("sandbox_copy", module.sandbox_copy().is_some());
    old
}
