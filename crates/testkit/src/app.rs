//! [`TestApp`]: builds modules the way the binary does (config → migration → `start` → kernel
//! router) on a [`TestDatabase`], then calls them over real REST or an MCP client.
//!
//! Previously every module rewrote about 60–100 lines to build the app, a fake authenticator and a request
//! helper. Now it takes only:
//!
//! ```no_run
//! # async fn example(test: &autoxide_testkit::TestDatabase, module: impl autoxide_kernel::module::Module + 'static) {
//! use autoxide_testkit::TestApp;
//!
//! let app = TestApp::builder(test)
//!     .setting("AUTOXIDE_NOTES_MAX_TITLE", "80")
//!     .user("ada", 0xada, &["notes.read", "notes.write"])
//!     .module(module)
//!     .build()
//!     .await
//!     .unwrap();
//! let answer = app.post("/api/v1/notes").token("ada").json(serde_json::json!({})).send().await.unwrap();
//! assert_eq!(answer.status_code().as_u16(), 422);
//! # }
//! ```
//!
//! Built like `crates/app/src/runtime.rs`: same authenticator (published by a module, or a fake one when the
//! test declares a `user`), same idempotency, deprecation, request body limit, MCP tools and translations.
//!
//! Multiple tenants: `.tenant("a")` adds a tenant on the app's database (shared placement),
//! `.tenant_dedicated("b")` adds a tenant on its own database (one more empty database of the same kind);
//! `.placement("p")` adds a dedicated placement with no tenant yet (a target to move a tenant to);
//! `.user_in("a", "token-a", 1, &[…])` is a user of tenant `a`. Declaring any tenant runs the app in `multi`
//! mode (bypassing the fact that this mode is not yet open to users); `app.tenant("a")` gives the tenant's
//! context for calling services directly.
//!
//! Custom domains: `.domain("a", "shop-a.test")` attaches a verified domain to tenant `a`;
//! `app.get(…).host("shop-a.test")` sends a request to that domain. The app never queries real DNS:
//! the TXT record is set on `app.dns()` ([`FakeDns`]). `.domain_on("a", "north.shop-a.test", org)` attaches the domain
//! to one organization unit. Event delivery: `app.deliver_events()`.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use crate::statements::StatementLog;

use crate::http::Method;
use crate::mcp::{CallToolRequestParams, McpClient};
use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::OpenApiDocument;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use axum::Router;
use serde_json::Value;

use crate::TestDatabase;
use crate::dns::FakeDns;

mod builder;
mod probes;
mod relocation;
mod request;
mod users;

pub use relocation::relocation_violations;
pub use users::FakeUsers;

pub use request::{TestRequest, TestResponse, TestStream};

/// Error while building or calling a [`TestApp`]. The message says which step failed.
#[derive(Debug)]
pub struct TestAppError(String);

impl fmt::Display for TestAppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "test app: {}", self.0)
    }
}

impl std::error::Error for TestAppError {}

impl TestAppError {
    pub(crate) fn new(message: String) -> Self {
        TestAppError(message)
    }
}

fn fail(step: &str, error: impl fmt::Display) -> TestAppError {
    TestAppError(format!("{step}: {error}"))
}

/// A prebuilt application for one test. Obtained through [`TestApp::builder`].
pub struct TestApp {
    /// The fake users ([`TestApp::users`]).
    users: FakeUsers,
    router: Router,
    /// The tasks requests left running (see [`TestApp::detached`]). Only kept where it can be read: `detached()` is
    /// experimental; without the feature, the router keeps its own handle and dropping this clone changes nothing.
    #[cfg(feature = "unstable")]
    detached: autoxide_kernel::unstable::http::DetachedTasks,
    openapi: OpenApiDocument,
    /// `openapi` as JSON, for the contract-based response checker.
    contract: Value,
    // Giữ module sống cùng app: chúng sở hữu service của mình.
    modules: Modules,
    database: Database,
    registry: DatabaseRegistry,
    dns: FakeDns,
    /// The database was copied from the template database instead of migrated from scratch.
    from_template: bool,
    statements: Arc<StatementLog>,
    /// The test's clock (the one of the [`TestDatabase`] the app was built on).
    clock: crate::TestClock,
    /// Temporary directory for uploaded files and the app's mail files; deleted when the `TestApp` is dropped.
    _scratch: Option<ScratchDir>,
}

