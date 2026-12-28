//! The internal `kernel` module: always registered first (in [`crate::module::Modules::new`]), it holds the
//! tables the whole program shares that belong to no business module — currently `kernel_secrets` (signing
//! keys, [`crate::secret`]). It also reads and publishes the API's public URL ([`crate::public_url`]), serves
//! the registry of installed modules ([`crate::module_catalog`]) and the per-user flags under
//! `/api/v1/me` ([`crate::user_flags`]). Being a module like any other, the table ownership rule,
//! `autoxide backup` / `copy` and `migrate` apply to it just the same.

use std::sync::Arc;

use utoipa_axum::router::OpenApiRouter;

use crate::access::Permission;
use crate::config::{ConfigReader, Invalid};
use crate::error::Error;
use crate::module::{Module, StartContext};
use crate::module_catalog::{self, CatalogState, ModuleCatalog};
use crate::public_url::PublicUrl;
use crate::secret::SecretKey;
use crate::user_flags::{self, UserFlags};

/// Name of the internal module; other modules must not use this name.
mod schema;
mod serve;

pub(crate) const NAME: &str = "kernel";

/// The services that ask the sources contributed by every module.
#[derive(Clone)]
struct Gathered {
    work: crate::ops::work::WorkState,
    find: crate::ops::find::FindState,
    figures: crate::ops::figures::FiguresState,
}

pub(crate) struct KernelModule {
    /// Values of `AUTOXIDE_SECRET_KEY` and `AUTOXIDE_SECRET_KEY_PREVIOUS`; filled at `configure`, shared
    /// with `Migrator`.
    keys: crate::secret::KeyConfig,
    /// Value of `AUTOXIDE_HTTP_PUBLIC_URL`; available after `configure`.
    public_url: PublicUrl,
    /// Module registry, filled by `Modules::start` after all modules have started.
    catalog: ModuleCatalog,
    /// The kernel's outbox; available after `start` (event `kernel.job_retried`).
    outbox: Option<crate::event::Outbox>,
    /// Plan-based entitlements; available after `start` (the navigation registry filters by it).
    entitlements: Option<crate::entitlement::EntitlementsHandle>,
    /// Operational alerts (the checks of all modules, results kept for one minute).
    alerts: Arc<crate::ops::alerts::Alerts>,
    /// Configuration for the UI of all modules, filled together with the module registry.
    client_configs: crate::ops::client_config::ClientConfigs,
    /// The program's database; available after `start` (to read migration status).
    database: Option<crate::database::Database>,
    /// `AUTOXIDE_USER_FLAGS_MAX`; available after `configure`.
    max_flags: u64,
    /// Shared template builder (`AUTOXIDE_TEMPLATE_MAX_BYTES`); published at `start`.
    templates: crate::template::TemplateEngine,
    /// Per-user flags service, shared with `Modules::routes`; filled at `start`.
    flags: user_flags::Handle,
    /// Registry of per-tenant settings of all modules (filled when `Modules` is built).
    tenant_settings: crate::tenancy::settings::Catalog,
    /// Per-tenant settings service; available after `start`.
    settings: Option<Arc<crate::tenancy::settings::SettingsService>>,
    /// Database registry; available after `start` (platform staff set the settings of other tenants).
    registry: Option<crate::tenancy::DatabaseRegistry>,
    /// Per-tenant provider accounts: read connection settings, route webhooks.
    inbound: Option<crate::inbound::InboundWebhooks>,
    /// Seeder for new tenants, covering all modules.
    seeds: crate::tenancy::admin::Seeds,
    /// Tenant management service; available after `start`.
    admin: Option<Arc<crate::tenancy::TenantAdmin>>,
    /// DNS resolver for custom domains (filled after all modules have started).
    dns: crate::tenancy::domains::DnsSlot,
    /// Organization tree for attaching domains to nodes (filled after all modules have started).
    orgs: crate::tenancy::domains::OrgSlot,
    /// Service for a tenant's custom domains; available after `start`.
    domains: Option<Arc<crate::tenancy::TenantDomains>>,
    /// What moving a tenant needs from all modules (filled after all modules have started).
    move_setup: crate::tenancy::moves::MoveSetup,
    /// Service that moves tenants between placements; available after `start`.
    moves: Option<Arc<crate::tenancy::TenantMoves>>,
    /// Split / merge tenants: settings, service, routes, jobs.
    relocations: crate::tenancy::relocate::Wiring,
    /// Test tenants (sandbox).
    sandboxes: crate::tenancy::sandbox::Wiring,
    /// Plans kept as data: the default entitlements provider, its routes, tools and upkeep job.
    plans: crate::entitlement::plans::Wiring,
    /// Bulk import of CSV / Excel files: settings, service, routes, tools, jobs.
    imports: crate::ops::imports::Wiring,
    /// Bulk export of modules' rows to CSV files: settings, service, routes, tools, jobs.
    row_exports: crate::ops::exports::Wiring,
    /// Tenant data export; available after `start`.
    exports: Option<Arc<crate::tenancy::TenantExports>>,
    /// Placement migration through the API; available after `start`.
    migration_runs: Option<Arc<crate::tenancy::migration_runs::MigrationRuns>>,
    /// `AUTOXIDE_TENANCY_EXPORT_RETENTION_DAYS`.
    export_days: i64,
    /// `AUTOXIDE_SOURCE_TIMEOUT_MS`: time limit of one module source (work inbox, find).
    source_timeout: std::time::Duration,
    /// Event stream settings; filled at `configure`.
    stream_config: crate::event::stream::StreamConfig,
    /// `AUTOXIDE_GRAPHQL_*`; filled at `configure`, published at `start` for the HTTP layer.
    graphql: crate::graphql::GraphqlConfig,
    /// SSE event stream hub; available after `start`.
    stream: Option<crate::event::StreamHub>,
    /// Object registry and permission registry (activity of records); available after `start`.
    resources: Option<(crate::resource::ResourceDirectory, crate::access::PermissionCatalog)>,
    /// `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS` (read in the kernel settings): moving a tenant waits this long
    /// for running requests to finish.
    request_timeout: std::time::Duration,
    /// Translations of all modules (translating permission and event descriptions in the module registry); available after `start`.
    translations: crate::i18n::Translations,
    /// Scheduled backup: settings, and the runner available after `start`.
    backup_config: crate::backup::scheduled::BackupConfig,
    backups: Option<Arc<crate::backup::scheduled::ScheduledBackups>>,
    /// Modules that have job / event tables, for `GET /kernel/ops/backlog`.
    backlog: crate::job::backlog::BacklogModules,
    /// `AUTOXIDE_KEY_STORE`: directory of the tenant keys; filled at `configure`.
    key_store: Option<std::path::PathBuf>,
    /// Data keys of every tenant; available after `start`.
    data_keys: Option<crate::security::keys::DataKeys>,
    /// Record shares; available after `start`.
    shares: Option<crate::access::Shares>,
    /// Feature flags service; available after `start`.
    feature_flags: Option<Arc<crate::ops::flags::FlagService>>,
    /// What gathers the sources of every module, built once on first use after `start`: REST and MCP share one instance
    /// (one cache of work counts).
    // `OnceLock`: dựng một lần dù `routes` và `tools` đều hỏi; lần đầu chỉ xảy ra sau khi mọi module đã start.
    gathered: std::sync::OnceLock<Gathered>,
}

