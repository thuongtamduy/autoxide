//! What the HTTP layer shares with every request besides routes ([`Extras`]): authenticator, idempotency store,
//! MCP tools, translations, database registry...

use std::sync::Arc;

use super::{BodyLimit, Deprecation};
use crate::access::Authenticator;
use crate::i18n::Translations;
use crate::idempotency::IdempotencyStore;

/// Assembles the routes of the modules (module name, router) under [`API_PREFIX`], adds the
/// `root` routes at the root (outside `/api/v1`, e.g. [`health_routes`]), and wraps the shared layers
/// around all of them.
///
/// Things shared by every request, besides routes. Build with `Extras::default()` then the
/// functions that set each field.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct Extras {
    /// The authenticator a module has published; handlers taking
    /// [`Principal`](crate::access::Principal) use it. `None`: no module provides
    /// authentication yet - a handler that needs login returns a 500 error stating what is missing.
    pub authenticator: Option<Arc<dyn Authenticator>>,
    /// Where idempotency keys are stored (provided by a module). `None`: the
    /// `Idempotency-Key` header is ignored.
    pub idempotency: Option<Arc<dyn IdempotencyStore>>,
    /// Deprecated endpoints declared by modules: `(module name, declaration)`.
    pub deprecations: Vec<(&'static str, Deprecation)>,
    /// Names of experimental-tier modules: every one of their operations carries `x-stability` (step 70 P3).
    pub experimental: Vec<&'static str>,
    /// Request body limits specific to routes declared by modules: `(module name, declaration)`.
    pub body_limits: Vec<(&'static str, BodyLimit)>,
    /// MCP tools of the modules, full names (`Modules::tools`). The `/mcp` endpoint is present
    /// when there is an `authenticator`.
    pub tools: Vec<crate::mcp::Tool>,
    /// MCP resources of the modules, full URIs (`Modules::mcp_resources`). The kernel adds
    /// `autoxide://kernel/llms.txt` and `autoxide://kernel/openapi.json`.
    pub resources: Vec<crate::mcp::McpResource>,
    /// MCP prompts of the modules, full names (`Modules::prompts`).
    pub prompts: Vec<crate::mcp::Prompt>,
    /// Names and descriptions of the modules (`Modules::descriptions`), for `/llms.txt`.
    pub modules: Vec<(&'static str, &'static str)>,
    /// Public URL of the API (`AUTOXIDE_HTTP_PUBLIC_URL`): `/llms.txt` links are absolute when set.
    pub public_url: Option<String>,
    /// The OAuth authorization server a module published (step 71 G4): with `public_url` set, the kernel serves
    /// the discovery documents and accepts OAuth access tokens issued for this server's resources.
    pub authorization_server: Option<Arc<dyn crate::access::AuthorizationServer>>,
    /// Error message translations (default: to use only the kernel's translations use
    /// `Translations::new(Vec::new())`; empty means every error is in English).
    pub translations: Translations,
    /// The installation's database registry (step 33): handlers taking
    /// [`TenantContext`](crate::tenancy::TenantContext) use it. `None`: a handler that needs a tenant returns a
    /// 500 error stating what is missing.
    pub tenancy: Option<crate::tenancy::DatabaseRegistry>,
    /// Per-tenant entitlements (step 35): routes and MCP tools of modules that the tenant's plan lacks are
    /// blocked. Default: no provider, nothing blocked.
    pub entitlements: crate::entitlement::EntitlementsHandle,
    // Kiểu đồng bộ (`SyncResource`) thuộc hạng thử nghiệm: trường riêng tư, chỉ đặt qua `sync` khi bật feature
    // `unstable`, để hợp đồng ổn định của `Extras` không nhắc kiểu thử nghiệm.
    pub(super) sync: Vec<(&'static str, crate::sync::SyncResource)>,
    // Chỉ bật được qua `without_permission_gate` (feature `permission-audit`, testkit); riêng tư để không ai đặt thẳng.
    pub(super) without_permission_gate: bool,
    // Cấu hình và quan hệ của GraphQL (bước 71 G7), đặt qua `graphql`.
    pub(super) graphql: crate::graphql::GraphqlSetup,
    // Danh mục permission của mọi module, đặt qua `permissions`: lệnh agent đã duyệt chạy lại với phạm vi lúc xin.
    pub(super) permissions: Option<crate::access::PermissionCatalog>,
}

impl Extras {
    /// Sets the database registry (tenancy).
    pub fn tenancy(mut self, registry: crate::tenancy::DatabaseRegistry) -> Self {
        self.tenancy = Some(registry);
        self
    }

    /// Sets what each tenant may use (step 35).
    pub fn entitlements(mut self, entitlements: crate::entitlement::EntitlementsHandle) -> Self {
        self.entitlements = entitlements;
        self
    }

    /// Sets the authenticator a module published.
    pub fn authenticator(mut self, authenticator: Option<Arc<dyn Authenticator>>) -> Self {
        self.authenticator = authenticator;
        self
    }

    /// Sets the store for idempotency keys.
    pub fn idempotency(mut self, idempotency: Option<Arc<dyn IdempotencyStore>>) -> Self {
        self.idempotency = idempotency;
        self
    }

    /// Sets the deprecated endpoints: `(module name, declaration)`.
    pub fn deprecations(mut self, deprecations: Vec<(&'static str, Deprecation)>) -> Self {
        self.deprecations = deprecations;
        self
    }

    /// Sets the names of the experimental modules: their operations are marked `x-stability`.
    pub fn experimental(mut self, experimental: Vec<&'static str>) -> Self {
        self.experimental = experimental;
        self
    }

    /// Sets the per-route request body limits: `(module name, declaration)`.
    pub fn body_limits(mut self, body_limits: Vec<(&'static str, BodyLimit)>) -> Self {
        self.body_limits = body_limits;
        self
    }

    /// Sets the MCP tools of the modules, with full names.
    pub fn tools(mut self, tools: Vec<crate::mcp::Tool>) -> Self {
        self.tools = tools;
        self
    }

    /// Sets the MCP resources of the modules, with full URIs.
    pub fn resources(mut self, resources: Vec<crate::mcp::McpResource>) -> Self {
        self.resources = resources;
        self
    }

    /// Sets the MCP prompts of the modules, with full names.
    pub fn prompts(mut self, prompts: Vec<crate::mcp::Prompt>) -> Self {
        self.prompts = prompts;
        self
    }

    /// Sets the names and one-line descriptions of the modules, for `/llms.txt`.
    pub fn modules(mut self, modules: Vec<(&'static str, &'static str)>) -> Self {
        self.modules = modules;
        self
    }

    /// Sets the public address of the API (`AUTOXIDE_HTTP_PUBLIC_URL`).
    pub fn public_url(mut self, public_url: Option<String>) -> Self {
        self.public_url = public_url;
        self
    }

    /// Sets the OAuth authorization server a module published.
    pub fn authorization_server(
        mut self,
        server: Option<Arc<dyn crate::access::AuthorizationServer>>,
    ) -> Self {
        self.authorization_server = server;
        self
    }

    /// Sets the kinds of records offline apps can keep in sync: `(module name, declaration)`. When present the
    /// kernel serves `/api/v1/kernel/sync/...` (a write batch runs commands through these modules' routes).
    #[cfg(feature = "unstable")]
    pub fn sync(mut self, sync: Vec<(&'static str, crate::sync::SyncResource)>) -> Self {
        self.sync = sync;
        self
    }

    /// Sets the GraphQL configuration and the relations modules declared ([`Modules::graphql`](crate::module::Modules::graphql)).
    pub fn graphql(mut self, setup: crate::graphql::GraphqlSetup) -> Self {
        self.graphql = setup;
        self
    }

    /// Sets the permission catalog of every module (`Modules::permissions`): a command an agent resends after
    /// approval runs within the reach the agent had when it asked, and the catalog tells which permissions are
    /// scoped. Not set: every permission counts as scoped.
    pub fn permissions(mut self, catalog: crate::access::PermissionCatalog) -> Self {
        self.permissions = Some(catalog);
        self
    }

    /// Sets the translations of error messages.
    pub fn translations(mut self, translations: Translations) -> Self {
        self.translations = translations;
        self
    }

    /// Builds the routes WITHOUT the layer that enforces `x-permissions`, so a test can
    /// see what the services themselves accept and check the documented lists against it. Only available with the
    /// test-only feature `permission-audit` (turned on by `autoxide-testkit`); never use it in a running application.
    #[cfg(feature = "permission-audit")]
    pub fn without_permission_gate(mut self) -> Self {
        self.without_permission_gate = true;
        self
    }
}