/// Temporary directory that deletes itself when dropped (`Drop`). Rust calls `drop` when a value leaves scope —
/// like `finally` — so a test leaves no files behind whether it passes or fails.
struct ScratchDir(std::path::PathBuf);

impl Drop for ScratchDir {
    fn drop(&mut self) {
        // Lỗi xoá (thư mục chưa từng được tạo, đã mất) không đáng làm test hỏng.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Configuration of a [`TestApp`] before it is built.
pub struct TestAppBuilder<'a> {
    test: &'a TestDatabase,
    settings: Vec<(String, String)>,
    modules: Vec<Box<dyn Module>>,
    /// Modules present in the program but turned off ([`TestAppBuilder::module_turned_off`]).
    turned_off: Vec<Box<dyn Module>>,
    provided: Vec<Provision>,
    users: HashMap<String, Principal>,
    multi: bool,
    /// Extra tenants declared: (slug, has its own database, slug of the parent tenant).
    tenants: Vec<(String, bool, Option<String>)>,
    /// Dedicated placements with no tenant yet (a target to move a tenant to).
    placements: Vec<String>,
    /// Tenant users: (slug, token, caller).
    tenant_users: Vec<(String, String, Principal)>,
    /// Verified domains of tenants: (slug, domain, organization unit it is attached to).
    domains: Vec<(String, String, Option<OrgId>)>,
    /// Migrate on an empty database instead of copying the template database ([`TestAppBuilder::empty_database`]).
    empty_database: bool,
    /// Build without the layer enforcing `x-permissions` ([`TestAppBuilder::without_permission_gate`]).
    without_permission_gate: bool,
    /// Publish the fake users to the modules ([`TestAppBuilder::publish_users`]).
    publish_users: bool,
}

// `for<'c>`: hàm nhận `StartContext` với lifetime bất kỳ — lifetime thật chỉ biết lúc
// `start` chạy, không phải lúc test gọi `provide`.
type Provision = Box<dyn for<'c> FnOnce(&mut StartContext<'c>) -> Result<(), Error> + Send + Sync>;

