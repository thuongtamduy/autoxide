//! The start-time half of the module contract: what a module registers on [`StartContext`] in `start` (routes, MCP
//! tools, subscriptions, jobs…), and [`StartContext::kernel`], the one way to get a handle of the kernel.

// Cài đặt: module đăng ký trong `start` vào `Registered` của `StartContext`; sau `start`, registry giữ nó trong
// [`Loaded`] cạnh module, và kernel đọc thẳng từ đó (cùng `Loaded::manifest` cho phần khai báo tĩnh).

use std::sync::Arc;

use crate::error::Error;
use crate::event::Subscription;
use crate::job::JobRegistration;

use super::{Manifest, Module, StartContext};
use crate::ops::client_config::ClientSection;

/// What a module registered in `start`.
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
}

/// A registration step that runs once the file storage is known, after every module has started.
pub(crate) type Later = Box<dyn FnOnce(&mut Registered) + Send + Sync>;

impl StartContext<'_> {
    /// Subscribes the module to an event (of any module, including itself). Delivery is at-least-once and
    /// unordered: the handler must accept the same event twice and events in any order (see [`Subscription`]).
    pub fn subscribe(&mut self, subscription: Subscription) -> Result<(), Error> {
        self.registered.subscriptions.push(subscription);
        Ok(())
    }

    /// The module's REST endpoints (functions with `#[endpoint]`, listed in [`routes!`](crate::routes)), mounted
    /// under `/api/v1/<module name>`: `/` and `/{id}` of module `notes` become `/api/v1/notes` and
    /// `/api/v1/notes/{id}`. Usually called once; a second call adds to the first, and is an error when a route
    /// (path and method, a path the router cannot hold next to an earlier one) or a webhook name collides.
    pub fn routes(&mut self, routes: crate::http::Routes) -> Result<(), Error> {
        let module = self.module;
        let registered = &mut self.registered;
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

    /// Receives `webhook`, which a provider of the tenants sends (see [`crate::inbound`]): the kernel serves its address,
    /// finds the tenant, applies the limits and asks `receiver` to check and store each notification once. An error when the
    /// path is not below the module's own or is declared twice.
    pub fn inbound_webhook(
        &mut self,
        webhook: crate::inbound::InboundWebhook,
        receiver: Arc<dyn crate::inbound::InboundReceiver>,
    ) -> Result<(), Error> {
        let webhooks = self.apis.require::<crate::inbound::InboundWebhooks>(self.module)?;
        webhooks.declare(self.module, webhook)?;
        let webhooks = webhooks.as_ref().clone();
        self.routes(crate::inbound::hook_routes(self.module, webhook, receiver, webhooks)?)
    }

    /// The module's MCP tools. Names are declared short (`create_note`); the kernel adds `<module>.`.
    pub fn tools(
        &mut self,
        tools: impl IntoIterator<Item = crate::mcp::Tool>,
    ) -> Result<(), Error> {
        self.registered.tools.extend(tools);
        Ok(())
    }

    /// A runner for one of the module's job kinds (`<module>.<action>`). With jobs the module creates its
    /// `<module>_jobs` table (`migration::helper_tables`).
    pub fn job(&mut self, job: JobRegistration) -> Result<(), Error> {
        self.registered.jobs.push(job);
        Ok(())
    }

    /// An admin command for `autoxide task`, declared short; the kernel adds `<module>.`.
    #[cfg(feature = "unstable")]
    pub fn task(&mut self, task: crate::task::Task) -> Result<(), Error> {
        self.registered.tasks.push(task);
        Ok(())
    }
    #[cfg(not(feature = "unstable"))]
    pub(crate) fn task(&mut self, task: crate::task::Task) -> Result<(), Error> {
        self.registered.tasks.push(task);
        Ok(())
    }

    /// An installation check for `autoxide doctor`, declared short; the kernel adds `<module>.`. A check
    /// is read-only, or cleans up whatever it wrote as a probe.
    #[cfg(feature = "unstable")]
    pub fn check(&mut self, check: crate::doctor::Check) -> Result<(), Error> {
        self.registered.checks.push(check);
        Ok(())
    }
    #[cfg(not(feature = "unstable"))]
    pub(crate) fn check(&mut self, check: crate::doctor::Check) -> Result<(), Error> {
        self.registered.checks.push(check);
        Ok(())
    }

    /// An MCP prompt template, declared short; the kernel adds `<module>.`.
    pub fn prompt(&mut self, prompt: crate::mcp::Prompt) -> Result<(), Error> {
        self.registered.prompts.push(prompt);
        Ok(())
    }

    /// A read-only MCP resource; the kernel serves it at `autoxide://<module>/<path>`.
    pub fn mcp_resource(&mut self, resource: crate::mcp::McpResource) -> Result<(), Error> {
        self.registered.mcp_resources.push(resource);
        Ok(())
    }

    /// Non-secret configuration the UI needs, served without sign-in at `GET /api/v1/kernel/client-config`
    /// under the module name: only values anyone may see.
    #[autoxide_macros::unstable_pub]
    pub fn client_config(&mut self, section: ClientSection) -> Result<(), Error> {
        let registered = &mut self.registered;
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
    /// `context.kernel::<EntitlementsHandle>()?`… (the types that implement `KernelHandle`).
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

// Mỗi handle một dòng: kiểu, và cách lấy từ `StartContext` (hàm nội bộ của kernel).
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
    crate::db::trash::Trash => |context| Ok(context.trash());
    crate::db::ControlPlane => |context| Ok(context.control_plane());
    crate::tenancy::DatabaseRegistry => |context| Ok(context.tenancy());
    crate::tenancy::TenantDirectory => |context| Ok(context.tenant_directory());
    crate::tenancy::OrgSettingCatalog => |context| Ok(context.org_settings());
    crate::entitlement::EntitlementsHandle => |context| Ok(context.entitlements());
    crate::ops::flags::FeatureFlags => |context| Ok(context.flags());
    crate::privacy::PersonalDataExport => |context| Ok(context.personal_data_export());
    crate::privacy::DataProcessorRegistry => |context| Ok(context.data_processors());
    crate::privacy::RetentionCatalog => |context| Ok(context.retention_catalog());
    crate::resource::directory::ResourceDirectory => |context| Ok(context.resources());
    crate::ops::connections::ConnectionStatus => |context| Ok(context.connection_status());
    crate::contracts::content::Contents => |context| Ok(context.contents());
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
        let name = module.manifest().name;
        Loaded { name, module, registered: Registered::default(), later: Vec::new() }
    }

    /// The module name (from the manifest, read once: it never changes).
    pub(crate) fn name(&self) -> &'static str {
        self.name
    }

    /// Everything the module declares. Read anew on every call, like the module answers it: part of it may come
    /// from the module's configuration (retention periods, body limits…).
    pub(crate) fn manifest(&self) -> Manifest {
        self.module.manifest()
    }

    /// The module's migrations, in order.
    pub(crate) fn migrations(&self) -> Vec<Box<dyn crate::migration::Migration>> {
        self.module.manifest().migrations.map(|build| build()).unwrap_or_default()
    }

    /// The module's data upgrades, in order.
    pub(crate) fn upgrades(&self) -> Vec<Box<dyn crate::migration::DataUpgrade>> {
        self.module.manifest().upgrades.map(|build| build()).unwrap_or_default()
    }

    /// What the module registered in `start` (empty before `start`, and for a turned-off module).
    pub(crate) fn registered(&self) -> &Registered {
        &self.registered
    }

    pub(crate) fn module(&self) -> &dyn Module {
        self.module.as_ref()
    }

    pub(crate) fn module_mut(&mut self) -> &mut dyn Module {
        self.module.as_mut()
    }

    /// Keeps what the module registered in its `start`, and the steps that wait for the file storage.
    pub(crate) fn started(&mut self, registered: Registered, later: Vec<Later>) {
        self.registered = registered;
        self.later = later;
    }

    /// Runs the registration steps that waited for the file storage (see `StartContext::when_storage_known`).
    pub(crate) fn run_later(&mut self) {
        for step in std::mem::take(&mut self.later) {
            step(&mut self.registered);
        }
    }
}
