//! Module `automations`: luật "khi … thì …" do chủ cửa hàng (và AI agent) tự đặt mà không viết code
//! (bước 58).
//!
//! - Luật = kích hoạt (event / lịch / gọi tay / số liệu bất thường) + điều kiện (cây toán tử cố
//!   định) + hành động (tool MCP đã có, cộng `wait`, `stop_if`, `notify`).
//! - Hành động gọi tool qua sổ tool của kernel (`AutomationDirectory`) với quyền HIỆN TẠI của người
//!   tạo luật — luật không làm được điều REST / MCP với cùng permission không làm được (luật kiến
//!   trúc 8).
//! - Đăng ký CUỐI CÙNG trong `crates/app/src/modules.rs`: nghe event và gọi tool của mọi module.

mod config;
mod cross_tenant;
mod definition;
mod entity;
mod events;
mod http;
mod metrics;
mod migration;
mod notices;
mod permissions;
mod runner;
mod service;
mod tools;
mod work;

mod relocation;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, Stability, StartContext};
use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
use autoxide_kernel::unstable::summary::SummaryMetrics;
use autoxide_kernel::unstable::work::WorkSource;

use crate::config::AutomationsConfig;
use crate::service::Automations;

/// Module `automations`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    AutomationsModule::default()
}

#[derive(Default)]
struct AutomationsModule {
    config: AutomationsConfig,
    /// `configure` đọc được cấu hình (module tắt mà cấu hình hỏng thì không dọn theo hạn mặc định).
    configured: bool,
    /// Bản service cho test của crate gọi thẳng (lịch, kiểm số liệu ở một mốc chọn trước).
    shared: Arc<std::sync::OnceLock<Arc<Automations>>>,
}

/// Module và tay cầm tới service của nó (có sau `start`), cho test của crate.
#[cfg(test)]
pub(crate) fn module_with_service() -> (impl Module, Arc<std::sync::OnceLock<Arc<Automations>>>) {
    let module = AutomationsModule::default();
    let shared = module.shared.clone();
    (module, shared)
}

impl Module for AutomationsModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "automations",
            "Automation rules: when an event, a schedule, a manual call or an unusual figure happens \
             and the conditions hold, run MCP tools with the permissions of the rule's author.",
        )
        // Thử nghiệm (bước 70 P3): API và bảng còn có thể đổi; chỉ chạy khi `AUTOXIDE_MODULES` nêu tên.
        .stability(Stability::Experimental)
        .navigation(
            Navigation::default().group(NavGroup::new("settings", "Settings", "gear", 110)).item(
                NavItem::new(work::SCREEN, "settings", "Automations", 60)
                    .permissions(&[
                        permissions::AUTOMATIONS_READ.permission(),
                        permissions::AUTOMATIONS_MANAGE.permission(),
                    ])
                    .counter("automations.approvals"),
            ),
        )
        .migrations(migration::all)
        .records(entity::records())
        .permissions(permissions::all())
        .events(events::all())
        // Nhịp kiểm lịch đọc từ cấu hình: kernel đọc manifest sau `configure`.
        .schedules([
            Schedule::new(
                runner::schedule::TICK,
                runner::schedule::TICK,
                Duration::from_secs(self.config.tick_seconds),
            ),
            Schedule::new(
                runner::schedule::PRUNE,
                runner::schedule::PRUNE,
                Duration::from_secs(86_400),
            ),
        ])
        .cross_tenant(cross_tenant::ALL)
        .relocation(relocation::relocation())
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = config::read(reader)?;
        self.configured = true;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // Nguồn số liệu báo cáo của mọi module (cho kích hoạt `metric`).
        let sources: Vec<_> =
            context.fact_sources().into_iter().map(|(_, source)| source).collect();
        let summary: SummaryMetrics = context.kernel()?;
        let service = Automations {
            tenants: context.kernel()?,
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            directory: context.kernel()?,
            events: context.events().clone(),
            templates: (*context
                .require::<autoxide_kernel::unstable::template::TemplateEngine>()?)
            .clone(),
            authenticator: context
                .require::<dyn autoxide_kernel::unstable::access::Authenticator>()
                .ok(),
            orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            idempotency: context
                .require::<dyn autoxide_kernel::unstable::idempotency::IdempotencyStore>()
                .ok(),
            notifier: context.require::<dyn autoxide_notifications::api::Notifier>().ok(),
            metrics: metrics::MetricSources::new(&sources, summary),
            permissions: context.permissions().clone(),
            config: self.config,
        };
        for source in work::sources() {
            context.contribute::<dyn WorkSource>(source)?;
        }
        if let Some(notifier) = &service.notifier {
            notices::declare(notifier.as_ref())?;
        }
        let service = Arc::new(service);
        let _ = self.shared.set(service.clone());

        // Mọi event của mọi module: luật nghe event nào là dữ liệu của khách, không biết trước.
        context.subscribe(Subscription::new(
            Subscription::ALL,
            Arc::new(runner::triggers::EventTrigger(service.clone())),
        ))?;
        for source in &sources {
            let handler = metrics::record::FactHandler { source: source.clone() };
            context.subscribe(Subscription::new(source.event(), Arc::new(handler)))?;
        }
        context.job(JobRegistration::new(
            runner::RUN_JOB,
            Arc::new(runner::RunHandler(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            runner::schedule::TICK,
            Arc::new(runner::schedule::TickJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            runner::schedule::PRUNE,
            Arc::new(runner::schedule::PruneJob(service.clone())),
        ))?;
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service))
    }

    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        // Nhật ký lần chạy (giữ dữ liệu event, có thể là dữ liệu cá nhân) quá hạn lưu vẫn được xoá khi module tắt, theo
        // lịch `automations.prune`, chỉ ở database có bảng của `automations`. Luật không chạy khi tắt.
        if !self.configured {
            tracing::warn!(
                "turned-off module `automations` has no readable configuration: its run-log clean-up does not run"
            );
            return Ok(());
        }
        context.retention_job(JobRegistration::new(
            runner::schedule::PRUNE,
            Arc::new(runner::schedule::DormantPrune {
                run_retention_days: self.config.run_retention_days,
            }),
        ))
    }
}
