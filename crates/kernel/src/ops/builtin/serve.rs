//! What the kernel module registers on `StartContext` at the end of its `start`: routes, MCP tools, jobs, tasks,
//! checks, resources, subscriptions, client configuration and schedules (split out of `builtin.rs` by
//! responsibility, code moved only).

use super::*;

impl KernelModule {
    /// Registers on `context` what the kernel module serves (routes, MCP tools, jobs, checks…), at the end of `start`.
    /// Tenant export (routes, tools, jobs) needs a file storage, known only after every module has started: it is
    /// added then (`StartContext::when_storage_known`), at the same place in the lists as the other parts.
    pub(super) fn register(&self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // File nhập hàng loạt nằm thẳng trong thân request: route đó có trần thân riêng.
        let routes = crate::http::Routes::from_router(self.routes());
        context.routes(routes.merge(self.imports.upload_routes()))?;
        let (tools, tools_at) = self.tools();
        context.tools(tools)?;
        let (jobs, jobs_at) = self.jobs();
        for job in jobs {
            context.job(job)?;
        }
        for check in self.checks() {
            context.check(check)?;
        }
        for resource in self.mcp_resources() {
            context.mcp_resource(resource)?;
        }
        for subscription in self.subscriptions() {
            context.subscribe(subscription)?;
        }
        if let Some(section) = self.client_config()? {
            context.client_config(section)?;
        }
        // Tài liệu của `GET /client-config` ghép phần của mọi module: chỉ đủ sau khi mọi module đã khởi động.
        let configs = self.client_configs.clone();
        context.when_storage_known(move |registered| {
            let routes =
                crate::http::Routes::from_router(crate::ops::client_config::routes(configs));
            registered.routes = Some(match registered.routes.take() {
                Some(earlier) => earlier.merge(routes),
                None => routes,
            });
        });
        if let (Some(exports), Some(registry)) = (self.exports.clone(), self.registry.clone()) {
            context.when_storage_known(move |registered| {
                if registry.shared_storage().is_none() {
                    return;
                }
                let routes = crate::http::Routes::from_router(crate::tenancy::exports::routes(
                    exports.clone(),
                ));
                registered.routes = Some(match registered.routes.take() {
                    Some(earlier) => earlier.merge(routes),
                    None => routes,
                });
                let tools = crate::tenancy::exports::tools(exports.clone());
                registered.tools.splice(tools_at..tools_at, tools);
                let jobs = [
                    crate::job::JobRegistration::new(
                        crate::tenancy::exports::EXPORT_TENANT,
                        Arc::new(crate::tenancy::exports::ExportRunner(exports.clone())),
                    ),
                    crate::job::JobRegistration::new(
                        crate::tenancy::exports::CLEAN_EXPORTS,
                        Arc::new(crate::tenancy::exports::CleanRunner(exports)),
                    ),
                ];
                registered.jobs.splice(jobs_at..jobs_at, jobs);
            });
        }
        Ok(())
    }