impl KernelModule {
    /// What `GET /kernel/ops/backlog` needs; available after `start`.
    fn backlog_state(&self) -> Option<crate::job::backlog_api::BacklogState> {
        let registry = self.registry.clone()?;
        Some(crate::job::backlog_api::BacklogState { registry, modules: self.backlog.clone() })
    }

    pub(crate) fn new(
        catalog: ModuleCatalog,
        client_configs: crate::ops::client_config::ClientConfigs,
        flags: user_flags::Handle,
        keys: crate::secret::KeyConfig,
        tenant_settings: crate::tenancy::settings::Catalog,
        slots: crate::tenancy::Slots,
        backlog: crate::job::backlog::BacklogModules,
    ) -> Self {
        let crate::tenancy::Slots { seeds, dns, orgs, moves: move_setup } = slots;
        KernelModule {
            dns,
            orgs,
            domains: None,
            move_setup,
            moves: None,
            relocations: Default::default(),
            sandboxes: Default::default(),
            plans: Default::default(),
            imports: Default::default(),
            row_exports: Default::default(),
            exports: None,
            migration_runs: None,
            export_days: 30,
            source_timeout: crate::ops::work::SOURCE_TIMEOUT,
            stream_config: Default::default(),
            graphql: Default::default(),
            stream: None,
            resources: None,
            request_timeout: std::time::Duration::from_secs(30),
            keys,
            tenant_settings,
            settings: None,
            registry: None,
            inbound: None,
            seeds,
            admin: None,
            public_url: PublicUrl::default(),
            alerts: Arc::new(crate::ops::alerts::Alerts::new(catalog.clone())),
            entitlements: None,
            outbox: None,
            catalog,
            client_configs,
            database: None,
            max_flags: 500,
            templates: crate::template::TemplateEngine::default(),
            flags,
            translations: crate::i18n::Translations::default(),
            backup_config: crate::backup::scheduled::BackupConfig::default(),
            backups: None,
            backlog,
            key_store: None,
            data_keys: None,
            shares: None,
            feature_flags: None,
            gathered: std::sync::OnceLock::new(),
        }
    }

