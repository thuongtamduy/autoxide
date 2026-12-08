//! Starts every module in registration order and collects what they registered (split out of `mod.rs` by
//! responsibility, code moved only).

use std::sync::Arc;

use super::{ModuleError, Modules};
use crate::database::Database;
use crate::module::{Apis, StartContext};

impl Modules {
    /// Starts each module in registration order, in single-tenant mode on `database`. If a module fails, it
    /// stops and reports that module's name.
    pub fn start(&mut self, database: &Database) -> Result<(), ModuleError> {
        self.start_in(&crate::tenancy::DatabaseRegistry::single(database.clone()))
    }

    /// Like [`start`](Self::start), with the database registry `registry` (the installation's mode, the
    /// placements): the program's database is its control database.
    pub fn start_in(
        &mut self,
        registry: &crate::tenancy::DatabaseRegistry,
    ) -> Result<(), ModuleError> {
        let database = registry.control();
        let work = self.catalog.work_sources();
        let finders = self.catalog.finder_sources();
        let suggestions = self.catalog.suggest_sources();
        let metrics = self.catalog.summary_metrics();
        let exports = self.catalog.export_sources();
        let bulk = self.catalog.bulk_actions();
        let resolvers = self.catalog.code_resolvers();
        let setup = self.catalog.setup_steps();
        let reasons = self.catalog.reason_codes();
        let blocks = self.catalog.blocks();
        let probes = self.catalog.connection_probes();
        let taggables = self.catalog.taggables();
        let shareables = self.catalog.shareables();
        let texts = self.catalog.text_overrides();
        let custom_fields = self.catalog.custom_fields();
        let references = self.catalog.references();
        let mut apis = Apis::default();
        let partners = crate::tenancy::sandbox::PartnerGuard::new(registry.clone());
        let mut counters = std::collections::BTreeMap::new();
        // Gọi sau `configure` của mọi module: thời hạn đọc từ cấu hình.
        self.retention = crate::privacy::RetentionCatalog::new(
            self.modules
                .iter()
                .flat_map(|module| {
                    let name = module.name();
                    module.manifest().retention.into_iter().map(move |policy| (name, policy))
                })
                .collect(),
        );
        // Sổ thời hạn lưu được liệt kê theo trang với khoá `<module>` + tên (`compliance` retention): hai mục
        // trùng tên trong một module làm trang đó lỗi 500 mỗi lần đọc — chặn ngay lúc khởi động, nói rõ chỗ sai.
        let mut seen = std::collections::BTreeSet::new();
        for (module, policy) in self.retention.all() {
            if !seen.insert((*module, policy.name)) {
                return Err(ModuleError(format!(
                    "module `{module}` declares the retention policy `{}` twice \
                     (`Manifest::retention`): each name must be unique within the module",
                    policy.name
                )));
            }
        }
        for module in &mut self.modules {
            let name = module.name();
            let mut context = StartContext {
                module: name,
                registered: crate::module::started::Registered::default(),
                later: Vec::new(),
                database,
                permissions: &self.permissions,
                events: &self.events,
                translations: &self.translations,
                wake: &self.wake,
                apis: &mut apis,
                personal_data: &self.personal_data,
                processors: &self.processors,
                retention: &self.retention,
                resources: &self.resources,
                work: &work,
                finders: &finders,
                suggestions: &suggestions,
                metrics: &metrics,
                exports: &exports,
                bulk: &bulk,
                resolvers: &resolvers,
                setup: &setup,
                reasons: &reasons,
                probes: &probes,
                taggables: &taggables,
                shareables: &shareables,
                texts: &texts,
                custom_fields: &custom_fields,
                references: &references,
                resource_events: &self.resource_events,
                verification: &self.verification,
                tenancy: registry,
                cross_tenant: module.manifest().cross_tenant,
                org_settings: &self.org_settings,
                entitlements: &self.entitlements,
                counters: &mut counters,
                facts: &self.facts,
                analytics: &self.analytics,
                blocks: &blocks,
                automations: &self.automations,
                sync_keep: self.sync_keep,
                partners: &partners,
                sandbox: &self.sandbox,
            };
            module.module_mut().start(&mut context).map_err(|error| {
                ModuleError(format!("module `{name}` failed to start: {error}"))
            })?;
            // Thứ module đăng ký trong `start` giữ cạnh module; kernel đọc từ đó (`started.rs`).
            let registered = std::mem::take(&mut context.registered);
            let later = std::mem::take(&mut context.later);
            drop(context);
            module.started(registered, later);
        }
        let missing = blocks.missing_sources();
        if !missing.is_empty() {
            return Err(ModuleError(format!(
                "blocks {missing:?} are declared `with_data` but their module never registers \
                 block data (`StartContext::block_data`)"
            )));
        }
        apis.fill_later();
        // Module đang tắt (chế độ "nghỉ", bước 70 P9): chỉ phần dữ liệu cá nhân, sau khi mọi module bật
        // đã khởi động — chúng chỉ thấy thứ module bật công bố.
        let dormant_started = crate::module::dormant::start(
            &self.dormant,
            &apis,
            registry,
            &self.translations,
            &self.personal_data,
            self.sync_keep,
        )?;
        self.dormant_subscriptions = dormant_started.subscriptions;
        self.dormant_jobs = dormant_started.jobs;
        let shared_storage = dormant_started.storage;
        self.dns.fill(apis.get::<dyn crate::tenancy::DnsTxtLookup>());
        partners.fill(apis.get::<dyn crate::tenancy::sandbox::SandboxRecipients>());
        self.orgs.fill(apis.get::<dyn crate::tenancy::OrgNodes>());
        self.catalog.history().fill(apis.get::<dyn crate::resource::RecordHistory>());
        self.catalog.text_model().fill(apis.get::<dyn crate::ai::TextModel>());
        self.catalog.signal_topics().fill(apis.contributions::<dyn crate::event::SignalTopics>());
        self.entitlements.fill(apis.get::<dyn crate::entitlement::Entitlements>());
        self.entitlements.catalog().fill(apis.required(), counters);
        // Nơi lưu chung và bộ mở nơi lưu riêng của placement (module `files` công bố).
        // Không module bật nào công bố kho: kho mà module tắt (`files` "nghỉ") tự mở để xoá dữ liệu cá nhân
        // cũng là kho của kernel (xoá khách, bản xuất của khách) — không để file của khách nằm lại.
        let (storage, opener) = match apis.get::<dyn crate::storage::Storage>() {
            Some(storage) => (Some(storage), apis.get::<dyn crate::storage::StorageOpener>()),
            None => {
                shared_storage.map_or((None, None), |(storage, opener)| (Some(storage), opener))
            }
        };
        registry.use_storage(storage, opener);
        // Cấu hình cho giao diện của mọi module: đủ ngay sau khi mọi module đã khởi động.
        self.client_configs.fill(&self.modules);
        // Kho file đã biết: phần đăng ký chờ nó (route, tool, job xuất dữ liệu của kernel; tài liệu của
        // `GET /kernel/client-config`, ghép từ cấu hình trên) chạy bây giờ.
        for module in &mut self.modules {
            module.run_later();
        }
        // Webhook trùng tên trong một module hay giữa hai module: tài liệu chung chỉ có một mục `webhooks`, bản sau
        // sẽ đè bản trước không báo — báo lỗi khởi động thay vì vậy.
        let webhooks =
            crate::http::Routes::webhook_collisions(self.modules.iter().filter_map(|module| {
                module.registered().routes.as_ref().map(|routes| (module.name(), routes))
            }));
        if !webhooks.is_empty() {
            return Err(ModuleError(format!(
                "{}; keep one webhook per name in the whole program",
                webhooks.join("; ")
            )));
        }
        self.apis = apis;
        self.tenancy = Some(registry.clone());
        // Sổ điều hướng (bước 51 P1): nhóm trùng phải khai giống hệt, mục không trùng.
        let navigation = crate::module::navigation::collect(
            self.modules
                .iter()
                .map(|module| (module.name(), module.manifest().navigation))
                .collect(),
        )
        .map_err(|problems| ModuleError(problems.join("; ")))?;
        self.catalog.fill_navigation(navigation);
        // Sau khi MỌI module đã khởi động: tool, job, lịch của module chỉ có từ lúc này.
        self.catalog.fill(&self.modules, self.entitlements.catalog());
        // Tool khai sai thì chương trình dừng khi dựng endpoint MCP (cùng `tools()`); ở đây chỉ để
        // sổ rỗng.
        let mut templates = Vec::new();
        for module in &self.modules {
            for template in module.manifest().unstable.automation_templates {
                if !template.id.starts_with(&format!("{}.", module.name()))
                    || templates.iter().any(|known: &crate::automation::AutomationTemplate| {
                        known.id == template.id
                    })
                {
                    return Err(ModuleError(format!(
                        "automation template `{}` of module `{}` must be named `{}.<name>` and \
                         be declared once",
                        template.id,
                        module.name(),
                        module.name()
                    )));
                }
                templates.push(template);
            }
        }
        self.automations.fill(self.tools().unwrap_or_default(), templates);
        self.fill_sandbox()?;
        let seeds = self.per_module::<dyn crate::tenancy::TenantSeed>()?;
        // Phần cấp khách chạy mọi thứ dưới dạng `TenantSeed`: đóng góp `dyn SampleData` được bọc.
        let samples = self
            .per_module::<dyn crate::tenancy::SampleData>()?
            .into_iter()
            .map(|(name, sample)| {
                (
                    name,
                    Arc::new(crate::tenancy::SampleSeed(sample))
                        as Arc<dyn crate::tenancy::TenantSeed>,
                )
            })
            .collect();
        // Tên module bật / tắt: tạo khách lúc module tắt thì ghi dấu để gieo bù khi bật lại (bước 70 P9).
        self.seeds.fill(
            seeds,
            samples,
            self.modules.iter().map(|module| module.name()).collect(),
            self.dormant.iter().map(|module| module.name()).collect(),
        );
        let migrator = self.migrator().map_err(|error| ModuleError(error.to_string()))?;
        let placements = crate::tenancy::Placements::new(
            registry.clone(),
            self.migrator().map_err(|error| ModuleError(error.to_string()))?,
        );
        // Module đang tắt vẫn thuộc vòng đời khách (chế độ "nghỉ", bước 70 P9): khai báo bảng của nó
        // đi cùng module đang bật.
        let every = || self.modules.iter().chain(&self.dormant);
        let retained = every().flat_map(|module| module.manifest().retained_tables).collect();
        // Cột secret khai thêm: chỉ trên bảng của chính module (`<module>_…`).
        let mut secret_columns = Vec::new();
        for module in every() {
            for (table, column) in module.manifest().secret_columns {
                if !table.starts_with(&format!("{}_", module.name())) {
                    return Err(ModuleError(format!(
                        "module `{}` declares secret column `{table}.{column}` of a table that is not its own",
                        module.name()
                    )));
                }
                secret_columns.push((table, column));
            }
        }
        let mut control_plane = self.control_plane_tables();
        control_plane
            .extend(self.dormant.iter().flat_map(|module| module.manifest().control_plane_tables));
        // Chính sách tách / gộp (bước 38): bảng thuộc chính module, không khai hai lần.
        let mut policies = crate::tenancy::relocate::Policies::collect(
            every().map(|module| (module.name(), module.manifest().relocation)).collect(),
        )
        .map_err(|problems| ModuleError(problems.join("; ")))?;
        // Hook của bước chuyển cần service nên đóng góp trong `start`; module đang nghỉ không `start` nên không có.
        let hooks = self.apis.contributions::<dyn crate::tenancy::SwitchHook>();
        policies.add_switch_hooks(hooks);
        // Hàng đợi của module tắt: chỉ job dọn theo hạn còn chạy ở đó; bước rút hàng đợi chỉ chờ những job đó.
        for module in &self.dormant {
            let kinds = self
                .dormant_jobs
                .iter()
                .filter(|(owner, _)| *owner == module.name())
                .map(|(_, job)| job.kind())
                .collect();
            policies.add_dormant(module.name(), kinds);
        }
        let dormant = crate::module::dormant::migrators(&self.dormant, &self.keys, registry)?;
        // Hook trước khi xoá khách: của module bật (đóng góp trong `start`) rồi của module tắt.
        let mut erase_hooks = self.per_module::<dyn crate::tenancy::BeforeTenantErased>()?;
        erase_hooks.extend(dormant_started.erase_hooks);
        let every_dormant: Vec<&str> = self.dormant.iter().map(|module| module.name()).collect();
        let backup_migrator = self
            .migrator_with(&every_dormant)
            .map_err(|error| ModuleError(error.to_string()))?
            .keyed_on(registry.control());
        self.moves.fill(crate::tenancy::moves::Setup {
            modules: self.names(),
            control_plane,
            migrator,
            backup_migrator,
            placements,
            retained,
            secret_columns,
            policies,
            dormant,
            erase_hooks,
        });
        self.backlog.fill(self.job_modules(), self.events.modules());
        Ok(())
    }
}
