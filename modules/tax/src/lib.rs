//! Module `tax` (bước 36 mục 5): engine thuế. Nhóm thuế và thuế suất có ngày hiệu lực
//! là **dữ liệu** (gói dữ liệu, gói "vn" đi kèm), không viết cứng trong code; hồ sơ thuế theo nút
//! (kế thừa theo cây tổ chức); thuế khấu trừ thay của sàn; yêu cầu hoá đơn (máy tính tiền). Module
//! khác tính thuế qua [`api::TaxEngine`].

pub mod api;
mod config;
mod engine;
mod entity;
mod events;
mod http;
mod migration;
mod pack;
mod permissions;
mod provider;
mod service;
mod tools;

#[cfg(test)]
mod tests;

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};

use crate::service::{TablesCache, TaxService};

pub fn module() -> impl Module {
    TaxModule::default()
}

#[derive(Default)]
struct TaxModule {
    warning_days: Option<i64>,
}

const IMPORT_BUNDLED: &str = "tax.import_bundled";

/// Nhập gói đi kèm khi nó mới hơn bản trong database (hằng giờ, và ngay sau khi máy chủ chạy).
struct ImportBundled(Arc<TaxService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ImportBundled {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        self.0.import_bundled().await.map(|_| ())
    }
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký
// những gì cần service (route, tool MCP, job, lệnh `autoxide task`, kiểm `autoxide doctor`, trait cho module khác).
impl Module for TaxModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
        use autoxide_kernel::unstable::tenancy::Relocation;
        let navigation =
            Navigation::default().group(NavGroup::new("finance", "Finance", "wallet", 80)).item(
                NavItem::new("finance.tax", "finance", "Tax", 30)
                    .permissions(&[crate::permissions::READ.permission()]),
            );
        Manifest::new(
            "tax",
            "Tax engine: tax groups and rates as dated data, tax profiles per organization unit, \
             withholding and invoice requirements.",
        )
        // Thử nghiệm từ bước 71 G1: chưa có người dùng thật; quy định thuế, hoá đơn,
        // kế toán còn chờ rà pháp lý (71-G12). Chỉ chạy khi `AUTOXIDE_MODULES` nêu tên.
        .stability(autoxide_kernel::module::Stability::Experimental)
        // Module nền: không gói nào tắt được (bước 35).
        .always_enabled()
        .navigation(navigation)
        // Tách / gộp khách (bước 38).
        .relocation(Relocation::new().by_org(&["tax_profiles"]))
        .cross_tenant([service::PLATFORM_PACK_EVENT])
        .migrations(migration::all)
        .control_plane_tables([
            "tax_packs",
            "tax_jurisdictions",
            "tax_categories",
            "tax_rates",
            "tax_withholding_rates",
            "tax_rules",
        ])
        .records([
            RecordInfo::of::<entity::Pack>(),
            RecordInfo::of::<entity::Jurisdiction>(),
            RecordInfo::of::<entity::Category>(),
            RecordInfo::of::<entity::Rate>(),
            RecordInfo::of::<entity::Withholding>(),
            RecordInfo::of::<entity::Rule>(),
            RecordInfo::of::<entity::Profile>(),
        ])
        .schedules([Schedule::new(
            IMPORT_BUNDLED,
            IMPORT_BUNDLED,
            std::time::Duration::from_secs(3600),
        )
        .on_control_only()])
        .permissions(permissions::all())
        .events(events::all())
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.warning_days = Some(config::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu của trường cho trình biên dịch biết lấy handle nào.
        let service = Arc::new(TaxService {
            control: context.kernel()?,
            tenants: context.kernel()?,
            outbox: context.kernel()?,
            tables: TablesCache::new(),
            units: context.require::<dyn autoxide_address::api::AdministrativeUnits>().ok(),
            orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            warning_days: self.warning_days.unwrap_or(60),
        });
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        context
            .job(JobRegistration::new(IMPORT_BUNDLED, Arc::new(ImportBundled(service.clone()))))?;
        context.task(pack::task(service.clone()))?;
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "tax_rates",
            "Tax rates are imported, and none ends soon without a rate after it.",
            Arc::new(ExpiringRates(service.clone())),
        ))?;
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "tax_time_zones",
            "Every imported tax jurisdiction declares the time zone of its tax dates.",
            Arc::new(MissingTimeZones(service.clone())),
        ))?;
        context.provide::<dyn api::TaxEngine>(Arc::new(provider::Provider(service)))
    }
}

/// `autoxide doctor`: thuế suất sắp hết hạn mà chưa có bản kế tiếp cho cùng nhóm.
struct ExpiringRates(Arc<TaxService>);

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::doctor::Probe for ExpiringRates {
    async fn probe(&self) -> autoxide_kernel::unstable::doctor::Finding {
        use autoxide_kernel::unstable::doctor::Finding;
        match self.0.expiring_rates(Timestamp::now().date_utc()).await {
            Ok(None) => Finding::warning("No tax data pack is imported: taxes cannot be computed.")
                .with_hint("Run `autoxide task tax.import_pack` to import the pack shipped with the server."),
            Ok(Some(expiring)) if expiring.is_empty() => Finding::ok("Every tax rate in force has a rate after it, or does not end."),
            Ok(Some(expiring)) => Finding::warning(format!(
                "Tax rates end soon with no rate after them: {}.",
                expiring.join("; ")
            ))
            .with_hint("Import a newer tax data pack (`autoxide task tax.import_pack path=…`)."),
            Err(error) => Finding::failed(format!("cannot read the tax rates: {error}")),
        }
    }
}

/// `autoxide doctor`: vùng thuế đã nhập mà không khai múi giờ đang hiệu lực (quy tắc `tax_date.time_zone`):
/// ngày thuế của người bán ở đó lặng lẽ theo múi giờ của nút, mặc định UTC (LG-2).
struct MissingTimeZones(Arc<TaxService>);

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::doctor::Probe for MissingTimeZones {
    async fn probe(&self) -> autoxide_kernel::unstable::doctor::Finding {
        use autoxide_kernel::unstable::doctor::Finding;
        match self.0.jurisdictions_without_time_zone(Timestamp::now()).await {
            Ok(missing) if missing.is_empty() => {
                Finding::ok("Every imported tax jurisdiction declares its time zone.")
            }
            Ok(missing) => Finding::warning(format!(
                "Tax jurisdictions without a time zone rule in force: {}. Tax points and invoice dates of \
                 sellers there follow the unit time zone (`organizations.timezone`, UTC by default).",
                missing.join(", ")
            ))
            .with_hint("Add a `tax_date.time_zone` rule to the tax data pack and import it."),
            Err(error) => Finding::failed(format!("cannot read the tax rules: {error}")),
        }
    }
}
