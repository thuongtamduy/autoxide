//! Starts every module in start order (`order.rs`) and collects what they registered (split out of `mod.rs` by
//! responsibility, code moved only).

use super::{ModuleError, Modules};
use crate::database::Database;
use crate::module::{Apis, StartContext};

impl Modules {
    /// Starts each module in start order (registration order, each module after the modules it needs), in
    /// single-tenant mode on `database`. If a module fails, it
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
        let figures = self.catalog.figure_sources();
        let probes = self.catalog.connection_probes();
        let shareables = self.catalog.shareables();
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
        // Bên cung cấp dịch vụ tuỳ chọn (`Manifest::provides`) start trước bên dùng nó, dù đăng ký sau (`order.rs`).
        let manifests: Vec<_> =
            self.modules.iter().map(|module| (module.name(), module.manifest())).collect();
        let order = super::order::start_order(&manifests)?;
        for index in order {
            let (name, manifest) = &manifests[index];
            let name = *name;
            let module = &mut self.modules[index];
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
                figures: &figures,
                probes: &probes,
                contents: &self.contents,
                shareables: &shareables,
                resource_events: &self.resource_events,
                tenancy: registry,
                cross_tenant: manifest.cross_tenant.clone(),
                optional: manifest.optional.clone(),
                org_settings: &self.org_settings,
                entitlements: &self.entitlements,
                flags: &self.flags,
                imports: &self.imports,
                exports: &self.exports,
                counters: &mut counters,
                sync_keep: self.sync_keep,
                sync_resources: manifest.unstable.sync_resources.clone(),
                trash_keep: self.trash_keep,
                partners: &partners,
                sandbox: &self.sandbox,
            };
            module.module_mut().start(&mut context).map_err(|error| {
                ModuleError(format!("module `{name}` failed to start: {error}"))
            })?;
            // Khai `provides` mà không công bố: bên dùng đã được xếp chờ nó, sẽ chạy thiếu mà không ai biết.
            for contract in &manifest.provides {
                if context.apis.provider_by_id(contract.id) != Some(name) {
                    return Err(ModuleError(format!(
                        "module `{name}` declares `Manifest::provides::<{}>()` but did not publish it with \
                         `context.provide` in `start`",
                        contract.name
                    )));
                }
            }
            // Thứ module đăng ký trong `start` giữ cạnh module; kernel đọc từ đó (`started.rs`).
            let registered = std::mem::take(&mut context.registered);
            let later = std::mem::take(&mut context.later);
            drop(context);
            module.started(registered, later);
        }
        apis.fill_later(&self.entitlements);
        // Khai loại nội dung mà không có phần nạp: bên quét chỉ biết lúc chạy, nên báo ngay lúc khởi động.
        if let Some(module) = self.contents.without_source().first() {
            return Err(ModuleError(format!(
                "module `{module}` declares content kinds (`unstable.content(…)`) but contributes no `ContentSource` \
                 in `start`"
            )));
        }
        // Module đang tắt (chế độ "nghỉ"): chỉ phần dữ liệu cá nhân, sau khi mọi module bật
        // đã khởi động — chúng chỉ thấy thứ module bật công bố.
        let dormant_started = crate::module::dormant::start(
            &self.dormant,
            &apis,
            registry,
            &self.translations,
            &self.personal_data,
            self.sync_keep,
            &self.entitlements,
        )?;
        self.dormant_subscriptions = dormant_started.subscriptions;
        self.dormant_jobs = dormant_started.jobs;
        let shared_storage = dormant_started.storage;
        self.dns.fill(apis.get::<dyn crate::tenancy::DnsTxtLookup>());
        partners.fill(apis.get::<dyn crate::tenancy::sandbox::SandboxRecipients>());
        self.orgs.fill(apis.get::<dyn crate::tenancy::OrgNodes>());
        self.catalog.history().fill(apis.get::<dyn crate::resource::RecordHistory>());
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
        // Sổ điều hướng: nhóm trùng phải khai giống hệt, mục không trùng.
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
        self.fill_sandbox()?;
        let seeds = self.per_module::<dyn crate::tenancy::TenantSeed>()?;
        // Tên module bật / tắt: tạo khách lúc module tắt thì ghi dấu để gieo bù khi bật lại.
        self.seeds.fill(
            seeds,
            self.modules.iter().map(|module| module.name()).collect(),
            self.dormant.iter().map(|module| module.name()).collect(),
        );
        let migrator = self.migrator().map_err(|error| ModuleError(error.to_string()))?;
        let placements = crate::tenancy::Placements::new(
            registry.clone(),
            self.migrator().map_err(|error| ModuleError(error.to_string()))?,
        );
        // Module đang tắt vẫn thuộc vòng đời khách (chế độ "nghỉ"): khai báo bảng của nó
        // đi cùng module đang bật.
        let every = || self.modules.iter().chain(&self.dormant);
        let retained = every().flat_map(|module| module.manifest().retained_tables).collect();
        // Khoá của bảng giữ lại: đúng dạng purpose, và module khai nó phải có bảng giữ lại (khoá giữ mà không có dữ liệu
        // nào cần mở là phá việc huỷ khoá khi xoá khách).
        let mut retained_keys = Vec::new();
        for module in every() {
            let manifest = module.manifest();
            for purpose in manifest.retained_keys {
                if manifest.retained_tables.is_empty() {
                    return Err(ModuleError(format!(
                        "module `{}` retains the data keys `{purpose}` but declares no retained table",
                        module.name()
                    )));
                }
                crate::security::keys::check_purpose(purpose)
                    .map_err(|error| ModuleError(error.to_string()))?;
                // Chỉ khoá của chính module: giữ khoá của module khác là phá việc huỷ khoá dữ liệu của nó khi xoá khách.
                // Ngoại lệ `kernel.<module>_…`: khoá kernel đặt tên cho module từ trước (chuỗi audit:
                // `kernel.audit_chain`, `kernel.audit_anchor`), đổi tên thì khoá đã lưu không mở được.
                let own = purpose.starts_with(&format!("{}.", module.name()))
                    || purpose.starts_with(&format!("kernel.{}_", module.name()));
                if !own {
                    return Err(ModuleError(format!(
                        "module `{}` retains the data keys `{purpose}` of another module: only its own \
                         (`{}.…`) can be retained",
                        module.name(),
                        module.name()
                    )));
                }
                retained_keys.push(purpose);
            }
        }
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
        // Bảng không xuất: chỉ bảng chính module khai chính sách tách / gộp. Kiểm tiền tố `<module>_` thôi thì module `a`
        // giấu được bảng `a_b_x` của module `a_b`, và gõ sai tên thì bảng vẫn bị xuất mà không ai biết; chính sách tách /
        // gộp thì phải phủ đúng mọi bảng thật của khách (test của binary chặn bảng thiếu), nên tên ở đó là tên thật.
        let mut unexported_tables = Vec::new();
        for module in every() {
            let manifest = module.manifest();
            for table in manifest.unexported_tables {
                if !manifest.relocation.tables().iter().any(|(own, _)| *own == table) {
                    return Err(ModuleError(format!(
                        "module `{}` leaves table `{table}` out of exports, but it is not one of the tables its \
                         relocation policy declares",
                        module.name()
                    )));
                }
                unexported_tables.push(table);
            }
        }
        // Bảng đi theo bảng không xuất tự ẩn theo, không bắt module nhớ khai (tới khi không thêm được, mọi tầng):
        // - bản xuất dữ liệu khách bỏ bảng `follow` (dòng con của dòng ẩn) và bảng `handled_by` (dẫn xuất từ nó: đầu
        //   chuỗi băm, bộ đếm);
        // - góc nhìn của khách về lượt tách / gộp bỏ thêm bảng `referenced` bởi bảng ẩn: số dòng chép theo bảng ẩn lộ số
        //   dòng của bảng ẩn. Bảng `referenced` là thực thể riêng (tài khoản…): vẫn vào bản xuất.
        let policies: Vec<(&'static str, crate::tenancy::relocate::TablePolicy)> =
            every().flat_map(|module| module.manifest().relocation.tables().to_vec()).collect();
        let withheld_tables = follow_hidden(unexported_tables.clone(), &policies, true);
        let unexported_tables = follow_hidden(unexported_tables, &policies, false);
        let mut control_plane = self.control_plane_tables();
        control_plane
            .extend(self.dormant.iter().flat_map(|module| module.manifest().control_plane_tables));
        // Chính sách tách / gộp: bảng thuộc chính module, không khai hai lần.
        let mut policies = crate::tenancy::relocate::Policies::collect(
            every().map(|module| (module.name(), module.manifest().relocation)).collect(),
        )
        .map_err(|problems| ModuleError(problems.join("; ")))?;
        // Hook của bước chuyển cần service nên đóng góp trong `start`; module đang nghỉ không `start` nên không có.
        let hooks = self.apis.contributions::<dyn crate::tenancy::SwitchHook>();
        policies.add_switch_hooks(hooks);
        policies.add_checks(self.apis.contributions::<dyn crate::tenancy::RelocationCheck>());
        // Module đang nghỉ: bảng của nó vẫn đi theo lượt tách / gộp, nên kiểm của nó vẫn được hỏi.
        policies.add_checks(dormant_started.checks);
        // Luồng thay đổi của đồng bộ ngoại tuyến: tách / gộp ghi mốc "đồng bộ lại từ đầu" vào đó.
        policies.add_sync_tables(
            every()
                .filter(|module| !module.manifest().unstable.sync_resources.is_empty())
                .map(|module| crate::sync::table_name(module.name())),
        );
        // Loại job module bật đăng ký, trừ job của lịch (của cả database, không của khách nào): test nêu loại chưa khai.
        for module in &self.modules {
            let scheduled: Vec<&str> =
                module.manifest().schedules.iter().map(|schedule| schedule.kind).collect();
            let kinds = module.registered().jobs.iter().map(|job| job.kind());
            policies.add_job_kinds(kinds.filter(|kind| !scheduled.contains(kind)));
        }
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
        // Job mỗi khách của lịch, và job đối chiếu sau khi module tắt: kernel xếp nên kernel biết chúng đi theo thế nào.
        for module in every() {
            let manifest = module.manifest();
            let each_tenant = manifest.schedules.iter().filter(|one| one.is_for_each_tenant());
            policies.add_kernel_jobs(
                each_tenant.map(|schedule| schedule.kind),
                manifest.after_missed_events,
            );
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
            retained_keys,
            secret_columns,
            unexported_tables,
            withheld_tables,
            policies,
            dormant,
            erase_hooks,
        });
        self.backlog.fill(self.job_modules(), self.events.modules());
        Ok(())
    }
}

