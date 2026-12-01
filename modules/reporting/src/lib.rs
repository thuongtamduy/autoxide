//! Module `reporting`: báo cáo gộp của cây khách hàng (bước 38, D-185,
//! D-20261118-step38-report-facts).
//!
//! Hai chặng, không có transaction xuyên database:
//!
//! 1. Rút (`extract.rs`): mỗi module khai số liệu cho event của mình (`Module::facts`); module này
//!    nghe đúng các event đó, ghi `reporting_local_facts` ở database của khách nguồn.
//! 2. Đẩy (`forward.rs`): lịch `reporting.forward` (mỗi `AUTOXIDE_REPORTING_FORWARD_SECONDS`, trên
//!    từng database) chép số liệu lên kho của cây ở database của khách GỐC — kể cả khi khách con ở
//!    database khác — và cộng dồn theo ngày.
//!
//! Xem (`service.rs`): khách X với `reporting.read` độ sâu `tenant` thấy X và mọi khách cấp dưới;
//! độ sâu hẹp hơn chỉ thấy số liệu của X ở các nút của mình. Đăng ký CUỐI CÙNG trong
//! `crates/app/src/modules.rs` (cần `dyn Ledger` cho tỉ giá, `dyn OrgDirectory` cho múi giờ).

mod config;
mod entity;
mod extract;
mod forward;
mod http;
mod migration;
mod permissions;
mod rehome;
mod service;
mod tools;

#[cfg(test)]
mod currency_tests;
#[cfg(test)]
mod groups_tests;
#[cfg(test)]
mod rehome_tests;
#[cfg(test)]
mod scope_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{JobQueue, JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{DatabaseRegistry, Relocation};

use crate::config::ReportingConfig;
use crate::service::Reporting;

/// Module `reporting`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    ReportingModule::default()
}

#[derive(Default)]
struct ReportingModule {
    config: ReportingConfig,
}

// Hợp đồng module (D-20261126-module-manifest): `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, job, nghe event).
impl Module for ReportingModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "reporting",
            "Reports across a customer tree: figures from every tenant (also on other databases), \
             summed per day, tenant, unit and currency.",
        )
        // Thử nghiệm (bước 70 P3): API và bảng còn có thể đổi; chỉ chạy khi `AUTOXIDE_MODULES` nêu tên.
        .stability(autoxide_kernel::module::Stability::Experimental)
        // Tách / gộp khách (bước 38, D-20261118-step38-relocation).
        .relocation(
            Relocation::new()
                .by_org(&["reporting_local_facts"])
                // Kho của cây ở database của khách gốc: dời bằng job `reporting.rehome` khi nghe
                // `kernel.relocation_finished`, không theo dòng của khách bị tách / gộp.
                .ephemeral(&[
                    "reporting_facts",
                    "reporting_fact_dimensions",
                    "reporting_daily",
                    "reporting_rehomes",
                ]),
        )
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::LocalFactRow>(),
            RecordInfo::of::<entity::FactRow>(),
            RecordInfo::of::<entity::DimensionRow>(),
            RecordInfo::of::<entity::DailyRow>(),
            RecordInfo::of::<entity::RehomeRow>(),
        ])
        .permissions(permissions::all())
        .translation("vi", include_str!("../locales/vi.json"))
        .schedules([
            Schedule::new(
                forward::FORWARD,
                forward::FORWARD,
                Duration::from_secs(self.config.forward_seconds),
            ),
            Schedule::new(forward::PRUNE_LOCAL, forward::PRUNE_LOCAL, Duration::from_secs(86_400)),
        ])
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = config::read(reader)?;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let sources = context.fact_sources();
        let databases: DatabaseRegistry = context.kernel()?;
        let mut service = Reporting::new(
            databases,
            context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            context.require::<dyn autoxide_ledger::api::Ledger>().ok(),
            &sources,
            self.config,
        );
        // Nhóm nút ngoài cây (D-232) để lọc / gom báo cáo.
        service.groups = context.require::<dyn autoxide_organizations::api::OrgGroups>().ok();
        // Dời số liệu giữa hai kho cùng database (`rehome`) đi trong một transaction của handle mọi khách.
        service.control = Some(context.kernel()?);
        let service = Arc::new(service);
        // Nghe đúng các event mà module khác khai số liệu cho nó.
        for (_, source) in sources {
            let handler = extract::FactHandler { source: source.clone(), service: service.clone() };
            context.subscribe(Subscription::new(source.event(), Arc::new(handler)))?;
        }
        let jobs: JobQueue = context.kernel()?;
        context.subscribe(Subscription::new(
            rehome::RELOCATION_FINISHED,
            Arc::new(rehome::RelocationListener { jobs }),
        ))?;
        context.job(JobRegistration::new(
            forward::FORWARD,
            Arc::new(forward::ForwardJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            forward::PRUNE_LOCAL,
            Arc::new(forward::PruneLocalJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            rehome::REHOME,
            Arc::new(rehome::RehomeJob(service.clone())),
        ))?;
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service))
    }
}