impl TestApp {
    /// Starts building the app on the test's database.
    pub fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
        TestAppBuilder {
            test,
            settings: Vec::new(),
            modules: Vec::new(),
            turned_off: Vec::new(),
            provided: Vec::new(),
            users: HashMap::new(),
            multi: false,
            tenants: Vec::new(),
            placements: Vec::new(),
            tenant_users: Vec::new(),
            domains: Vec::new(),
            empty_database: false,
            without_permission_gate: false,
            publish_users: false,
        }
    }

    /// The fake users declared on the builder: change them while the test runs (lock or delete one, change their
    /// permissions, revoke an API key, end a sign-in session) — see [`FakeUsers`].
    pub fn users(&self) -> &FakeUsers {
        &self.users
    }

    /// The app's database is copied from the migrated template database instead
    /// of being migrated from scratch. Only for the testkit's own self-checks; tests do not need to know.
    pub fn from_template(&self) -> bool {
        self.from_template
    }

    /// Runs `work` and returns every SQL statement it ran — so a test can pin the statement count of a request.
    /// Same log as [`TestDatabase::statements`](crate::TestDatabase::statements): it also sees statements `work` runs
    /// through another `Database` opened from the same test database. Only statements run by `work` itself count,
    /// not those of background tasks; with nested measurements the inner one takes its statements, and two
    /// measurements of one test database must nest, not overlap.
    pub async fn statements<T>(&self, work: impl Future<Output = T>) -> (T, Vec<String>) {
        self.statements.measure(work).await
    }

    /// The app's database registry (mode, placement, tenant lookup).
    #[cfg(feature = "unstable")]
    pub fn registry(&self) -> &DatabaseRegistry {
        &self.registry
    }

    /// The door to other tenants module `manifest` gets at start, over the app's database registry: for a test that
    /// builds the module's service by hand next to the app. Accepts only the cross-tenant reasons `manifest`
    /// declares, as in production.
    #[cfg(feature = "unstable")]
    pub fn tenant_directory(
        &self,
        manifest: &autoxide_kernel::module::Manifest,
    ) -> autoxide_kernel::tenancy::TenantDirectory {
        crate::host_bridge::tenant_directory(self.registry.clone(), manifest)
    }

    /// The default tenant (the platform tenant) on the app's database.
    pub fn default_tenant(&self) -> TenantContext {
        self.registry.default_tenant()
    }

    /// Context of a tenant declared with [`TestAppBuilder::tenant`] /
    /// [`TestAppBuilder::tenant_dedicated`] (by slug).
    pub async fn tenant(&self, slug: &str) -> Result<TenantContext, TestAppError> {
        self.registry.tenant_by_slug(slug).await.map_err(|e| fail("tenant", e))
    }

    /// Makes tenant `slug` read-only, or writable again, as the operator does (`PATCH /api/v1/kernel/tenants/{id}` with
    /// `read_only`): changes are then refused with `403 tenant_read_only`, except where a route or tool is marked
    /// `allowed_while_read_only`. Not for the platform tenant, which cannot be read-only.
    pub async fn set_read_only(&self, slug: &str, read_only: bool) -> Result<(), TestAppError> {
        use autoxide_kernel::unstable::tenancy::{TenantAdmin, TenantChanges};

        let admin = self
            .api::<TenantAdmin>()
            .ok_or_else(|| fail("set_read_only", "the kernel has no tenant service"))?;
        let id = self.tenant(slug).await?.id().as_uuid();
        let changes = TenantChanges::new().read_only(read_only);
        admin
            .update(autoxide_kernel::event::Actor::system(), id, changes, None)
            .await
            .map_err(|e| fail("set_read_only", e))?;
        Ok(())
    }

    /// Treats every unfinished tenant move as having passed the wait for other servers to see the move
    /// (cache TTL + the maximum duration of a request): the copy step runs immediately.
    ///
    /// Call after `TenantMoves::start`, before `run` / `step` / the worker. This way a test need not lower
    /// `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS` to 1 second just to get a short wait — that value
    /// makes ordinary test requests occasionally get cut off (408) when the CI machine is slow.
    pub async fn skip_move_wait(&self) -> Result<(), TestAppError> {
        use sea_orm::ConnectionTrait as _;
        use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};

        // Lùi `moving_since` một giờ: xa hơn mọi thời gian chờ test đặt, nhưng không đổi gì khác
        // của lượt dời (trạng thái, lease, bảng đã chép).
        let earlier = Timestamp::now() - Duration::from_hours(1);
        let update = Query::update()
            .table(Alias::new("kernel_tenant_moves"))
            .value(Alias::new("moving_since"), earlier)
            .and_where(Expr::col(Alias::new("finished_at")).is_null())
            .to_owned();
        self.registry
            .control()
            .write()
            .execute(&update)
            .await
            .map_err(|e| fail("skip_move_wait", e))?;
        Ok(())
    }

    /// Like [`skip_move_wait`](Self::skip_move_wait), for tenant split / merge moves: the freeze step does not
    /// wait for the cache TTL + the maximum request duration. Call after `build`; no need to lower
    /// `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`.
    pub fn skip_relocation_wait(&self) -> Result<(), TestAppError> {
        let relocations = self
            .api::<autoxide_kernel::unstable::tenancy::TenantRelocations>()
            .ok_or_else(|| fail("skip_relocation_wait", "the kernel has no relocation service"))?;
        relocations.skip_settle();
        Ok(())
    }

    /// Gives placement `name` its own file storage (`None`: back to the shared storage), as `autoxide placement
    /// storage` does. Refused with `tenant_placement_storage_in_use` when tenants are on the placement, unless
    /// `force` (the new storage already holds their files).
    #[cfg(feature = "unstable")]
    pub async fn set_placement_storage(
        &self,
        name: &str,
        location: Option<autoxide_kernel::unstable::storage::StorageLocation>,
        force: bool,
    ) -> Result<(), Error> {
        self.placements()?.set_storage(name, location, force).await.map(|_| ())
    }

    // Quản lý placement là hạng nội bộ của kernel (chỉ binary dùng): module chỉ chạm nó qua hàm trên. Chỉ hàm đó
    // (sau feature `unstable`) dùng, nên cùng cfg: build không bật `unstable` không có hàm thừa.
    #[cfg(feature = "unstable")]
    fn placements(&self) -> Result<crate::host_bridge::Placements, Error> {
        crate::host_bridge::placements(&self.modules, &self.registry)
            .map_err(|error| Error::internal(error.to_string()))
    }

    /// The app's fake DNS resolver: a custom domain is verified by the TXT record set here
    /// (`FakeDns::set_challenge`); the app never queries real DNS.
    pub fn dns(&self) -> &FakeDns {
        &self.dns
    }

    /// The full router (every HTTP layer of the kernel), for sending requests yourself when the helpers are not enough.
    /// Experimental tier: feature `unstable` of the test kit.
    #[cfg(feature = "unstable")]
    pub fn router(&self) -> autoxide_kernel::unstable::http::AppRouter {
        autoxide_kernel::unstable::http::AppRouter::from_axum(self.router.clone())
    }

    /// The tasks requests left running after they returned (an idempotent command whose client disconnected), which
    /// the server waits for on shutdown. Experimental tier: feature `unstable` of the test kit.
    #[cfg(feature = "unstable")]
    pub fn detached(&self) -> &autoxide_kernel::unstable::http::DetachedTasks {
        &self.detached
    }

    /// The app's OpenAPI document.
    pub fn openapi(&self) -> &OpenApiDocument {
        &self.openapi
    }

    /// Names of the app's modules, for [`schema_ownership_violations`](crate::schema_ownership_violations).
    pub fn module_names(&self) -> Vec<&'static str> {
        self.modules.names()
    }

    /// Tables the app's modules keep in the control database only, for
    /// [`schema_tenancy_violations`](crate::schema_tenancy_violations).
    pub fn control_plane_tables(&self) -> Vec<&'static str> {
        self.modules.control_plane_tables()
    }

    /// The test's clock — the same as [`TestDatabase::clock`] of the database the app was built on: move it to make
    /// time pass for the app's services, requests and jobs.
    pub fn clock(&self) -> &crate::TestClock {
        &self.clock
    }

    /// Runs the due jobs once with one worker, as the server's worker does on each round (scheduled jobs are
    /// queued first); returns how many ran.
    pub async fn run_jobs(&self) -> Result<usize, Error> {
        let worker = self.modules.worker(1).map_err(|error| Error::internal(error.to_string()))?;
        worker.run_once().await
    }

    /// The started modules (fetch published traits, workers, dispatchers…).
    #[cfg(feature = "unstable")]
    pub fn modules(&self) -> &Modules {
        &self.modules
    }

    /// The app's database (read to check results, run jobs).
    pub fn database(&self) -> &Database {
        &self.database
    }

    /// A trait a module has published (`context.provide`), e.g. the module's own service.
    pub fn api<T>(&self) -> Option<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.modules.api::<T>()
    }

    /// What module `module` contributed for `T` (`context.contribute`), if anything.
    pub(crate) fn contribution_of<T>(&self, module: &str) -> Option<Arc<T>>
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.modules.contribution_of::<T>(module)
    }

    pub fn get(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::GET, uri)
    }

    pub fn post(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::POST, uri)
    }

    pub fn put(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::PUT, uri)
    }

    pub fn patch(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::PATCH, uri)
    }

    pub fn delete(&self, uri: &str) -> TestRequest<'_> {
        self.request(Method::DELETE, uri)
    }

    /// An MCP client connected to the app's `/mcp`, authenticated with `token` (like [`TestRequest::token`]).
    /// Speaks the new spec version (`2026-07-28`); for the old one (`initialize`) use `McpClient::legacy`
    /// with `TestApp::router` (feature `unstable`).
    pub async fn mcp(&self, token: &str) -> Result<McpClient, TestAppError> {
        self.mcp_at(token, "/mcp").await
    }

    /// Like [`TestApp::mcp`], to the MCP endpoint at `path` — e.g. `/mcp/notes`, a module's own
    /// endpoint.
    ///
    /// After connecting it calls `server/discover` (as a client does in its handshake): a caller that cannot
    /// reach the endpoint (wrong token, locked tenant…) fails right here.
    pub async fn mcp_at(&self, token: &str, path: &str) -> Result<McpClient, TestAppError> {
        let client = McpClient::attached(self.router.clone(), path, Some(token));
        client.discover().await.map_err(|e| fail("mcp", e))?;
        Ok(client)
    }
}

/// Parameters for calling an MCP tool: `tool("notes.create", json!({"title": "…"}))`.
pub fn tool(name: &str, arguments: Value) -> CallToolRequestParams {
    let arguments = arguments.as_object().cloned().unwrap_or_default();
    CallToolRequestParams::new(name.to_owned()).with_arguments(arguments)
}