    /// Tenant data export, only when there is a file storage (module `files`): with no place to write the
    /// export there is no route, tool, job or schedule for it.
    fn live_exports(&self) -> Option<&Arc<crate::tenancy::TenantExports>> {
        let storage =
            self.registry.as_ref().is_some_and(|registry| registry.shared_storage().is_some());
        self.exports.as_ref().filter(|_| storage)
    }

    /// The daily check of verified domains, where there are any (`multi` mode).
    fn recheck_schedule(&self) -> Option<crate::job::Schedule> {
        let multi = self.domains.as_ref().is_some_and(|domains| domains.multi_tenant());
        multi.then(crate::tenancy::domains::recheck_schedule)
    }

    fn catalog_state(&self) -> Option<CatalogState> {
        let database = self.database.clone()?;
        Some(CatalogState {
            catalog: self.catalog.clone(),
            database,
            translations: self.translations.clone(),
        })
    }

    /// Available after `start` (needs plan entitlements).
    fn navigation_state(&self) -> Option<crate::ops::navigation::NavigationState> {
        Some(crate::ops::navigation::NavigationState {
            catalog: self.catalog.clone(),
            entitlements: self.entitlements.clone()?,
            translations: self.translations.clone(),
        })
    }
}

impl Module for KernelModule {
    fn manifest(&self) -> crate::module::Manifest {
        crate::module::Manifest::new(
            NAME,
            "The core: tenants and their databases, domains, settings, the module catalog, \
         navigation, background jobs and the shared tools of every module.",
        )
        .migrations(migrations)
        .relocation(
            crate::tenancy::relocate::kernel_relocation()
                // Job của cả database điều khiển: không theo khách nào khi tách / gộp.
                .ephemeral_jobs(&[
                    crate::tenancy::domains::RECHECK_DOMAINS,
                    crate::tenancy::control_events::RECORD_TENANT_EVENT,
                ]),
        )
        .no_content(crate::contracts::content::ContentField::never_the_rest(
            "Settings of the installation and its tenants, and commands passed on to other modules, which declare \
             what they keep.",
        ))
        // Bảng của kernel đã chuyển sang lớp `db`: kiểm với schema thật lúc khởi động như record của module.
        .records([
            crate::db::RecordInfo::of::<crate::ops::user_flags::FlagRow>(),
            crate::db::RecordInfo::of::<crate::ops::request_log::LogRow>(),
            crate::db::RecordInfo::of::<crate::tenancy::sandbox::entity::SandboxRow>(),
            crate::db::RecordInfo::of::<crate::tenancy::sandbox::mailbox::MessageRow>(),
            crate::db::RecordInfo::of::<crate::tenancy::sandbox::LinkRow>(),
            crate::db::RecordInfo::of::<crate::tenancy::settings::SettingRow>(),
            crate::db::RecordInfo::of::<crate::tenancy::migration_runs::RunRow>(),
            crate::db::RecordInfo::of::<crate::tenancy::domains::DomainRow>(),
            crate::db::RecordInfo::of::<crate::tenancy::exports::ExportRow>(),
            crate::db::RecordInfo::of::<crate::access::share::ShareRow>(),
            crate::db::RecordInfo::of::<crate::tenancy::admin::TenantRow>(),
            crate::db::RecordInfo::of::<crate::tenancy::admin::PlacementRow>(),
            crate::db::RecordInfo::of::<crate::entitlement::plans::rows::PlanRow>(),
            crate::db::RecordInfo::of::<crate::entitlement::plans::rows::TenantPlanRow>(),
            crate::db::RecordInfo::of::<crate::entitlement::plans::rows::UsageRow>(),
            crate::db::RecordInfo::of::<crate::entitlement::plans::rows::HoldRow>(),
            crate::db::RecordInfo::of::<crate::entitlement::plans::rows::UsageRecordRow>(),
            crate::db::RecordInfo::of::<crate::ops::flags::rows::SystemFlagRow>(),
            crate::db::RecordInfo::of::<crate::ops::flags::rows::TenantFlagRow>(),
            crate::db::RecordInfo::of::<crate::ops::imports::rows::ImportRunRow>(),
            crate::db::RecordInfo::of::<crate::ops::imports::rows::ChunkRow>(),
            crate::db::RecordInfo::of::<crate::ops::imports::rows::ErrorRow>(),
            crate::db::RecordInfo::of::<crate::ops::exports::rows::ExportRunRow>(),
            crate::db::RecordInfo::of::<crate::job::runs::JobRunRow>(),
            crate::db::RecordInfo::of::<crate::event::deliveries::DeliveryRow>(),
            crate::db::RecordInfo::of::<crate::inbound::DeliveryRow>(),
        ])
        .control_plane_tables(
            // Khoá ký gốc của bản cài và sổ khách / vị trí dữ liệu / tên miền.
            [
                "kernel_secrets",
                "kernel_tenants",
                "kernel_placements",
                "kernel_tenant_domains",
                "kernel_tenant_moves",
                "kernel_tenant_exports",
                "kernel_migration_runs",
                "kernel_relocations",
                "kernel_backups",
                "kernel_dormant_seeds",
                "kernel_plans",
                "kernel_tenant_plans",
                "kernel_usage",
                "kernel_usage_holds",
                "kernel_usage_records",
                "kernel_flags",
            ],
        )
        .permissions([
            module_catalog::MODULES_READ,
            TENANTS_OPERATE,
            crate::tenancy::SETTINGS_MANAGE,
            crate::tenancy::TENANTS_READ,
            crate::tenancy::TENANTS_MANAGE,
            crate::tenancy::PLACEMENTS_READ,
            crate::tenancy::DOMAINS_MANAGE,
            crate::tenancy::TENANTS_MOVE,
            crate::tenancy::TENANTS_RELOCATE,
            crate::tenancy::RELOCATIONS_REQUEST,
            crate::tenancy::SANDBOXES_READ,
            crate::tenancy::SANDBOXES_MANAGE,
            crate::tenancy::DATA_EXPORT,
            crate::tenancy::TENANTS_DELETE,
            crate::job::runs::JOBS_READ,
            crate::job::runs::JOBS_MANAGE,
            crate::ops::request_log::DEVTOOLS_READ,
            crate::ops::request_log::DEVTOOLS_MANAGE,
            crate::job::backlog_api::OPS_READ,
            crate::entitlement::plans::PLANS_READ,
            crate::entitlement::plans::PLANS_MANAGE,
            crate::entitlement::plans::USAGE_READ,
            crate::ops::flags::FLAGS_READ,
            crate::ops::flags::FLAGS_MANAGE,
            crate::ops::flags::FLAGS_ROLLOUT,
            crate::ops::imports::IMPORTS_MANAGE,
            crate::ops::exports::EXPORTS_MANAGE,
        ])
        .events([
            crate::tenancy::settings::SETTING_CHANGED,
            crate::job::runs::JOB_RETRIED,
            crate::job::runs::JOB_FINISHED,
            crate::job::dead_letter::DELIVERY_RETRIED,
            crate::ops::approvals::APPROVAL_DECIDED,
            crate::ops::shares::SHARE_GRANTED,
            crate::ops::shares::SHARE_REVOKED,
            crate::privacy::SENSITIVE_DATA_READ,
            crate::tenancy::admin::TENANT_CREATED,
            crate::tenancy::admin::TENANT_UPDATED,
            crate::tenancy::domains::DOMAIN_ADDED,
            crate::tenancy::domains::DOMAIN_VERIFIED,
            crate::tenancy::domains::DOMAIN_REVOKED,
            crate::tenancy::domains::DOMAIN_FAILED,
            crate::tenancy::domains::DOMAIN_UPDATED,
            crate::tenancy::moves::TENANT_MOVED,
            crate::tenancy::relocate::RELOCATION_STARTED,
            crate::tenancy::relocate::RELOCATION_FINISHED,
            crate::tenancy::relocate::RELOCATION_FAILED,
            crate::tenancy::relocate::STRAY_UNITS_ATTACHED,
            crate::tenancy::erasure::TENANT_DELETED,
            crate::tenancy::sandbox::SANDBOX_CREATED,
            crate::tenancy::sandbox::SANDBOX_EXTENDED,
            crate::tenancy::sandbox::SANDBOX_DELETED,
            crate::tenancy::exports::TENANT_EXPORT_REQUESTED,
            crate::tenancy::exports::TENANT_EXPORT_ACCESSED,
            crate::tenancy::exports::TENANT_EXPORT_CANCELLED,
            crate::entitlement::plans::PLAN_CHANGED,
            crate::entitlement::plans::TENANT_PLAN_CHANGED,
            crate::ops::flags::FLAG_CHANGED,
            crate::ops::flags::TENANT_FLAG_CHANGED,
            crate::ops::imports::IMPORT_CREATED,
            crate::ops::imports::IMPORT_FINISHED,
            crate::ops::imports::IMPORT_CANCELLED,
            crate::ops::exports::EXPORT_CREATED,
            crate::ops::exports::EXPORT_FINISHED,
            crate::ops::exports::EXPORT_DOWNLOADED,
            crate::ops::exports::EXPORT_DELETED,
        ])
        .limits([
            crate::entitlement::API_REQUESTS,
            crate::http::tenant_rate_limit::API_RATE,
            crate::tenancy::SANDBOXES_LIMIT,
        ])
        .tenant_settings([crate::tenancy::PUBLIC_URL, crate::tenancy::sandbox::WEBHOOK_URLS])
        .navigation(navigation())
        // Nhập hàng loạt: lượt và lỗi dòng giữ `AUTOXIDE_IMPORT_RETENTION_DAYS` ngày (job dọn theo từng khách, tự hoãn
        // mỗi ngày).
        .retention(self.imports.retention_policies())
        // Giá trị lọc của lượt xuất có thể là dữ liệu cá nhân, và mất cùng lượt: không chép vào bản xuất dữ liệu khách.
        .secret_columns([("kernel_exports", "filters")])
        .retention([self.row_exports.retention_policy()])
        // Nội dung lệnh của agent chờ duyệt (người nhận, bcc…): job dọn của từng khách, tự hoãn mỗi ngày.
        .retention([crate::ops::approvals::retention_policy()])
        .retention([crate::inbound::retention_policy()])
        // Lịch phụ thuộc tên miền riêng và kho file: manifest được đọc lại sau `start`.
        .schedules(self.schedules())
        .schedules(self.recheck_schedule())
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        let secret = match crate::secret::read_setting(reader) {
            // Chế độ `multi` bắt buộc khoá gốc ngoài database: nhiều khách chung một bản
            // cài thì khoá nằm trong database không bảo vệ được bản backup của khách nào.
            Ok(None) if multi_tenant(reader) => reader.reject(
                &crate::secret::SECRET_KEY,
                "is required when AUTOXIDE_TENANCY_MODE=multi: secrets of every tenant are \
                 encrypted with it, and a key kept in the database does not protect a backup. \
                 Generate one with `openssl rand -base64 48` and back it up apart from the database",
            ),
            // Production (cùng cách nhận biết như HSTS mặc định: URL công khai `https://`): khoá gốc nằm trong database
            // thì đi theo mọi bản sao lưu — ai có bản sao lưu mở được mọi secret đã mã hoá.
            Ok(None) if production(reader) => reader.reject(
                &crate::secret::SECRET_KEY,
                "is required in production (AUTOXIDE_HTTP_PUBLIC_URL starts with `https://`): \
                 without it the root key is kept in the database, so every backup holds the key to \
                 the secrets stored encrypted. Generate one with `openssl rand -base64 48`, set the \
                 same value on every server and keep a copy apart from the database and its backups",
            ),
            other => other,
        };
        let previous = crate::secret::read_previous(reader);
        let public_url = crate::public_url::read_setting(reader);
        let max_flags = user_flags::read_setting(reader);
        let template_bytes = crate::template::read_setting(reader);
        let export_days = reader.get_with(&crate::tenancy::exports::EXPORT_RETENTION_DAYS, |raw| {
            crate::config::parse_in_range(raw, 1i64, 365)
        });
        let stream_config = crate::event::stream::StreamConfig::read(reader);
        let graphql = crate::graphql::read_settings(reader);
        let relocation_drain = crate::tenancy::relocate::Wiring::read(reader);
        let sandbox = crate::tenancy::sandbox::Wiring::read(reader);
        let imports = crate::ops::imports::ImportSettings::read(reader);
        let row_exports = crate::ops::exports::ExportSettings::read(reader);
        let source_timeout = crate::ops::work::read_source_timeout(reader);
        let backup_config = crate::backup::scheduled::BackupConfig::read(reader);
        let provider_bytes = crate::contracts::provider::read_setting(reader);
        let key_store = crate::security::keys::read_key_store(reader);
        if let Some(seconds) = request_timeout(reader) {
            self.request_timeout = std::time::Duration::from_secs(seconds);
        }
        self.backup_config = backup_config?;
        crate::contracts::provider::set_max_response_bytes(provider_bytes?);
        self.keys.set(secret?, previous?);
        self.key_store = key_store?;
        self.public_url = public_url?;
        self.max_flags = max_flags?;
        self.templates = crate::template::TemplateEngine::new(template_bytes?);
        self.export_days = export_days?;
        self.source_timeout = source_timeout?;
        self.stream_config = stream_config?;
        self.graphql = graphql?;
        self.relocations.set(relocation_drain?);
        self.sandboxes.set(sandbox?);
        self.imports.set(imports?);
        self.row_exports.set(row_exports?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        self.resources = Some((context.resources(), context.permissions().clone()));
        self.database = Some(context.database().clone());
        self.translations = context.translations().clone();
        self.entitlements = Some(context.entitlements());
        self.outbox = Some(context.outbox()?);
        let shares = crate::access::Shares::new(context.shareables(), context.outbox()?);
        context.provide::<crate::access::Shares>(Arc::new(shares.clone()))?;
        self.shares = Some(shares);
        // Đọc dữ liệu nhạy cảm có audit.
        context.provide::<crate::privacy::SensitiveReads>(Arc::new(
            crate::privacy::SensitiveReads::new(context.outbox()?),
        ))?;
        // Stream event SSE: một hub mỗi tiến trình; `serve` đóng nó khi tắt.
        let hub = crate::event::StreamHub::new(self.stream_config.clone(), context.event_catalog());
        self.stream = Some(hub.clone());
        context.provide::<crate::event::StreamHub>(Arc::new(hub))?;
        context.provide::<crate::graphql::GraphqlConfig>(Arc::new(self.graphql.clone()))?;
        // Yêu cầu duyệt của agent vào hộp việc của người quyết được.
        context.contribute::<dyn crate::ops::work::WorkSource>(Arc::new(
            crate::ops::approvals::ApprovalsWork(crate::ops::approvals::ApprovalsState {
                outbox: context.outbox()?,
                permissions: Some(context.permissions().clone()),
                resources: None,
            }),
        ))?;
        let flags = Arc::new(UserFlags::new(self.max_flags));
        // Phần xuất dữ liệu cá nhân của kernel: cờ giao diện, yêu cầu duyệt do agent của người đó xin, các lượt
        // nhập, các lượt xuất.
        context.contribute::<dyn crate::privacy::PersonalData>(personal(
            flags.clone(),
            context.tenancy(),
        ))?;
        // Người không có tài khoản: nội dung lệnh chờ duyệt nêu email, số điện thoại hay bản ghi của họ.
        context.contribute::<dyn crate::privacy::SubjectData>(Arc::new(
            crate::ops::approvals::ApprovalSubjects,
        ))?;
        self.flags.fill(flags);
        // Feature flag: danh mục đã dựng từ manifest của mọi module; dịch vụ gắn vào handle mà module khác nhận.
        let feature_flags = Arc::new(crate::ops::flags::FlagService::new(
            context.flags().catalog(),
            context.tenancy().clone(),
            context.outbox()?,
            std::time::Duration::from_secs(context.tenancy().config().cache_seconds),
        ));
        context.flags().fill_service(feature_flags.clone());
        self.feature_flags = Some(feature_flags);
        let key = self.keys.key_for(context.database());
        // Khoá dữ liệu của mọi khách: audit ký chuỗi băm, trường nhạy cảm mã hoá.
        let data_keys = crate::security::keys::DataKeys::new(key.clone(), self.key_store.clone());
        self.data_keys = Some(data_keys.clone());
        context.provide::<crate::security::keys::DataKeys>(Arc::new(data_keys.clone()))?;
        // Sổ database mở URL placement đã mã hoá bằng khoá gốc này.
        context.tenancy().use_secret_key(key.clone());
        let settings = Arc::new(crate::tenancy::settings::SettingsService::new(
            self.tenant_settings.clone(),
            key.clone(),
            context.outbox()?,
            std::time::Duration::from_secs(context.tenancy().config().cache_seconds),
        ));
        self.registry = Some(context.tenancy().clone());
        self.settings = Some(settings.clone());
        // Cài đặt khách không module nào còn khai (module đã gỡ): lệnh `autoxide tenant settings prune` tìm và xoá.
        context.provide::<crate::tenancy::settings::StaleTenantSettings>(Arc::new(
            crate::tenancy::settings::StaleTenantSettings::new(
                settings.clone(),
                context.tenancy().clone(),
            ),
        ))?;
        let accounts =
            crate::provider::ProviderAccounts::new(settings.clone(), context.tenancy().clone());
        context.provide::<crate::provider::ProviderAccounts>(Arc::new(accounts))?;
        let inbound = crate::inbound::InboundWebhooks::new(
            context.tenancy().clone(),
            context.entitlements(),
            key.clone(),
            self.public_url.clone(),
        );
        self.inbound = Some(inbound.clone());
        context.provide::<crate::inbound::InboundWebhooks>(Arc::new(inbound))?;
        let admin = Arc::new(
            crate::tenancy::TenantAdmin::new(
                context.tenancy().clone(),
                self.seeds.clone(),
                context.outbox()?,
            )
            .with_entitlements(context.entitlements())
            .with_setup(self.move_setup.clone())
            .with_data_keys(data_keys),
        );
        self.admin = Some(admin.clone());
        self.sandboxes.start(context, admin.clone())?;
        self.plans.start(context)?;
        self.imports.start(context)?;
        self.row_exports.start(context)?;
        context.provide::<crate::tenancy::TenantAdmin>(admin)?;
        let platform_host =
            self.public_url.base().ok().and_then(crate::tenancy::domains::host_of_url);
        let domains = Arc::new(crate::tenancy::TenantDomains::new(
            context.tenancy().clone(),
            context.outbox()?,
            self.dns.clone(),
            self.orgs.clone(),
            platform_host.clone(),
        ));
        self.domains = Some(domains.clone());
        // Link riêng của khách trong mail chỉ trỏ được tới host khách sở hữu.
        let trust = crate::tenancy::settings::LinkTrust::new(
            Some(context.tenancy().clone()),
            platform_host,
        );
        settings.use_link_trust(trust.clone());
        let links = crate::tenancy::SiteLinks::new(settings.clone()).with_trust(trust);
        context.provide::<crate::tenancy::SiteLinks>(Arc::new(links))?;
        context.provide::<crate::tenancy::TenantDomains>(domains.clone())?;
        let moves = Arc::new(crate::tenancy::TenantMoves::new(
            context.tenancy().clone(),
            self.move_setup.clone(),
            context.outbox()?,
            context.jobs(),
            self.request_timeout,
            context.translations().clone(),
        ));
        self.moves = Some(moves.clone());
        context.provide::<crate::tenancy::TenantMoves>(moves)?;
        self.relocations.start(
            context,
            self.move_setup.clone(),
            key.clone(),
            self.seeds.clone(),
            self.request_timeout,
            self.settings.clone(),
        )?;
        let exports = Arc::new(crate::tenancy::TenantExports::new(
            context.tenancy().clone(),
            self.move_setup.clone(),
            context.jobs(),
            context.outbox()?,
            self.export_days,
        ));
        self.exports = Some(exports.clone());
        context.provide::<crate::tenancy::TenantExports>(exports)?;
        let backups = Arc::new(crate::backup::scheduled::ScheduledBackups::new(
            context.tenancy().clone(),
            self.move_setup.clone(),
            self.backup_config,
        ));
        self.backups = Some(backups.clone());
        context.provide::<crate::backup::scheduled::ScheduledBackups>(backups)?;
        let runs = Arc::new(crate::tenancy::migration_runs::MigrationRuns::new(
            context.tenancy().clone(),
            self.move_setup.clone(),
            context.jobs(),
        ));
        self.migration_runs = Some(runs.clone());
        context.provide::<crate::tenancy::PlacementMigrationQueue>(Arc::new(
            crate::tenancy::PlacementMigrationQueue::new(runs),
        ))?;
        // Một hệ cài đặt: cùng dịch vụ, thêm phạm vi theo cây, cache và luật chéo.
        context.provide::<crate::tenancy::SettingSystem>(Arc::new(
            crate::tenancy::SettingSystem::new(settings.clone(), context.org_settings()),
        ))?;
        context.provide::<dyn crate::tenancy::TenantSettings>(settings)?;
        context.provide::<SecretKey>(Arc::new(key))?;
        context.provide::<crate::template::TemplateEngine>(Arc::new(self.templates.clone()))?;
        context.provide::<PublicUrl>(Arc::new(self.public_url.clone()))?;
        self.register(context)?;
        let recheck = crate::tenancy::domains::RecheckDomains(domains);
        context.job(crate::job::JobRegistration::new(
            crate::tenancy::domains::RECHECK_DOMAINS,
            Arc::new(recheck),
        ))?;
        // Event của khách ở placement khác, ghi nợ trong transaction ở database điều khiển.
        let owed = crate::tenancy::control_events::ControlEvents::new(
            context.tenancy().clone(),
            context.outbox()?,
        );
        context.job(owed.registration())
    }
}

/// The kernel's personal data of one user, one wrapper per kind of record.
type KernelPersonal = crate::ops::exports::WithExports<
    crate::ops::imports::WithImports<crate::ops::approvals::WithApprovals<UserFlags>>,
>;

/// What the kernel holds about one user — the interface flags, the approval requests their agents raised, their bulk
/// imports and exports — as one part: a module contributes and subscribes once.
fn personal(
    flags: Arc<UserFlags>,
    databases: crate::tenancy::DatabaseRegistry,
) -> Arc<KernelPersonal> {
    let approvals = Arc::new(crate::ops::approvals::WithApprovals(flags));
    let inner = Arc::new(crate::ops::imports::WithImports(approvals));
    Arc::new(crate::ops::exports::WithExports { inner, databases })
}

/// The menu of the kernel module.
fn navigation() -> crate::module::navigation::Navigation {
    use crate::module::navigation::{MobilePlacement, NavGroup, NavItem, Navigation};
    use crate::tenancy::{PLACEMENTS_READ, TENANTS_READ};
    Navigation::default()
        .group(NavGroup::new("home", "Home", "home", 10))
        .group(NavGroup::new("settings", "Settings", "gear", 110))
        .group(NavGroup::new("platform", "Platform", "server", 200).platform())
        .item(
            NavItem::new("home.dashboard", "home", "Overview", 10)
                .mobile(MobilePlacement::Primary, 10),
        )
        .item(
            NavItem::new("home.work", "home", "Work and activity", 20)
                .counter("work")
                .mobile(MobilePlacement::Primary, 20),
        )
        .item(NavItem::new("settings.general", "settings", "General", 10).permissions(&[
            crate::ops::module_catalog::MODULES_READ,
            crate::tenancy::SETTINGS_MANAGE,
        ]))
        .item(
            NavItem::new("platform.tenants", "platform", "Tenants", 10)
                .permissions(&[TENANTS_READ]),
        )
        .item(
            NavItem::new("platform.fleet", "platform", "Databases", 40)
                .permissions(&[PLACEMENTS_READ])
                .mobile(MobilePlacement::Hidden, 40),
        )
        .item(
            NavItem::new("platform.health", "platform", "Health", 50).permissions(&[TENANTS_READ]),
        )
}

/// The kernel module's migrations, in order.
pub(crate) fn migrations() -> Vec<Box<dyn crate::migration::Migration>> {
    vec![
        Box::new(schema::CreateKernel),
        Box::new(schema::AddTenantLease),
        Box::new(schema::ApprovalPendingUnique),
        Box::new(schema::DeadDeliveriesPage),
        Box::new(schema::TenantPath),
        Box::new(schema::RequestLogAccess),
        Box::new(schema::RetainedDataKeys),
        Box::new(schema::ShareLifecycle),
        Box::new(schema::RelocationMerges),
        Box::new(schema::ImportErrorParams),
        Box::new(schema::RowExports),
        Box::new(schema::RowExportFilters),
        Box::new(crate::inbound::InboundDeliveries),
    ]
}

/// Staff of the platform tenant enter another tenant with the `Autoxide-Tenant` header. Permissions
/// keep the same permission names they already have in the target tenant.
pub(crate) const TENANTS_OPERATE: Permission = Permission::new(
    "kernel.tenants.operate",
    "Act inside another tenant with the header `Autoxide-Tenant` (platform staff only: it works \
     only for accounts of the platform tenant).",
)
.with_risk(crate::access::Risk::SensitiveData);

/// `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`, already read by the kernel settings (read before modules).
fn request_timeout(reader: &ConfigReader<'_>) -> Option<u64> {
    reader
        .values()
        .iter()
        .find(|value| value.setting.name == "AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS")
        .and_then(|value| value.display_value().trim().parse().ok())
}

/// The server runs in production: its public URL (`AUTOXIDE_HTTP_PUBLIC_URL`) is `https://` — the same test that turns
/// HSTS on by default. A development machine has no public URL or an `http://` one.
//
// Đứng sau proxy (`AUTOXIDE_HTTP_CLIENT_IP_HEADER`) hay bind `0.0.0.0` không tính là production: test và ảnh Docker
// `demo` dùng cả hai; đường triển khai chính thức (`compose.yml`, Secret Kubernetes, systemd) đã bắt buộc
// `AUTOXIDE_SECRET_KEY`.
fn production(reader: &ConfigReader<'_>) -> bool {
    reader.configured(&crate::public_url::PUBLIC_URL).is_some_and(crate::public_url::is_https)
}

/// The kernel settings (read before modules) set `AUTOXIDE_TENANCY_MODE=multi`.
fn multi_tenant(reader: &ConfigReader<'_>) -> bool {
    reader.values().iter().any(|value| {
        value.setting.name == "AUTOXIDE_TENANCY_MODE" && value.display_value().trim() == "multi"
    })
}
