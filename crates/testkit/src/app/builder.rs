// Builder của `TestApp`: các hàm của `TestAppBuilder`, module `testkit` và bộ xác thực giả.

use autoxide_kernel::module::Manifest;
use std::sync::Arc;

use crate::host_bridge::Selection;
use crate::host_bridge::{self, NewPlacement};
use autoxide_kernel::access::{Grant, Principal};
use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::OrgId;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::entitlement::Entitlements;
use autoxide_kernel::unstable::http::Extras;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::TenantDomains;
use autoxide_kernel::unstable::tenancy::{
    NewTenant, PlacementKind, TenancyConfig, TenancyMode, TenantAdmin,
};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use crate::FakePlans;
use crate::dns::FakeDns;

use super::{Provision, ScratchDir, TestApp, TestAppBuilder, TestAppError, fail};

impl<'a> TestAppBuilder<'a> {
    /// Sets a configuration variable (like an environment variable). `DATABASE_URL` is already set, and
    /// `AUTOXIDE_SOURCE_TIMEOUT_MS` is 60000 unless set here (a busy test machine must not push a normal source
    /// into `incomplete`).
    pub fn setting(mut self, name: &str, value: &str) -> Self {
        self.settings.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Adds a module. Order as in `crates/app/src/modules.rs`: the provider of a trait before the
    /// consumer.
    pub fn module(mut self, module: impl Module + 'static) -> Self {
        self.modules.push(Box::new(module));
        self
    }

    /// Like [`module`](Self::module), for an already boxed module — e.g. the binary's whole module list
    /// (`modules::all()`) in an end-to-end test.
    pub fn boxed_module(mut self, module: Box<dyn Module>) -> Self {
        self.modules.push(module);
        self
    }

    /// A module present in the program but OFF, as when `AUTOXIDE_MODULES` does not enable it: it does not
    /// start and its migrations run only where its tables already exist (none on the fresh test database);
    /// it takes part through `Module::dormant` (`Modules::inactive`). For testing what the program does with
    /// the data that module left behind.
    pub fn module_turned_off(mut self, module: impl Module + 'static) -> Self {
        self.turned_off.push(Box::new(module));
        self
    }

    /// Publishes a trait in place of a real module, e.g. `provide::<dyn Storage>(Arc::new(fake))`.
    /// Everything published with `provide` comes from the `testkit` module, ahead of every other module.
    pub fn provide<T>(mut self, api: Arc<T>) -> Self
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.provided.push(Box::new(move |context| context.provide::<T>(api)));
        self
    }

    /// Contributes an implementation of a trait several parties provide together
    /// (`StartContext::contribute`), e.g.
    /// `.contribute::<dyn SandboxCopy>(Arc::new(MyCopy))`.
    pub fn contribute<T>(mut self, api: Arc<T>) -> Self
    where
        T: ?Sized + Send + Sync + 'static,
    {
        self.provided.push(Box::new(move |context| context.contribute::<T>(api)));
        self
    }

    /// Adds a fake user: a request carrying `Authorization: Bearer <token>` is authenticated
    /// as `user_id` with exactly these permissions. Declaring at least one `user` (or `principal`) makes the
    /// app use the fake authenticator instead of the one a module publishes.
    pub fn user(self, token: &str, user_id: u128, permissions: &[&str]) -> Self {
        let permissions = permissions.iter().map(|p| (*p).to_owned());
        self.principal(token, Principal::new(Uuid::from_u128(user_id), permissions))
    }

    /// A fake user with per-node permissions: each `(permission, depth)` pair is a grant at the
    /// `org` node of the default tenant, e.g. `.member("ann", 1, shop, &[("notes.read", Scope::Unit)])`.
    /// Build the tree (node, branch) in the test with `autoxide_kernel::tenancy::OrgTree`.
    pub fn member(
        self,
        token: &str,
        user_id: u128,
        org: OrgId,
        grants: &[(&str, autoxide_kernel::access::Scope)],
    ) -> Self {
        let grants = grants
            .iter()
            .map(|(permission, scope)| ((*permission).to_owned(), Grant::new(org, *scope)));
        self.principal(token, Principal::with_grants(Uuid::from_u128(user_id), grants))
    }

