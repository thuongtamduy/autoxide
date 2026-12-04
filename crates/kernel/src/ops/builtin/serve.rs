//! What the kernel module registers on `StartContext` at the end of its `start`: routes, MCP tools, jobs, tasks,
//! checks, resources, subscriptions, client configuration and schedules (split out of `builtin.rs` by
//! responsibility, code moved only).

use super::*;

impl KernelModule {
    /// Registers on `context` what the kernel module serves (routes, MCP tools, jobs, checks…), at the end of `start`.
    /// Tenant export (routes, tools, jobs) needs a file storage, known only after every module has started: it is
    /// added then (`StartContext::when_storage_known`), at the same place in the lists as the other parts.
    pub(super) fn register(&self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(crate::http::Routes::from_router(self.routes()))?;
        let (tools, tools_at) = self.tools();
        context.tools(tools)?;
        let (jobs, jobs_at) = self.jobs();
        for job in jobs {
            context.job(job)?;
        }
        for task in self.tasks() {
            context.task(task)?;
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
        // Tool chia sẻ bản ghi chỉ có khi một module cho chia sẻ loại bản ghi nào đó: sổ loại chỉ đủ sau khi mọi
        // module đã khởi động. Không có loại nào thì agent không thấy tool vô dụng.
        if let Some(shares) = self.shares.clone() {
            context.when_storage_known(move |registered| {
                if !shares.kinds().all().is_empty() {
                    registered.tools.extend(crate::ops::shares::tools(shares.clone()));
                }
            });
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
        let mut routes = catalog
            .merge(crate::ops::whats_new::routes())
            .merge(crate::ops::alerts::routes(self.alerts.clone()));
        if let Some(state) = self.backlog_state() {
            routes = routes.merge(crate::job::backlog_api::routes(state));
        }
        if let Some(state) = self.navigation_state() {
            routes = routes.merge(crate::ops::navigation::routes(state));
        }
        if let Some(outbox) = &self.outbox {
            routes = routes.merge(crate::job::runs::routes(crate::job::runs::JobsState {
                outbox: outbox.clone(),
            }));
        }
        if let Some(outbox) = &self.outbox {
            routes = routes.merge(crate::ops::approvals::routes(
                crate::ops::approvals::ApprovalsState {
                    outbox: outbox.clone(),
                    permissions: self.resources.as_ref().map(|(_, catalog)| catalog.clone()),
                },
            ));
        }
        routes = routes.merge(crate::ops::request_log::routes());
        if let Some(shares) = &self.shares {
            routes = routes.merge(crate::ops::shares::routes(shares.clone()));
        }
        if let Some(hub) = &self.stream {
            routes = routes.merge(crate::http::stream::routes(hub.clone()));
            routes =
                routes.merge(crate::http::ws::routes(hub.clone(), self.catalog.signal_topics()));
        }
        routes = routes.merge(crate::ops::filter_parse::routes(
            crate::ops::filter_parse::FilterParseState {
                lists: self.catalog.lists(),
                model: self.catalog.text_model(),
            },
        ));
        routes = routes.merge(crate::ops::custom_fields::routes(
            crate::ops::custom_fields::CustomFieldsState {
                fields: self.catalog.custom_fields(),
                entitlements: self.entitlements.clone().unwrap_or_default(),
            },
        ));
        routes = routes.merge(crate::ops::texts::routes(crate::ops::texts::TextsState {
            overrides: self.catalog.text_overrides(),
            translations: self.translations.clone(),
        }));
        routes = routes.merge(crate::blocks::routes(crate::blocks::BlocksState {
            blocks: self.catalog.blocks(),
            translations: self.translations.clone(),
        }));
        routes = routes.merge(crate::ops::connections::routes(
            crate::ops::connections::ConnectionsState { probes: self.catalog.connection_probes() },
        ));
        if let Some((_, permissions)) = &self.resources {
            routes = routes.merge(crate::ops::reasons::routes(crate::ops::reasons::ReasonsState {
                codes: self.catalog.reason_codes(),
                permissions: permissions.clone(),
                translations: self.translations.clone(),
            }));
        }
        if let (Some(outbox), Some((resources, _))) = (&self.outbox, &self.resources) {
            routes = routes.merge(crate::ops::tags::routes(crate::ops::tags::TagsState {
                taggables: self.catalog.taggables(),
                resources: resources.clone(),
                outbox: outbox.clone(),
                settings: self.settings.clone().map(|settings| {
                    let settings: Arc<dyn crate::tenancy::settings::TenantSettings> = settings;
                    settings
                }),
            }));
        }
        if let (Some(outbox), Some((resources, permissions))) = (&self.outbox, &self.resources) {
            routes = routes.merge(crate::ops::records::routes(crate::ops::records::RecordsState {
                resources: resources.clone(),
                permissions: permissions.clone(),
                outbox: outbox.clone(),
                history: self.catalog.history(),
                references: self.catalog.references(),
            }));
        }
        if let (Some(jobs), Some(entitlements), Some(registry)) =
            (&self.jobs, &self.entitlements, &self.registry)
        {
            routes = routes.merge(crate::ops::list_exports::routes(
                crate::ops::list_exports::ExportsState {
                    sources: self.catalog.export_sources(),
                    lists: self.catalog.lists(),
                    jobs: jobs.clone(),
                    entitlements: entitlements.clone(),
                    registry: registry.clone(),
                    fields: self.catalog.custom_fields(),
                },
            ));
            routes = routes.merge(crate::ops::bulk::routes(crate::ops::bulk::BulkState {
                actions: self.catalog.bulk_actions(),
                sources: self.catalog.export_sources(),
                lists: self.catalog.lists(),
                jobs: jobs.clone(),
                entitlements: entitlements.clone(),
            }));
        }
        if let Some(entitlements) = &self.entitlements {
            let state = crate::ops::work::WorkState::new(
                self.catalog.work_sources(),
                entitlements.clone(),
                self.translations.clone(),
                self.source_timeout,
            );
            routes = routes.merge(crate::ops::work::routes(state));
            let find = crate::ops::find::FindState {
                sources: self.catalog.finder_sources(),
                entitlements: entitlements.clone(),
                timeout: self.source_timeout,
            };
            routes = routes.merge(crate::ops::find::routes(find));
            routes = routes.merge(crate::ops::setup::routes(crate::ops::setup::SetupState {
                steps: self.catalog.setup_steps(),
                entitlements: entitlements.clone(),
                translations: self.translations.clone(),
                settings: self.settings.clone().map(|settings| {
                    let settings: Arc<dyn crate::tenancy::settings::TenantSettings> = settings;
                    settings
                }),
                timeout: self.source_timeout,
            }));
            routes = routes.merge(crate::ops::resolve::routes(crate::ops::resolve::ResolveState {
                resolvers: self.catalog.code_resolvers(),
                entitlements: entitlements.clone(),
                timeout: self.source_timeout,
            }));
            let summary = crate::ops::summary::SummaryState {
                metrics: self.catalog.summary_metrics(),
                entitlements: entitlements.clone(),
                translations: self.translations.clone(),
                timeout: self.source_timeout,
            };
            routes = routes.merge(crate::ops::summary::routes(summary));
        }
        if let (Some(settings), Some(registry)) = (&self.settings, &self.registry) {
            routes =
                routes.merge(crate::tenancy::settings::routes(settings.clone(), registry.clone()));
        }
        if let Some(accounts) = &self.accounts {
            routes = routes.merge(crate::provider::routes(accounts.clone()));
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
        routes
    }

    fn tools(&self) -> (Vec<crate::mcp::Tool>, usize) {
        let mut tools = self.catalog_state().map_or_else(Vec::new, module_catalog::tools);
        if let Some(state) = self.backlog_state() {
            tools.extend(crate::job::backlog_api::tools(state));
        }
        if let Some(state) = self.navigation_state() {
            tools.extend(crate::ops::navigation::tools(state));
        }
        if let Some(settings) = &self.settings {
            tools.extend(crate::tenancy::settings::tools(settings.clone()));
            tools.extend(crate::ops::connections::tools(self.catalog.connection_probes()));
        }
        if let Some(accounts) = &self.accounts {
            tools.extend(crate::provider::tools(accounts.clone()));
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
        tools.extend(self.sandboxes.tools());
        tools.extend(crate::ops::custom_fields::tools(self.catalog.custom_fields()));
        if let Some(outbox) = &self.outbox {
            tools.extend(crate::ops::approvals::tools(crate::ops::approvals::ApprovalsState {
                outbox: outbox.clone(),
                permissions: self.resources.as_ref().map(|(_, catalog)| catalog.clone()),
            }));
        }
        (tools, exports_at)
    }

    fn jobs(&self) -> (Vec<crate::job::JobRegistration>, usize) {
        let mut jobs = Vec::new();
        if let Some(search) = &self.search {
            jobs.push(crate::job::JobRegistration::new(
                crate::search::SEARCH_SYNC,
                Arc::new(crate::search::SyncRunner(search.clone())),
            ));
        }
        if let Some(registry) = &self.registry {
            jobs.push(crate::job::JobRegistration::new(
                crate::ops::list_exports::EXPORT_LIST,
                Arc::new(crate::ops::list_exports::ExportRunner {
                    sources: self.catalog.export_sources(),
                    registry: registry.clone(),
                    retention_days: self.job_file_days,
                }),
            ));
            jobs.push(crate::job::JobRegistration::new(
                crate::ops::bulk::BULK,
                Arc::new(crate::ops::bulk::BulkRunner { actions: self.catalog.bulk_actions() }),
            ));
            jobs.push(crate::job::JobRegistration::new(
                crate::ops::list_exports::CLEAN_FILES,
                Arc::new(crate::ops::list_exports::CleanRunner { registry: registry.clone() }),
            ));
        }
        if let Some(registry) = &self.registry {
            jobs.push(crate::job::JobRegistration::new(
                crate::tenancy::dormant_seeds::SEED_DORMANT,
                crate::tenancy::dormant_seeds::runner(
                    registry.clone(),
                    self.seeds.clone(),
                    self.request_timeout,
                ),
            ));
        }
        if let Some(domains) = &self.domains {
            jobs.push(crate::job::JobRegistration::new(
                crate::tenancy::domains::VERIFY_DOMAINS,
                Arc::new(crate::tenancy::domains::VerifyDomains(domains.clone())),
            ));
        }
        if let Some(moves) = &self.moves {
            jobs.push(crate::job::JobRegistration::new(
                crate::tenancy::moves::MOVE_TENANT,
                Arc::new(crate::tenancy::moves::MoveTenantRunner(moves.clone())),
            ));
        }
        // Job xuất dữ liệu của khách chen vào đúng chỗ này khi đã biết kho file (`register`).
        let exports_at = jobs.len();
        if let Some(runs) = &self.migration_runs {
            jobs.push(crate::job::JobRegistration::new(
                crate::tenancy::migration_runs::MIGRATE_PLACEMENTS,
                Arc::new(crate::tenancy::migration_runs::MigrateRunner(runs.clone())),
            ));
        }
        jobs.extend(self.relocations.jobs());
        if let Some(backups) = &self.backups {
            jobs.push(
                crate::job::JobRegistration::new(
                    crate::backup::scheduled::BACKUP_JOB,
                    Arc::new(crate::backup::scheduled::BackupRunner(backups.clone())),
                )
                .timeout(crate::backup::scheduled::BACKUP_TIMEOUT),
            );
        }
        jobs.extend(self.sandboxes.jobs());
        // Dọn mọi bảng `<module>_throttle` (mọi module, kể cả module tắt): module không phải tự nhớ.
        jobs.push(crate::job::JobRegistration::new(
            crate::throttle::PURGE_THROTTLES,
            Arc::new(crate::throttle::PurgeThrottles),
        ));
        (jobs, exports_at)
    }

    fn client_config(&self) -> Result<Option<crate::module::ClientSection>, Error> {
        let section = crate::ops::client_config::KernelClientConfig {
            public_url: self.public_url.base().ok().map(str::to_owned),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        };
        crate::module::ClientSection::new(&section).map(Some)
    }

    fn subscriptions(&self) -> Vec<crate::event::Subscription> {
        // Tài khoản bị xoá: xoá cờ của người đó.
        self.flags.get().map_or_else(Vec::new, |flags| {
            vec![crate::event::Subscription::new(crate::privacy::USER_DELETED, flags)]
        })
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

    fn tasks(&self) -> Vec<crate::task::Task> {
        match (&self.search, &self.registry) {
            (Some(search), Some(registry)) => {
                vec![crate::search::reindex_task(search.clone(), registry.clone())]
            }
            _ => Vec::new(),
        }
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
        if self.registry.as_ref().is_some_and(|registry| registry.shared_storage().is_some()) {
            schedules.push(crate::ops::list_exports::schedule());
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
        schedules.push(crate::throttle::purge_schedule());
        schedules
    }
}