    fn routes(&self) -> OpenApiRouter {
        let catalog = self.catalog_state().map_or_else(OpenApiRouter::new, module_catalog::routes);
        let mut routes = catalog.merge(crate::ops::alerts::routes(self.alerts.clone()));
        if let Some(state) = self.backlog_state() {
            routes = routes.merge(crate::job::backlog_api::routes(state));
        }
        if let Some(state) = self.navigation_state() {
            routes = routes.merge(crate::ops::navigation::routes(state));
        }
        if let Some(outbox) = &self.outbox {
            routes = routes
                .merge(crate::job::runs::routes(crate::job::runs::JobRuns::new(outbox.clone())));
            routes = routes.merge(crate::job::dead_letter::routes(self.dead_letter(outbox)));
        }
        if let Some(outbox) = &self.outbox {
            routes = routes.merge(crate::ops::approvals::routes(
                crate::ops::approvals::ApprovalsState {
                    outbox: outbox.clone(),
                    permissions: self.resources.as_ref().map(|(_, catalog)| catalog.clone()),
                    resources: self.resources.as_ref().map(|(directory, _)| directory.clone()),
                },
            ));
        }
        routes = routes.merge(crate::ops::request_log::routes());
        if let Some(shares) = &self.shares {
            routes = routes.merge(crate::ops::shares::routes(shares.clone()));
        }
        if let Some(hub) = &self.stream {
            routes = routes.merge(crate::http::stream::routes(hub.clone()));
        }
        routes = routes.merge(crate::ops::connections::routes(
            crate::ops::connections::ConnectionsState { probes: self.catalog.connection_probes() },
        ));
        if let Some(state) = self.records_state() {
            routes = routes.merge(crate::ops::records::routes(state));
        }
        if let Some(Gathered { work, find, figures }) = self.gathered() {
            routes = routes.merge(crate::ops::work::routes(work));
            routes = routes.merge(crate::ops::find::routes(find));
            routes = routes.merge(crate::ops::figures::routes(figures));
        }
        if let (Some(settings), Some(registry)) = (&self.settings, &self.registry) {
            routes =
                routes.merge(crate::tenancy::settings::routes(settings.clone(), registry.clone()));
        }
        if let Some(inbound) = &self.inbound {
            routes = routes.merge(crate::inbound::routes(inbound.clone()));
        }
        if let Some(admin) = &self.admin {
            routes = routes.merge(crate::tenancy::admin::routes(admin.clone()));
        }
        if let Some(domains) = &self.domains {
            routes = routes.merge(crate::tenancy::domains::routes(domains.clone()));
        }
        if let Some(moves) = &self.moves {
            routes = routes.merge(crate::tenancy::moves::routes(moves.clone()));
        }
        if let Some(runs) = &self.migration_runs {
            routes = routes.merge(crate::tenancy::migration_runs::routes(runs.clone()));
        }
        routes = routes.merge(self.relocations.routes());
        routes = routes.merge(self.sandboxes.routes());
        if let Some(flags) = &self.feature_flags {
            routes = routes.merge(crate::ops::flags::routes(flags.clone()));
        }
        routes = routes.merge(self.imports.routes());
        routes = routes.merge(self.row_exports.routes());
        routes
    }

    fn tools(&self) -> (Vec<crate::mcp::Tool>, usize) {
        let mut tools = self.catalog_state().map_or_else(Vec::new, module_catalog::tools);
        tools.extend(crate::ops::alerts::tools(self.alerts.clone()));
        if let Some(state) = self.backlog_state() {
            tools.extend(crate::job::backlog_api::tools(state));
        }
        if let Some(state) = self.navigation_state() {
            tools.extend(crate::ops::navigation::tools(state));
        }
        if let Some(state) = self.records_state() {
            tools.extend(crate::ops::records::tools(state));
        }
        if let Some(Gathered { work, find, figures }) = self.gathered() {
            tools.extend(crate::ops::work::tools(work));
            tools.extend(crate::ops::find::tools(find));
            tools.extend(crate::ops::figures::tools(figures));
        }
        if let Some(settings) = &self.settings {
            tools.extend(crate::tenancy::settings::tools(settings.clone()));
            if let Some(registry) = &self.registry {
                tools.extend(crate::tenancy::settings::platform_tools(
                    crate::tenancy::settings::PlatformSettings::new(
                        settings.clone(),
                        registry.clone(),
                    ),
                ));
            }
            tools.extend(crate::ops::connections::tools(self.catalog.connection_probes()));
        }
        if let Some(inbound) = &self.inbound {
            tools.extend(crate::inbound::tools(inbound.clone()));
        }

        if let Some(admin) = &self.admin {
            tools.extend(crate::tenancy::admin::tools(admin.clone()));
        }
        if let Some(domains) = &self.domains {
            tools.extend(crate::tenancy::domains::tools(domains.clone()));
        }
        if let Some(moves) = &self.moves {
            tools.extend(crate::tenancy::moves::tools(moves.clone()));
        }
        // Tool xuất dữ liệu của khách chen vào đúng chỗ này khi đã biết kho file (`register`).
        let exports_at = tools.len();
        if let Some(runs) = &self.migration_runs {
            tools.extend(crate::tenancy::migration_runs::tools(runs.clone()));
        }
        tools.extend(crate::ops::request_log::tools());
        tools.extend(self.relocations.tools());
        tools.extend(self.sandboxes.tools());
        if let Some(flags) = &self.feature_flags {
            tools.extend(crate::ops::flags::tools(flags.clone()));
        }
        tools.extend(self.imports.tools());
        tools.extend(self.row_exports.tools());
        if let Some(outbox) = &self.outbox {
            tools.extend(crate::job::runs::tools(crate::job::runs::JobRuns::new(outbox.clone())));
            tools.extend(crate::job::dead_letter::tools(self.dead_letter(outbox)));
        }
        if let Some(outbox) = &self.outbox {
            tools.extend(crate::ops::approvals::tools(crate::ops::approvals::ApprovalsState {
                outbox: outbox.clone(),
                permissions: self.resources.as_ref().map(|(_, catalog)| catalog.clone()),
                resources: self.resources.as_ref().map(|(directory, _)| directory.clone()),
            }));
        }
        // Tool chia sẻ đi cùng route chia sẻ (cùng điều kiện), kể cả khi chưa module nào khai loại chia sẻ được: hợp
        // đồng tool không đổi theo module đang bật, như OpenAPI.
        if let Some(shares) = &self.shares {
            tools.extend(crate::ops::shares::tools(shares.clone()));
        }
        (tools, exports_at)
    }