    /// Like [`TestAppBuilder::user`], with a prebuilt `Principal` — for callers `user` cannot describe,
    /// e.g. an API key call: `Principal::new(id, permissions).via_api_key(key_id)`.
    pub fn principal(mut self, token: &str, principal: Principal) -> Self {
        self.users.insert(token.to_owned(), principal);
        self
    }

    /// Also publishes the fake users (declared with [`user`](Self::user), [`principal`](Self::principal),
    /// [`user_in`](Self::user_in)…) to the modules as `dyn Authenticator`, so work that runs later as a user (a scheduled job,
    /// an automation rule) finds them — and finds them gone, demoted, signed out or with a revoked key once the test changes them
    /// through [`TestApp::users`](crate::TestApp::users). Not with a module that publishes its own (`auth`), nor with
    /// `provide::<dyn Authenticator>`: a trait has one provider.
    pub fn publish_users(mut self) -> Self {
        self.publish_users = true;
        self
    }

    /// Runs in multi-tenant mode (`AUTOXIDE_TENANCY_MODE=multi`) even when no tenant is declared.
    pub fn multi_tenant(mut self) -> Self {
        self.multi = true;
        self
    }

    /// Adds tenant `slug` on the app's database (shared placement `main`). Turns on multi-tenant mode.
    pub fn tenant(mut self, slug: &str) -> Self {
        self.multi = true;
        self.tenants.push((slug.to_owned(), false, None));
        self
    }

    /// Adds tenant `slug` on its own database (placement `dedicated` named `slug`, one more empty database
    /// of the same kind, cleaned up with the test). Turns on multi-tenant mode.
    pub fn tenant_dedicated(mut self, slug: &str) -> Self {
        self.multi = true;
        self.tenants.push((slug.to_owned(), true, None));
        self
    }

    /// Adds tenant `slug` as a child of tenant `parent` (declared before it, or `default`) — the tenant tree
    /// of the organization tree; `dedicated`: on its own database like [`tenant_dedicated`](Self::tenant_dedicated).
    /// Turns on multi-tenant mode.
    pub fn child_tenant(mut self, slug: &str, parent: &str, dedicated: bool) -> Self {
        self.multi = true;
        self.tenants.push((slug.to_owned(), dedicated, Some(parent.to_owned())));
        self
    }

    /// Adds a `dedicated` placement named `name` on one more empty database of the same kind (cleaned up with
    /// the test), with no tenant yet — e.g. a target to move a tenant to. Turns on multi-tenant mode.
    pub fn placement(mut self, name: &str) -> Self {
        self.multi = true;
        self.placements.push(name.to_owned());
        self
    }

    /// Like [`user`](Self::user), for a user of tenant `slug` (declared with [`tenant`](Self::tenant)
    /// or [`tenant_dedicated`](Self::tenant_dedicated)).
    pub fn user_in(mut self, slug: &str, token: &str, user_id: u128, permissions: &[&str]) -> Self {
        let permissions = permissions.iter().map(|p| (*p).to_owned());
        let principal = Principal::new(Uuid::from_u128(user_id), permissions);
        self.tenant_users.push((slug.to_owned(), token.to_owned(), principal));
        self
    }

    /// Like [`principal`](Self::principal), for a user of tenant `slug` (e.g. that tenant's per-node
    /// permissions: `Principal::with_grants(…)`).
    pub fn principal_in(mut self, slug: &str, token: &str, principal: Principal) -> Self {
        self.tenant_users.push((slug.to_owned(), token.to_owned(), principal));
        self
    }

    /// Attaches the (verified) domain `domain` to tenant `slug` (declared with [`tenant`](Self::tenant), or
    /// `default` for the platform tenant): a request carrying `Host: <domain>` reaches that tenant. Goes the
    /// real way — add, set the TXT record on `FakeDns`, verify. Turns on multi-tenant mode.
    pub fn domain(mut self, slug: &str, domain: &str) -> Self {
        self.multi = true;
        self.domains.push((slug.to_owned(), domain.to_owned(), None));
        self
    }

    /// Like [`domain`](Self::domain), with the domain attached to organization unit `org`, so `RequestDomain::org`
    /// answers `org` for a request to it. The unit is NOT checked against the organization tree (no module that keeps
    /// one is needed): pass the id of a unit the test creates, or any id when only the domain's side matters.
    pub fn domain_on(mut self, slug: &str, domain: &str, org: OrgId) -> Self {
        self.multi = true;
        self.domains.push((slug.to_owned(), domain.to_owned(), Some(org)));
        self
    }

