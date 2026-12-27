//! The part of the registry that collects every module's declarations for the running program: deprecated
//! endpoints, MCP tools, resources and prompts, worker, event dispatcher, tasks, routes, migrator... (split
//! out of `mod.rs` by responsibility, code moved only).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::http::Routes;

use crate::event::catch_ups::CatchUps;
use crate::event::{Dispatcher, EventCatalog, Subscription};
use crate::i18n::Translations;
use crate::job::catch_up::CatchUp;
use crate::job::each_tenant::{EACH_TENANT, EachTenant};
use crate::job::worker::Gate;
use crate::job::{JobHandler, Sweeps, Worker};
use crate::migration::{MigrationError, Migrator, ModuleMigrations};

use super::{Loaded, ModuleError, Modules};

/// `(module, job kind)` of the modules among `modules` that named one in `Manifest::after_missed_events`.
fn named_catch_ups(modules: &[Loaded]) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
    modules
        .iter()
        .filter_map(|module| Some((module.name(), module.manifest().after_missed_events?)))
}

impl Modules {
    /// Deprecated endpoints of every module: `(module name, declaration)`. Does not include deprecated tools
    /// (they go with the tool, see [`tools`](Self::tools)).
    pub fn deprecations(&self) -> Vec<(&'static str, crate::http::Deprecation)> {
        self.modules
            .iter()
            .flat_map(|module| {
                let name = module.name();
                module
                    .manifest()
                    .deprecations
                    .into_iter()
                    .filter(|deprecation| !deprecation.is_tool())
                    .map(move |deprecation| (name, deprecation))
            })
            .collect()
    }

    /// The headers modules add to the CORS answers ([`Manifest::cors_request_headers`](crate::module::Manifest),
    /// `cors_response_headers`).
    pub fn cors_headers(&self) -> crate::http::CorsHeaders {
        let mut headers = crate::http::CorsHeaders::default();
        for manifest in self.modules.iter().map(|module| module.manifest()) {
            headers.request.extend(manifest.cors_request_headers);
            headers.response.extend(manifest.cors_response_headers);
        }
        headers
    }