/// `hidden` and every table that follows one of them (at any depth): `follow` a hidden table or `handled_by` one (rows
/// derived from its rows), and with `counted` also `referenced` by one (its row count in a split / merge plan follows the
/// hidden table's rows; its rows are data of their own and stay in the export).
fn follow_hidden(
    mut hidden: Vec<&'static str>,
    policies: &[(&'static str, crate::tenancy::relocate::TablePolicy)],
    counted: bool,
) -> Vec<&'static str> {
    use crate::tenancy::relocate::TablePolicy;
    loop {
        let before = hidden.len();
        for (table, policy) in policies {
            if hidden.contains(table) {
                continue;
            }
            let follows = match policy {
                TablePolicy::FollowParent { parent_table, .. }
                | TablePolicy::FollowLeaving { parent_table, .. } => hidden.contains(parent_table),
                TablePolicy::Referenced { by_table, .. } | TablePolicy::HeldBy { by_table, .. } => {
                    counted && hidden.contains(by_table)
                }
                // Số dòng chép lên từ nút trên lộ số dòng ẩn trỏ tới chúng.
                TablePolicy::SharedFromAbove { used_by, .. } => {
                    counted && used_by.iter().any(|(table, _)| hidden.contains(table))
                }
                // Bảng dẫn xuất xử lý cùng bảng ẩn (đầu chuỗi băm, bộ đếm…): lộ số dòng của nó ở cả hai nơi.
                TablePolicy::HandledBy { by } => hidden.contains(by),
                _ => false,
            };
            if follows {
                hidden.push(table);
            }
        }
        if hidden.len() == before {
            return hidden;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::follow_hidden;
    use crate::tenancy::relocate::TablePolicy;

    // Bản xuất kéo theo chuỗi `follow` và bảng `handled_by` (mọi tầng); góc nhìn tách / gộp kéo thêm `referenced` (và bảng
    // `follow` những bảng đó); bảng khác giữ nguyên.
    #[test]
    fn bang_di_theo_bang_an_an_theo() {
        let follow = |parent| TablePolicy::FollowParent {
            parent_table: parent,
            column: "p",
            parent_column: "id",
        };
        let policies = vec![
            ("x_items", follow("x_private")),
            ("x_notes", follow("x_items")),
            (
                "x_people",
                TablePolicy::Referenced { by_table: "x_private", by_column: "p", column: "id" },
            ),
            ("x_people_tags", follow("x_people")),
            ("x_head", TablePolicy::HandledBy { by: "x_private" }),
            ("x_other", TablePolicy::ByOrg { column: "org_id" }),
        ];
        let exported = follow_hidden(vec!["x_private"], &policies, false);
        assert_eq!(exported, ["x_private", "x_items", "x_notes", "x_head"]);
        let mut counted = follow_hidden(vec!["x_private"], &policies, true);
        counted.sort_unstable();
        assert_eq!(
            counted,
            ["x_head", "x_items", "x_notes", "x_people", "x_people_tags", "x_private"]
        );
    }
}