    /// Takes the tenants' plans from `plans` instead of the kernel's, so the test can put a tenant in read-only — see
    /// [`FakePlans`].
    pub fn plans(self, plans: &FakePlans) -> Self {
        self.provide::<dyn Entitlements>(Arc::new(plans.clone()))
    }

    /// Runs every migration on the test's empty database, without copying the migrated template database
    /// — for tests that need that very migration (e.g. measuring or checking
    /// migrations). Same result; only slower.
    pub fn empty_database(mut self) -> Self {
        self.empty_database = true;
        self
    }

    /// Builds the app WITHOUT the kernel layer that enforces each operation's `x-permissions`:
    /// only for an audit that compares the documented permissions with what the
    /// services themselves accept.
    pub fn without_permission_gate(mut self) -> Self {
        self.without_permission_gate = true;
        self
    }

    /// Reads configuration, runs every migration (copying the migrated template database when possible),
    /// starts the modules, assembles the router.
    pub async fn build(mut self) -> Result<TestApp, TestAppError> {
        let mut pairs = vec![("DATABASE_URL".to_owned(), self.test.url().to_owned())];
        pairs.extend(self.settings);
        let has = |pairs: &[(String, String)], name: &str| pairs.iter().any(|(n, _)| n == name);
        // Trần của mỗi nguồn (hộp việc, tìm chung, số liệu, bước thiết lập, mở theo mã) là đồng hồ thật: máy CI bận
        // làm nguồn bình thường quá trần 1,5 s và rơi vào `incomplete` ngẫu nhiên. Test không đo trần thì cho trần rộng;
        // test về nguồn chậm tự đặt trần ngắn bằng `.setting(…)`.
        if !has(&pairs, "AUTOXIDE_SOURCE_TIMEOUT_MS") {
            pairs.push(("AUTOXIDE_SOURCE_TIMEOUT_MS".to_owned(), "60000".to_owned()));
        }
        // Mặc định của `files` và `mail` là thư mục tương đối `data/files`, `data/mail` — tức ngay trong
        // thư mục chạy test (`crates/app`), và test upload để rác ở đó mãi. Bài test chưa chọn thư mục
        // (hay S3) thì cho một thư mục tạm riêng, xoá khi `TestApp` bị bỏ.
        let mut scratch = None;
        let needs_files =
            !has(&pairs, "AUTOXIDE_FILES_DIR") && !has(&pairs, "AUTOXIDE_FILES_S3_BUCKET");
        let needs_mail = !has(&pairs, "AUTOXIDE_MAIL_FILE_DIR");
        if needs_files || needs_mail {
            let dir = std::env::temp_dir().join(format!("autoxide-testapp-{}", Uuid::now_v7()));
            if needs_files {
                pairs.push((
                    "AUTOXIDE_FILES_DIR".to_owned(),
                    dir.join("files").display().to_string(),
                ));
            }
            if needs_mail {
                pairs.push((
                    "AUTOXIDE_MAIL_FILE_DIR".to_owned(),
                    dir.join("mail").display().to_string(),
                ));
            }
            scratch = Some(ScratchDir(dir));
        }
        let source = ConfigSource::from_pairs(pairs);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);

        // Người dùng giả dùng chung giữa bộ xác thực của HTTP và (khi `publish_users`) của module: người khai theo khách
        // (`user_in`) được thêm sau khi khách có ID, vẫn tới cùng chỗ.
        let fake_users = super::FakeUsers::default();
        if self.publish_users {
            let published = fake_users.authenticator_over(None);
            self.provided
                .push(Box::new(move |context| context.provide::<dyn Authenticator>(published)));
        }
        let mut modules: Vec<Box<dyn Module>> = Vec::new();
        if !self.provided.is_empty() {
            modules.push(Box::new(Provider(self.provided)));
        }
        modules.extend(self.modules);
        let mut modules = if self.turned_off.is_empty() {
            // Không qua bộ chọn: test của một module thường thay module nó cần bằng bản giả
            // (`provide`), nên `Manifest::depends_on` không có module thật để trỏ tới.
            Modules::new(modules).map_err(|e| fail("modules", e))?
        } else {
            // Module tắt đi qua đúng bộ chọn của chương trình thật: `all` trừ từng tên.
            let mut selection = "all".to_owned();
            for module in &self.turned_off {
                selection.push_str(&format!(",-{}", module.manifest().name()));
            }
            modules.extend(self.turned_off);
            let selection = Selection::parse(&selection).map_err(|e| fail("modules", e))?;
            Modules::select(modules, &selection).map_err(|e| fail("modules", e))?
        };
        let configured = modules.configure(&mut reader);
        let (config, _) = reader
            .finish(config.and_then(|config| configured.map(|()| config)))
            .map_err(|e| fail("configuration", e))?;