    /// MCP tools of every module, full name `<module>.<name>`. Call after
    /// [`start`](Self::start). A wrong declaration (a badly formed or duplicate name, an input that is not an
    /// object, a permission nobody declares) is a startup error.
    pub fn tools(&self) -> Result<Vec<crate::mcp::Tool>, ModuleError> {
        let mut tools = Vec::new();
        let mut problems = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for module in &self.modules {
            let name = module.name();
            let declared = module.registered().tools.clone();
            let short: Vec<String> = declared.iter().map(|tool| tool.name().to_owned()).collect();
            let deprecated: Vec<crate::http::Deprecation> = module
                .manifest()
                .deprecations
                .into_iter()
                .filter(|deprecation| deprecation.is_tool())
                .collect();
            // Tool deprecated và tool dùng thay phải có trong `tools()` của chính module.
            for deprecation in &deprecated {
                for (role, tool) in
                    [("deprecation", deprecation.tool), ("successor", deprecation.successor)]
                {
                    if let Some(tool) = tool
                        && !short.iter().any(|known| known == tool)
                    {
                        problems.push(format!(
                            "module `{name}` declares a tool {role} `{tool}`, but it has no such \
                             tool in StartContext::tools"
                        ));
                    }
                }
            }
            let experimental =
                module.manifest().stability == crate::module::Stability::Experimental;
            for tool in declared {
                let mut tool = tool.qualify(name).experimental(experimental);
                if let Some(deprecation) = deprecated.iter().find(|deprecation| {
                    deprecation.tool.is_some_and(|short| tool.name() == format!("{name}.{short}"))
                }) {
                    tool = tool.deprecated(crate::mcp::ToolDeprecation {
                        since: deprecation.since.to_owned(),
                        sunset: deprecation.sunset.map(str::to_owned),
                        successor: deprecation
                            .successor
                            .map(|successor| format!("{name}.{successor}")),
                    });
                }
                problems.extend(tool.problems(name));
                // Tool trạng thái / huỷ của việc nền phải là tool của chính module (task gọi chúng thay người gọi).
                if let Some(background) = tool.background() {
                    for follow in
                        std::iter::once(background.status_tool()).chain(background.cancel_tool())
                    {
                        if !short.iter().any(|known| known == follow) {
                            problems.push(format!(
                                "tool `{}` runs in the background with tool `{follow}`, which module \
                                 `{name}` does not declare",
                                tool.name()
                            ));
                        }
                        // Task gọi tool trạng thái / huỷ thay người gọi nên client không thấy cảnh báo
                        // deprecation của chúng; tới hạn bỏ thì task hỏng. Bắt người viết module trỏ
                        // `Background` sang tool dùng thay trước (tool bắt đầu cũng deprecated thì được).
                        let follow_deprecated =
                            deprecated.iter().any(|deprecation| deprecation.tool == Some(follow));
                        if follow_deprecated && tool.deprecation().is_none() {
                            problems.push(format!(
                                "tool `{}` runs in the background with tool `{follow}`, which is \
                                 deprecated: point its `Background` at the successor",
                                tool.name()
                            ));
                        }
                    }
                }
                for permission in tool.permissions().chain(tool.also_required().iter().copied()) {
                    if !self.permissions.contains(permission.name()) {
                        problems.push(format!(
                            "tool `{}` requires permission `{}`, which no module declares",
                            tool.name(),
                            permission.name()
                        ));
                    }
                }
                if !seen.insert(tool.name().to_owned()) {
                    problems.push(format!("tool `{}` is declared twice", tool.name()));
                }
                tools.push(tool);
            }
        }
        if problems.is_empty() { Ok(tools) } else { Err(ModuleError(problems.join("; "))) }
    }

    /// MCP resources of every module, full URI `autoxide://<module>/<path>`. Call after
    /// [`start`](Self::start). A wrong declaration (a badly formed or duplicate path, a missing permission
    /// declaration, a permission nobody declares) is a startup error.
    pub fn mcp_resources(&self) -> Result<Vec<crate::mcp::McpResource>, ModuleError> {
        let mut resources = Vec::new();
        let mut problems = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for module in &self.modules {
            let name = module.name();
            for resource in module.registered().mcp_resources.clone() {
                let resource = resource.qualify(name);
                problems.extend(resource.problems(name));
                if let Some(permission) = resource.permission()
                    && !self.permissions.contains(permission.name())
                {
                    problems.push(format!(
                        "resource `{}` requires permission `{}`, which no module declares",
                        resource.uri(),
                        permission.name()
                    ));
                }
                if !seen.insert(resource.uri().to_owned()) {
                    problems.push(format!("resource `{}` is declared twice", resource.uri()));
                }
                resources.push(resource);
            }
        }
        if problems.is_empty() { Ok(resources) } else { Err(ModuleError(problems.join("; "))) }
    }

    /// MCP prompts of every module, full name `<module>.<name>`. Call after
    /// [`start`](Self::start). A wrong declaration (a badly formed or duplicate name, `uses` pointing to a
    /// tool not present in the same module's `StartContext::tools`) is a startup error.
    pub fn prompts(&self) -> Result<Vec<crate::mcp::Prompt>, ModuleError> {
        let mut prompts = Vec::new();
        let mut problems = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for module in &self.modules {
            let name = module.name();
            let declared = module.registered().prompts.clone();
            if declared.is_empty() {
                continue;
            }
            let tools = module.registered().tools.clone();
            for prompt in declared {
                let mut used = Vec::new();
                for short in prompt.uses_short() {
                    match tools.iter().find(|tool| tool.name() == *short) {
                        Some(tool) => used.push(tool.clone().qualify(name)),
                        None => problems.push(format!(
                            "prompt `{name}.{}` uses tool `{short}`, but module `{name}` has no \
                             such tool in StartContext::tools",
                            prompt.name()
                        )),
                    }
                }
                let prompt = prompt.qualify(name, used);
                problems.extend(prompt.problems(name));
                if !seen.insert(prompt.name().to_owned()) {
                    problems.push(format!("prompt `{}` is declared twice", prompt.name()));
                }
                prompts.push(prompt);
            }
        }
        if problems.is_empty() { Ok(prompts) } else { Err(ModuleError(problems.join("; "))) }
    }

