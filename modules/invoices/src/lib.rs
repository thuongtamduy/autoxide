//! Module `invoices` (bước 36 mục 6 và 8): chứng từ kế toán. Ký hiệu theo nút / loại / năm;
//! chứng từ nháp không có số, thuế tính qua `dyn TaxEngine`; phát hành cấp số tuần tự không nhảy số
//! (`numbering`), ghi sổ qua `dyn Ledger`, gửi hoá đơn điện tử qua `EInvoiceProvider` (kể cả hoá đơn từ
//! máy tính tiền, lập thay người bán khi có uỷ nhiệm); điều chỉnh, thay thế, huỷ. Chứng từ đã phát
//! hành không xoá được (lưu ≥ 10 năm). Module khác lập chứng từ qua [`api::Invoices`].

pub mod api;
mod documents;
mod entity;
mod events;
mod exports;
mod http;
mod http_documents;
mod http_print;
mod issue;
mod line_tax;
mod migration;
mod permissions;
mod print;
mod provider;
mod retention;
mod service;
mod templates;
mod tools;
mod vat;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::EventInfo;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::migration::prelude::MigrationTrait;
use autoxide_kernel::module::{Module, StartContext};
use utoipa_axum::router::OpenApiRouter;

use crate::service::InvoicesService;

pub fn module() -> impl Module {
    InvoicesModule::default()
}

#[derive(Default)]
struct InvoicesModule {
    service: Option<Arc<InvoicesService>>,
}

impl Module for InvoicesModule {
    fn navigation(&self) -> autoxide_kernel::module::navigation::Navigation {
        use autoxide_kernel::module::navigation::{NavGroup, NavItem, Navigation};
        Navigation::default().group(NavGroup::new("finance", "Finance", "wallet", 80)).item(
            NavItem::new("finance.invoices", "finance", "Invoices", 20)
                .permissions(&[crate::permissions::READ]),
        )
    }

    fn name(&self) -> &'static str {
        "invoices"
    }

    // Thử nghiệm từ bước 71 G1: chưa có người dùng thật; quy định thuế, hoá đơn, kế toán còn chờ rà pháp lý (71-G12). Chỉ chạy khi
    // `AUTOXIDE_MODULES` nêu tên.
    fn stability(&self) -> autoxide_kernel::module::Stability {
        autoxide_kernel::module::Stability::Experimental
    }

    // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được
    // bật kèm (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
    fn depends_on(&self) -> Vec<&'static str> {
        vec!["tax", "ledger"]
    }

    // Tách / gộp khách (bước 38).
    fn relocation(&self) -> autoxide_kernel::tenancy::Relocation {
        use autoxide_kernel::tenancy::Relocation;
        Relocation::new()
            .by_org(&[
                "invoices_series",
                "invoices_documents",
                "invoices_templates",
                "invoices_exports",
            ])
            .follow("invoices_lines", "document_id", "invoices_documents")
            .table(
                "invoices_mandates",
                autoxide_kernel::tenancy::TablePolicy::ByOrg { column: "principal_org_id" },
            )
            .stay(&["invoices_archives"])
    }

    fn description(&self) -> &'static str {
        "Accounting documents and e-invoices: drafts, numbered issue, adjustment, replacement \
         and cancellation."
    }

    // Module nền: không gói nào tắt được (bước 35).
    fn always_enabled(&self) -> bool {
        true
    }

    fn migrations(&self) -> Vec<Box<dyn MigrationTrait>> {
        migration::all()
    }

    // Chứng từ kế toán lưu ít nhất 10 năm, kể cả khi xoá hẳn khách (Luật Kế toán 88/2015, Điều 41).
    fn retained_tables(&self) -> Vec<&'static str> {
        vec![
            "invoices_series",
            "invoices_documents",
            "invoices_lines",
            "invoices_mandates",
            "invoices_archives",
        ]
    }

    fn records(&self) -> Vec<autoxide_kernel::db::RecordInfo> {
        entity::records()
    }

    fn permissions(&self) -> Vec<Permission> {
        permissions::all()
    }

    fn events(&self) -> Vec<EventInfo> {
        events::all()
    }

    fn facts(&self) -> Vec<autoxide_kernel::unstable::report::FactSource> {
        events::facts()
    }

    fn translations(&self) -> Vec<(&'static str, &'static str)> {
        vec![("vi", include_str!("../locales/vi.json"))]
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = Arc::new(InvoicesService {
            databases: context.tenancy(),
            outbox: context.outbox()?,
            jobs: context.jobs(),
            tax: context.require::<dyn autoxide_tax::api::TaxEngine>()?,
            ledger: context.require::<dyn autoxide_ledger::api::Ledger>()?,
            providers: context
                .contributions::<dyn autoxide_kernel::unstable::einvoice::EInvoiceProvider>(),
            templates: context.require::<autoxide_kernel::template::TemplateEngine>()?,
            storage: context.require::<dyn autoxide_kernel::storage::Storage>().ok(),
        });
        self.service = Some(service.clone());
        context.provide::<dyn api::Invoices>(Arc::new(provider::Provider(service)))
    }

    fn routes(&self) -> OpenApiRouter {
        self.service.clone().map_or_else(OpenApiRouter::new, |service| {
            http::routes(service.clone())
                .merge(http_documents::routes(service.clone()))
                .merge(http_print::routes(service.clone()))
                .merge(vat::routes(service))
        })
    }

    fn tools(&self) -> Vec<Tool> {
        self.service.as_ref().map_or_else(Vec::new, tools::all)
    }

    fn jobs(&self) -> Vec<JobRegistration> {
        self.service.clone().map_or_else(Vec::new, |service| {
            vec![
                JobRegistration::new(
                    issue::SUBMIT_EINVOICE,
                    Arc::new(issue::SubmitJob(service.clone())),
                ),
                JobRegistration::new(
                    issue::POLL_EINVOICES,
                    Arc::new(issue::PollJob(service.clone())),
                ),
                JobRegistration::new(
                    exports::BUILD_EXPORT,
                    Arc::new(exports::BuildExportJob(service.clone())),
                ),
                JobRegistration::new(
                    retention::PURGE_EXPIRED,
                    Arc::new(retention::PurgeExpiredJob(service)),
                ),
            ]
        })
    }

    fn schedules(&self) -> Vec<Schedule> {
        vec![
            Schedule::new(
                issue::POLL_EINVOICES,
                issue::POLL_EINVOICES,
                std::time::Duration::from_secs(300),
            ),
            Schedule::new(
                retention::PURGE_EXPIRED,
                retention::PURGE_EXPIRED,
                std::time::Duration::from_secs(86_400),
            ),
        ]
    }
}