        let migrator = modules.migrator().map_err(|e| fail("migrations", e))?;
        let mut from_template = false;
        if !self.empty_database {
            // Chép database mẫu đã migrate; không chép được thì
            // `up` bên dưới làm hết việc như trước.
            from_template = crate::template::prepare(&config.database, &migrator).await;
        }
        let mut database =
            Database::connect(&config.database).await.map_err(|e| fail("database", e))?;
        // Gắn bộ đếm câu SQL trước khi ai clone `database` (registry, module).
        // Cùng log với `TestDatabase::statements`: đo bằng cái nào cũng thấy câu của app.
        let statements = Arc::clone(&self.test.statements);
        database.observe_statements(statements.observer());
        migrator.up(&database).await.map_err(|e| fail("migrations", e))?;
        modules.check_records(&database).await.map_err(|e| fail("records", e))?;
        // Dựng registry như binary thật (`runtime.rs`): từ cấu hình đã đọc, nên mọi biến
        // `AUTOXIDE_TENANCY_*` test đặt bằng `setting` có tác dụng ở CẢ hai chế độ. Trước đây chế độ một
        // khách dùng `DatabaseRegistry::single` với cấu hình mặc định: `AUTOXIDE_TENANCY_CACHE_SECONDS`
        // bị bỏ qua, cache cài đặt khách vẫn hết hạn sau 10 giây giữa bài đo số câu SQL và làm nó đỏ
        // chập chờn trên máy CI chậm. Chế độ đặt thẳng (đặt `AUTOXIDE_TENANCY_MODE=multi` thì phải có
        // cả khoá gốc).
        let mut tenancy: TenancyConfig = config.tenancy.clone();
        tenancy.mode = if self.multi { TenancyMode::Multi } else { TenancyMode::Single };
        let registry = host_bridge::registry(database.clone(), config.database.clone(), tenancy);
        let dns = FakeDns::default();
        modules.use_dns(Arc::new(dns.clone()));
        modules.start_in(&registry).map_err(|e| fail("start", e))?;