    /// Names of the experimental-tier modules that are running - for the HTTP layer to mark their operations.
    pub fn experimental(&self) -> Vec<&'static str> {
        self.modules
            .iter()
            .filter(|module| module.manifest().stability == crate::module::Stability::Experimental)
            .map(|module| module.name())
            .collect()
    }

    /// Name and one-sentence description (`Manifest::new`) of every module, in registration order - for
    /// `/llms.txt`.
    pub fn descriptions(&self) -> Vec<(&'static str, &'static str)> {
        self.modules.iter().map(|module| (module.name(), module.manifest().description)).collect()
    }

    /// Control-plane tables of every module (including `kernel`), in registration order.
    pub fn control_plane_tables(&self) -> Vec<&'static str> {
        self.modules.iter().flat_map(|module| module.manifest().control_plane_tables).collect()
    }

    /// Error message translations of the kernel and every module.
    pub fn translations(&self) -> &Translations {
        &self.translations
    }

    /// Every kind of event of the registered modules.
    pub fn events(&self) -> &EventCatalog {
        &self.events
    }

    /// A worker that runs the jobs of every module on every database of the database registry, `concurrency`
    /// jobs at once per module. Call after [`start`](Self::start). A wrong declaration (a job kind not
    /// belonging to the declaring module, two runners for one kind, a schedule for a job kind nobody runs) is
    /// a startup error.
    pub fn worker(&self, concurrency: u64) -> Result<Worker, ModuleError> {
        let databases = self.started()?;
        let mut handlers: HashMap<&'static str, Arc<dyn JobHandler>> = HashMap::new();
        let mut timeouts: HashMap<&'static str, std::time::Duration> = HashMap::new();
        let mut while_read_only = std::collections::HashSet::new();
        let mut outside_plan = std::collections::HashSet::new();
        let mut modules = Vec::new();
        let mut schedules = Vec::new();
        let mut problems = Vec::new();
        // Sổ lý do xuyên khách theo module: job chỉ quét mọi khách với lý do chính module của nó khai.
        let mut sweeps = HashMap::new();
        // Loại job đối chiếu của từng module (`Manifest::after_missed_events`): bên chạy được bọc lại ở dưới.
        let mut catch_ups: Vec<(&'static str, &'static str)> = Vec::new();
        for module in &self.modules {
            let name = module.name();
            sweeps.insert(name, Sweeps::declared(name, module.manifest().cross_tenant));
            let registrations = module.registered().jobs.clone();
            if !registrations.is_empty() {
                modules.push(name);
            }
            for registration in registrations {
                let kind = registration.kind();
                if crate::job::module_of(kind) != Some(name) {
                    problems.push(format!(
                        "module `{name}` registers job kind `{kind}`; its job kinds must start \
                         with `{name}.`"
                    ));
                }
                if let Some(limit) = registration.time_limit() {
                    timeouts.insert(kind, limit);
                }
                if registration.runs_while_read_only() {
                    while_read_only.insert(kind);
                }
                if registration.runs_outside_plan() {
                    outside_plan.insert(kind);
                }
                if handlers.insert(kind, registration.handler()).is_some() {
                    problems.push(format!("job kind `{kind}` has two handlers"));
                }
            }
            for schedule in module.manifest().schedules {
                if crate::job::module_of(schedule.name) != Some(name)
                    || crate::job::module_of(schedule.kind) != Some(name)
                {
                    problems.push(format!(
                        "schedule `{}` of module `{name}` must be named `{name}.<name>` and run \
                         a job kind of `{name}`",
                        schedule.name
                    ));
                }
                schedules.push(schedule);
            }
            if let Some(kind) = module.manifest().after_missed_events {
                if crate::job::module_of(kind) != Some(name) || !handlers.contains_key(kind) {
                    problems.push(format!(
                        "module `{name}` names job kind `{kind}` for missed events; it must be a job kind of \
                         `{name}` with a handler"
                    ));
                }
                // Job đối chiếu chạy lúc gói còn chỉ đọc thì chạy trước khi module được nhận event trở lại.
                if while_read_only.contains(kind) {
                    problems.push(format!(
                        "job kind `{kind}`, named by module `{name}` for missed events, must not be \
                         `allowed_while_read_only`: it runs once the module is on again"
                    ));
                }
                catch_ups.push((name, kind));
            }
        }
        // Module tắt (chế độ "nghỉ"): chỉ job dọn theo hạn nó đăng ký trong `dormant`, với lịch của chính job đó.
        let mut dormant = Vec::new();
        for module in &self.dormant {
            let name = module.name();
            sweeps.insert(name, Sweeps::declared(name, module.manifest().cross_tenant));
            let registrations: Vec<_> = self
                .dormant_jobs
                .iter()
                .filter(|(owner, _)| *owner == name)
                .map(|(_, job)| job.clone())
                .collect();
            if registrations.is_empty() {
                continue;
            }
            let kinds: BTreeSet<&'static str> =
                registrations.iter().map(|job| job.kind()).collect();
            // Job dọn theo hạn chạy cả khi module tắt: job đối chiếu mà chạy lúc đó thì bật lại không còn gì chờ.
            if let Some(kind) = module.manifest().after_missed_events
                && kinds.contains(kind)
            {
                problems.push(format!(
                    "turned-off module `{name}` registers the job kind `{kind}`, which it names for missed events, as \
                     a retention job; use another kind"
                ));
            }
            dormant.push((name, kinds.iter().copied().collect::<Vec<_>>()));
            for registration in registrations {
                if let Some(limit) = registration.time_limit() {
                    timeouts.insert(registration.kind(), limit);
                }
                if handlers.insert(registration.kind(), registration.handler()).is_some() {
                    problems.push(format!("job kind `{}` has two handlers", registration.kind()));
                }
            }
            let own: Vec<_> = module
                .manifest()
                .schedules
                .into_iter()
                .filter(|schedule| kinds.contains(schedule.kind))
                .collect();
            // Job dọn theo hạn không có lịch thì không bao giờ chạy: báo lỗi khởi động thay vì im lặng.
            for kind in &kinds {
                if !own.iter().any(|schedule| schedule.kind == *kind) {
                    problems.push(format!(
                        "turned-off module `{name}` registers the retention job `{kind}` but declares no \
                         schedule for it (`Manifest::schedules`)"
                    ));
                }
            }
            schedules.extend(own);
        }
        let mut names = BTreeSet::new();
        for schedule in &schedules {
            if !handlers.contains_key(schedule.kind) {
                problems.push(format!(
                    "schedule `{}` runs job kind `{}`, which has no handler",
                    schedule.name, schedule.kind
                ));
            }
            if !names.insert(schedule.name) {
                problems.push(format!("schedule `{}` is declared twice", schedule.name));
            }
            problems.extend(schedule.problems());
        }
        if !problems.is_empty() {
            return Err(ModuleError(problems.join("; ")));
        }
        let gate = Gate {
            entitlements: self.entitlements.clone(),
            delay: None,
            while_read_only: Arc::new(while_read_only),
            outside_plan: Arc::new(outside_plan),
            dormant: Arc::new(dormant.iter().map(|(name, _)| *name).collect()),
        };
        for (module, kind) in catch_ups {
            if let Some(inner) = handlers.remove(kind) {
                handlers.insert(kind, Arc::new(CatchUp { inner, module }));
            }
        }
        let each_tenant = EachTenant {
            schedules: schedules.iter().filter(|one| one.is_for_each_tenant()).cloned().collect(),
            registry: databases.clone(),
            gate: gate.clone(),
        };
        handlers.insert(EACH_TENANT, Arc::new(each_tenant));
        Ok(Worker::new(databases, modules, handlers, schedules, concurrency)
            .with_sync(crate::sync::logs(&self.modules, self.sync_keep), self.sync_keep)
            .with_timeouts(timeouts)
            .with_sweeps(sweeps)
            .with_dormant(dormant)
            .with_gate(gate))
    }

    /// The backlog gauge updater: the job tables and event tables of every module, on every
    /// database of the database registry. Call after [`start`](Self::start).
    pub fn backlog_monitor(&self) -> Result<crate::job::backlog::BacklogMonitor, ModuleError> {
        let databases = self.started()?;
        let (jobs, events) = (self.job_modules(), self.events.modules());
        Ok(crate::job::backlog::BacklogMonitor::new(databases, jobs, events))
    }

    /// Modules that have jobs (and a job table), in registration order.
    pub(super) fn job_modules(&self) -> Vec<&'static str> {
        let with_jobs = self.modules.iter().filter(|module| !module.registered().jobs.is_empty());
        with_jobs.map(|module| module.name()).collect()
    }

    /// The modules that delete or anonymize their data when an account is deleted (they receive
    /// [`USER_DELETED`](crate::privacy::USER_DELETED)): enabled modules through `StartContext::subscribe`,
    /// turned-off modules through `Module::dormant`. Call after
    /// [`start`](Self::start).
    // Cho test của chương trình (crate `autoxide`); không thuộc hợp đồng.
    #[doc(hidden)]
    pub fn user_deleted_receivers(&self) -> Vec<&'static str> {
        let mut receivers: Vec<&'static str> = self
            .modules
            .iter()
            .filter(|module| {
                module
                    .registered()
                    .subscriptions
                    .clone()
                    .iter()
                    .any(|subscription| subscription.event() == crate::privacy::USER_DELETED)
            })
            .map(|module| module.name())
            .collect();
        receivers.extend(self.dormant_subscriptions.iter().map(|(module, _)| *module));
        receivers
    }

    /// The event dispatcher: reads the event tables of every module that emits events on every database of
    /// the database registry, delivering to the subscriptions of every module. Call after
    /// [`start`](Self::start). Subscribing to an event nobody declares is a startup error.
    pub fn dispatcher(&self) -> Result<Dispatcher, ModuleError> {
        let databases = self.started()?;
        let mut subscriptions = Vec::new();
        let mut problems = Vec::new();
        for module in &self.modules {
            for subscription in module.registered().subscriptions.clone() {
                let event = subscription.event();
                // `privacy::USER_DELETED` là hợp đồng của kernel: module dọn dữ liệu được đăng ký nhận nó kể cả khi
                // chưa cài module quản lý tài khoản nào.
                let known = event == Subscription::ALL
                    || event == crate::privacy::USER_DELETED
                    || self.events.contains(event);
                if !known && subscription.is_optional() {
                    // Module phát event chưa cài: không lỗi, chỉ ghi lại để người vận hành biết.
                    tracing::info!(
                        module = module.name(),
                        event,
                        "optional subscription to an event no installed module declares"
                    );
                } else if !known {
                    problems.push(format!(
                        "module `{}` subscribes to event `{event}`, which no module declares",
                        module.name()
                    ));
                }
                subscriptions.push((module.name(), subscription));
            }
        }
        if !problems.is_empty() {
            return Err(ModuleError(problems.join("; ")));
        }
        // Module đang tắt chỉ nhận event xoá tài khoản (chế độ "nghỉ").
        subscriptions.extend(self.dormant_subscriptions.iter().cloned());
        Ok(Dispatcher::new(databases, self.events.modules(), subscriptions, Arc::clone(&self.wake))
            .with_entitlements(self.entitlements.clone())
            .with_unit_events(
                self.events
                    .iter()
                    .filter(|event| event.scope() == Some(crate::event::EventScope::Unit))
                    .map(crate::event::EventInfo::name),
            )
            .with_recipient_events(
                self.events.for_recipient().into_iter().map(|(_, event)| event.name()),
            )
            .with_catch_ups(CatchUps {
                running: named_catch_ups(&self.modules).collect(),
                off: named_catch_ups(&self.dormant).collect(),
            }))
    }

    /// Each module's checks with the module name, in registration order (`autoxide doctor`). Call
    /// after [`start`](Self::start).
    pub fn checks(&self) -> Vec<(&'static str, crate::doctor::Check)> {
        self.modules
            .iter()
            .flat_map(|module| {
                module.registered().checks.clone().into_iter().map(|check| (module.name(), check))
            })
            .collect()
    }

    /// Admin commands of every module, full name `<module>.<command>`, in registration order. Call after
    /// [`start`](Self::start). A badly formed or duplicate name, a missing description or a duplicate
    /// parameter name is an error.
    pub fn tasks(&self) -> Result<Vec<(String, crate::task::Task)>, ModuleError> {
        let mut found = Vec::new();
        let mut problems = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for module in &self.modules {
            for task in module.registered().tasks.clone() {
                let full = format!("{}.{}", module.name(), task.name);
                if !crate::task::valid_name(task.name) {
                    problems.push(format!(
                        "task `{full}`: the name must use lowercase letters, digits and `_`"
                    ));
                }
                if task.description.trim().is_empty() {
                    problems.push(format!("task `{full}` has no description"));
                }
                let mut arguments = std::collections::BTreeSet::new();
                for argument in &task.arguments {
                    if !crate::task::valid_name(argument.name) || !arguments.insert(argument.name) {
                        problems.push(format!(
                            "task `{full}`: argument `{}` is malformed or declared twice",
                            argument.name
                        ));
                    }
                }
                if !seen.insert(full.clone()) {
                    problems.push(format!("task `{full}` is declared twice"));
                }
                found.push((full, task));
            }
        }
        if !problems.is_empty() {
            return Err(ModuleError(problems.join("; ")));
        }
        Ok(found)
    }

    /// What the GraphQL endpoint is built from: the `AUTOXIDE_GRAPHQL_*` configuration the `kernel`
    /// module read and the relations every module declared. Call after [`start`](Self::start); pass it to
    /// `unstable::http::Extras::graphql`.
    pub fn graphql(&self) -> crate::graphql::GraphqlSetup {
        crate::graphql::GraphqlSetup {
            config: self
                .api::<crate::graphql::GraphqlConfig>()
                .map(|config| (*config).clone())
                .unwrap_or_default(),
            relations: self
                .modules
                .iter()
                .flat_map(|module| {
                    let name = module.name();
                    module.manifest().graphql.into_iter().map(move |relation| (name, relation))
                })
                .collect(),
        }
    }

    /// Syncable record kinds of every module: `(module name, declaration)`, in
    /// registration order.
    #[cfg(feature = "unstable")]
    pub fn sync_resources(&self) -> Vec<(&'static str, crate::sync::SyncResource)> {
        crate::sync::declared(&self.modules)
    }

    /// Routes of each module with the module name, in registration order. Call after [`start`](Self::start).
    /// Besides each module's routes there is also `("me", ...)`: the "mine" endpoint served by the kernel
    /// under `/api/v1/me` (per-user flags) - `me` is a reserved name, no module uses it.
    pub fn routes(&self) -> Vec<(&'static str, Routes)> {
        let mut routes: Vec<(&'static str, Routes)> = self
            .modules
            .iter()
            .map(|module| (module.name(), module.registered().routes.clone().unwrap_or_default()))
            .collect();
        if let Some(flags) = self.user_flags.get() {
            let mine = crate::ops::my_permissions::MyPermissions {
                catalog: self.permissions.clone(),
                translations: self.translations.clone(),
            };
            let mut me = crate::user_flags::routes(flags)
                .merge(crate::ops::my_permissions::routes(mine))
                .merge(crate::ops::can::routes(crate::ops::can::CanState {
                    permissions: self.permissions.clone(),
                    entitlements: self.entitlements.clone(),
                }));
            if let Ok(service) = self.flags.service() {
                me = me.merge(crate::ops::flags::me_routes(service));
            }
            routes.push((crate::user_flags::ME, Routes::from_router(me)));
        }
        routes
    }

    /// The migrator that runs the migrations of every module. Manages placements on `registry` (the
    /// `autoxide placement` command, `migrate --all`, the periodic check of `serve`): puts the program's root
    /// key into the registry (to open encrypted placement URLs) and uses the migrations of every module.
    pub(crate) fn placements(
        &self,
        registry: &crate::tenancy::DatabaseRegistry,
    ) -> Result<crate::tenancy::Placements, MigrationError> {
        registry.use_secret_key(self.keys.key_for(registry.control()));
        Ok(crate::tenancy::Placements::new(registry.clone(), self.migrator()?))
    }

    pub fn migrator(&self) -> Result<Migrator, MigrationError> {
        self.migrator_with(&[])
    }

    /// Like [`migrator`](Self::migrator), except that the turned-off modules named in `dormant` get their
    /// migrations on every database, not only where they are installed: the target of a copy, a backup or a
    /// restore must receive the tables of the turned-off modules its source holds ([`dormant_installed`]).
    ///
    /// [`dormant_installed`]: Self::dormant_installed
    pub fn migrator_with(&self, dormant: &[&str]) -> Result<Migrator, MigrationError> {
        let mut modules: Vec<ModuleMigrations> = self
            .modules
            .iter()
            .map(|module| ModuleMigrations::of_manifest(module.manifest()))
            .collect();
        // Module đang tắt (chế độ "nghỉ"): migration chỉ áp ở database đã có bảng của nó, để phần xuất / xoá dữ
        // liệu cá nhân chạy trên schema mới sau nâng cấp; database mới không bao giờ có bảng của nó.
        // Module tắt nêu trong `dormant` (nguồn của lần chép có bảng của nó): áp ở mọi nơi, để đích nhận bảng của nó.
        modules.extend(self.dormant.iter().map(|module| {
            let migrations = ModuleMigrations::of_manifest(module.manifest());
            if dormant.contains(&module.name()) { migrations } else { migrations.where_installed() }
        }));
        Ok(Migrator::new(modules)?.with_keys(self.keys.clone()))
    }

    /// The turned-off modules installed on `database` (its migration history records a migration of the module),
    /// in registration order: a copy, a backup or a restore of `database` takes their tables along (dormant mode),
    /// so their data is never left behind. A database that never ran a module has none of its data. A turned-off
    /// module whose tables hold rows although its history records no migration is an error naming the tables: the
    /// copy would leave them behind without a word.
    pub async fn dormant_installed(
        &self,
        database: &crate::database::Database,
    ) -> Result<Vec<&'static str>, crate::error::Error> {
        let mut installed = Vec::new();
        for module in &self.dormant {
            let history = format!("{}_migrations", module.name());
            if crate::migration::module_installed(database.read(), &history).await? {
                installed.push(module.name());
                continue;
            }
            let left =
                crate::module::selection::tables_with_rows(database.read(), module.name()).await?;
            if !left.is_empty() {
                return Err(crate::error::Error::internal(format!(
                    "the turned-off module `{}` has rows in {} but `{history}` records no migration: a copy or \
                     a backup would leave them behind. Restore `{history}` (or turn the module on and migrate) \
                     before copying",
                    module.name(),
                    left.join(", ")
                )));
            }
        }
        Ok(installed)
    }
}