    /// The record activity and record types service (REST and MCP share it).
    fn records_state(&self) -> Option<crate::ops::records::RecordsState> {
        let (resources, permissions) = self.resources.as_ref()?;
        Some(crate::ops::records::RecordsState {
            resources: resources.clone(),
            permissions: permissions.clone(),
            history: self.catalog.history(),
        })
    }

    /// The services that gather the sources of every module: one instance REST and MCP share (the same cache of work
    /// counts). Built on the first call, after every module has started (needs plan entitlements).
    fn gathered(&self) -> Option<Gathered> {
        // Chưa có entitlements (trước `start`): không dựng, cũng không ghi nhớ "không có" — lần gọi sau `start` dựng.
        let entitlements = self.entitlements.as_ref()?;
        let built = self.gathered.get_or_init(|| {
            let work = crate::ops::work::WorkState::new(
                self.catalog.work_sources(),
                entitlements.clone(),
                self.translations.clone(),
                self.source_timeout,
            );
            let find = crate::ops::find::FindState {
                sources: self.catalog.finder_sources(),
                entitlements: entitlements.clone(),
                timeout: self.source_timeout,
            };
            let figures = crate::ops::figures::FiguresState {
                sources: self.catalog.figure_sources(),
                entitlements: entitlements.clone(),
                translations: self.translations.clone(),
                timeout: self.source_timeout,
            };
            Gathered { work, find, figures }
        });
        Some(built.clone())
    }

    /// The dead-letter service of the tenant API (REST and MCP share it).
    fn dead_letter(&self, outbox: &crate::event::Outbox) -> crate::job::dead_letter::DeadLetter {
        crate::job::dead_letter::DeadLetter::new(outbox.clone(), self.backlog.clone())
    }

    fn jobs(&self) -> (Vec<crate::job::JobRegistration>, usize) {
        let mut jobs = Vec::new();
        if let Some(registry) = &self.registry {
            jobs.extend(crate::tenancy::dormant_seeds::registrations(
                registry,
                &self.seeds,
                &crate::job::JobQueue::new(crate::builtin::NAME),
            ));
        }
        if let Some(domains) = &self.domains {
            jobs.push(crate::job::JobRegistration::new(
                crate::tenancy::domains::VERIFY_DOMAINS,
                Arc::new(crate::tenancy::domains::VerifyDomains(domains.clone())),
            ));
        }
        if let Some(moves) = &self.moves {
            jobs.push(
                crate::job::JobRegistration::new(
                    crate::tenancy::moves::MOVE_TENANT,
                    Arc::new(crate::tenancy::moves::MoveTenantRunner(moves.clone())),
                )
                .timeout(crate::tenancy::moves::JOB_LIMIT),
            );
        }
        // Job xuất dữ liệu của khách chen vào đúng chỗ này khi đã biết kho file (`register`).
        let exports_at = jobs.len();
        if let Some(runs) = &self.migration_runs {
            jobs.push(
                crate::job::JobRegistration::new(
                    crate::tenancy::migration_runs::MIGRATE_PLACEMENTS,
                    Arc::new(crate::tenancy::migration_runs::MigrateRunner(runs.clone())),
                )
                .timeout(crate::tenancy::moves::JOB_LIMIT),
            );
        }
        jobs.extend(self.relocations.jobs());
        if let Some(backups) = &self.backups {
            jobs.push(
                crate::job::JobRegistration::new(
                    crate::backup::scheduled::BACKUP_JOB,
                    Arc::new(crate::backup::scheduled::BackupRunner(backups.clone())),
                )
                .timeout(backups.timeout()),
            );
        }
        jobs.extend(self.sandboxes.jobs());
        jobs.extend(self.plans.jobs());
        jobs.extend(self.imports.jobs());
        jobs.extend(self.row_exports.jobs());
        jobs.push(crate::job::JobRegistration::new(
            crate::ops::approvals::CLEAN_APPROVALS,
            Arc::new(crate::ops::approvals::CleanApprovals),
        ));
        (jobs, exports_at)
    }