        let users = self.users;
        if !self.tenants.is_empty() || !self.placements.is_empty() {
            let placements =
                host_bridge::placements(&modules, &registry).map_err(|e| fail("placements", e))?;
            let dedicated = self.tenants.iter().filter(|(_, dedicated, _)| *dedicated);
            let names = dedicated.map(|(slug, ..)| slug).chain(&self.placements);
            for name in names {
                let url = self.test.extra_database().await.map_err(|e| fail("placement", e))?;
                let url = url.parse().map_err(|e| fail("placement", e))?;
                let new = NewPlacement::new(name.clone(), PlacementKind::Dedicated, url);
                placements.add(new).await.map_err(|e| fail("placement", e))?;
            }
            placements.up_all().await.map_err(|e| fail("placement migrations", e))?;
            let admin = modules
                .api::<TenantAdmin>()
                .ok_or_else(|| fail("tenants", "the kernel did not start its tenant service"))?;
            for (slug, dedicated, parent) in &self.tenants {
                let parent_id = match parent {
                    None => None,
                    Some(parent) => Some(
                        registry
                            .tenant_by_slug(parent)
                            .await
                            .map_err(|e| fail("child tenant", e))?
                            .id()
                            .as_uuid(),
                    ),
                };
                let input = NewTenant::new(slug.clone(), slug.clone())
                    .parent_id(parent_id)
                    .placement(dedicated.then(|| slug.clone()));
                let actor = autoxide_kernel::event::Actor::system();
                admin.create(actor, input).await.map_err(|e| fail("tenant", e))?;
            }
        }
        if !self.domains.is_empty() {
            let domains = modules
                .api::<TenantDomains>()
                .ok_or_else(|| fail("domains", "the kernel did not start its domain service"))?;
            for (slug, domain, org) in &self.domains {
                let tenant = registry.tenant_by_slug(slug).await.map_err(|e| fail("domain", e))?;
                let actor = autoxide_kernel::event::Actor::system;
                let added =
                    domains.add(actor(), &tenant, domain).await.map_err(|e| fail("domain", e))?;
                dns.set_txt(&added.record.name, &[&added.record.value]);
                let verified = domains
                    .verify(actor(), &tenant, added.id)
                    .await
                    .map_err(|e| fail("domain", e))?;
                if verified.status != "verified" {
                    return Err(fail("domain", format!("`{domain}` was not verified")));
                }
                // Ghi thẳng cột thay vì `assign_org`: lệnh đó hỏi cây tổ chức của một module, còn nút của test chỉ
                // được tạo SAU khi app dựng xong.
                if let Some(org) = org {
                    let update = Query::update()
                        .table(Alias::new("kernel_tenant_domains"))
                        .value(Alias::new("org_id"), org.as_uuid())
                        .and_where(Expr::col(Alias::new("id")).eq(added.id))
                        .to_owned();
                    let control = registry.control().write();
                    control.execute(&update).await.map_err(|e| fail("domain_on", e))?;
                    registry.invalidate_domain(&verified.domain);
                }
            }
        }
        // Người của khách (`user_in`) thắng người cùng token khai bằng `user` như trước: thêm sau.
        for (token, principal) in users {
            fake_users.insert(token, principal);
        }
        for (slug, token, principal) in self.tenant_users {
            let tenant = registry.tenant_by_slug(&slug).await.map_err(|e| fail("user_in", e))?;
            fake_users.insert(token, principal.in_tenant(tenant.id()));
        }
        let authenticator: Option<Arc<dyn Authenticator>> =
            if fake_users.is_empty() && !self.publish_users {
                modules.api::<dyn Authenticator>()
            } else if self.publish_users {
                Some(fake_users.authenticator_over(None))
            } else {
                // Token lạ (đăng nhập thật của `auth` trong test đầu-cuối) đi tiếp tới bộ xác thực của module.
                Some(fake_users.authenticator_over(modules.api::<dyn Authenticator>()))
            };
        let mut extras = Extras::default()
            .authenticator(authenticator)
            .authorization_server(
                modules.api::<dyn autoxide_kernel::unstable::access::AuthorizationServer>(),
            )
            .idempotency(modules.api::<dyn IdempotencyStore>())
            .deprecations(modules.deprecations())
            .cors_headers(modules.cors_headers())
            .experimental(modules.experimental())
            .tools(modules.tools().map_err(|e| fail("tools", e))?)
            .resources(modules.mcp_resources().map_err(|e| fail("resources", e))?)
            .prompts(modules.prompts().map_err(|e| fail("prompts", e))?)
            .modules(modules.descriptions())
            .public_url(
                modules
                    .api::<autoxide_kernel::public_url::PublicUrl>()
                    .and_then(|url| url.base().ok().map(str::to_owned)),
            )
            .entitlements(modules.entitlements())
            .sync(modules.sync_resources())
            .graphql(modules.graphql())
            .permissions(modules.permissions().clone())
            .translations(modules.translations().clone());
        if let Some(registry) = modules.tenancy() {
            extras = extras.tenancy(registry);
        }
        if self.without_permission_gate {
            extras = extras.without_permission_gate();
        }
        let root = crate::host_bridge::health_routes(
            database.clone(),
            crate::host_bridge::Draining::default(),
        );
        let api =
            autoxide_kernel::unstable::http::build(&config.http, root, modules.routes(), extras);
        if !api.schema_conflicts.is_empty() {
            return Err(fail("openapi", api.schema_conflicts.join(", ")));
        }
        let contract = serde_json::to_value(&api.openapi).map_err(|e| fail("openapi", e))?;
        Ok(TestApp {
            users: fake_users,
            #[cfg(feature = "unstable")]
            detached: api.detached,
            router: api.router.into_axum(),
            openapi: api.openapi,
            contract,
            modules,
            database,
            registry,
            dns,
            from_template,
            statements,
            clock: self.test.clock().clone(),
            _scratch: scratch,
        })
    }
}

/// The `testkit` module: publishes what tests pass through [`TestAppBuilder::provide`].
struct Provider(Vec<Provision>);

impl Module for Provider {
    fn manifest(&self) -> Manifest {
        Manifest::new("testkit", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        for provide in std::mem::take(&mut self.0) {
            provide(context)?;
        }
        Ok(())
    }
}