    fn client_config(&self) -> Result<Option<crate::ops::client_config::ClientSection>, Error> {
        let section = crate::ops::client_config::KernelClientConfig {
            public_url: self.public_url.base().ok().map(str::to_owned),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        };
        crate::ops::client_config::ClientSection::new(&section).map(Some)
    }

    fn subscriptions(&self) -> Vec<crate::event::Subscription> {
        // Tài khoản bị xoá: xoá cờ của người đó, nội dung lệnh agent của người đó đã xin duyệt, các file người đó đã xuất
        // (một bên nhận: lượt thử lại của event tính theo module).
        let (Some(flags), Some(registry)) = (self.flags.get(), &self.registry) else {
            return Vec::new();
        };
        vec![crate::event::Subscription::new(
            crate::privacy::USER_DELETED,
            super::personal(flags, registry.clone()),
        )]
    }

    fn mcp_resources(&self) -> Vec<crate::mcp::McpResource> {
        self.catalog_state().map_or_else(Vec::new, module_catalog::resources)
    }

    fn checks(&self) -> Vec<crate::doctor::Check> {
        let mut checks = Vec::new();
        if let (Some(registry), Some(keys)) = (&self.registry, &self.data_keys) {
            checks.push(crate::doctor::Check::new(
                "keys",
                "Every tenant key the databases recorded is in the key store, unchanged; the key \
                 store is private.",
                Arc::new(crate::security::keys::KeysProbe {
                    keys: keys.clone(),
                    databases: registry.clone(),
                    master_configured: self.keys.is_configured(),
                }),
            ));
        }
        checks.extend(match &self.registry {
            Some(registry) => vec![
                crate::doctor::Check::new(
                    "backup_age",
                    "Every database has a recent scheduled backup.",
                    Arc::new(crate::backup::scheduled::BackupAge {
                        registry: registry.clone(),
                        config: self.backup_config,
                    }),
                ),
                crate::doctor::Check::new(
                    "placements",
                    "Every placement (tenant database) has its migrations applied.",
                    crate::tenancy::placement_health(registry.clone()),
                ),
            ],
            None => Vec::new(),
        });
        checks
    }

    pub(super) fn schedules(&self) -> Vec<crate::job::Schedule> {
        // Tên miền riêng chỉ có ở chế độ `multi`: chế độ `single` không thêm job nào mỗi 10 phút.
        let mut schedules = match &self.domains {
            Some(domains) if domains.multi_tenant() => vec![crate::tenancy::domains::schedule()],
            _ => Vec::new(),
        };
        if self.live_exports().is_some() {
            schedules.push(crate::tenancy::exports::schedule());
        }
        // Không có nơi lưu file (module `files`) thì không có chỗ ghi: `autoxide doctor` báo.
        if self.registry.as_ref().is_some_and(|registry| registry.shared_storage().is_some())
            && let Some(schedule) = self.backup_config.schedule()
        {
            schedules.push(schedule);
        }
        let multi = self.domains.as_ref().is_some_and(|domains| domains.multi_tenant());
        // Chỉ chế độ `multi` tạo được khách mới, nên chỉ ở đó mới có khách thiếu dữ liệu của module tắt.
        if multi {
            schedules.push(crate::tenancy::dormant_seeds::schedule());
        }
        schedules.extend(self.sandboxes.schedules(multi));
        schedules.extend(self.plans.schedules(multi));
        schedules
    }
}
