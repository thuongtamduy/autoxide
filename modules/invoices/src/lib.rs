//! Module `invoices` (bước 36 mục 6 và 8): chứng từ kế toán. Ký hiệu theo nút / loại / năm;
//! chứng từ nháp không có số, thuế tính qua `dyn TaxEngine`; phát hành cấp số tuần tự không nhảy số
//! (`numbering`), ghi sổ qua `dyn Ledger`, gửi hoá đơn điện tử qua `EInvoiceProvider` (kể cả hoá đơn từ
//! máy tính tiền, lập thay người bán khi có uỷ nhiệm); điều chỉnh, thay thế, huỷ. Chứng từ đã phát
//! hành không xoá được (lưu ≥ 10 năm). Module khác lập chứng từ qua [`api::Invoices`].

pub mod api;
mod buyer;
mod corrections;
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
mod flow_tests;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, Stability, StartContext};
use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
use autoxide_kernel::unstable::tenancy::{Relocation, TablePolicy};

use crate::service::InvoicesService;

pub fn module() -> impl Module {
    InvoicesModule
}

struct InvoicesModule;

impl Module for InvoicesModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "invoices",
            "Accounting documents and e-invoices: drafts, numbered issue, adjustment, replacement \
             and cancellation.",
        )
        // Thử nghiệm từ bước 71 G1: chưa có người dùng thật; quy định thuế, hoá đơn, kế toán còn chờ rà pháp lý
        // (71-G12). Chỉ chạy khi `AUTOXIDE_MODULES` nêu tên.
        .stability(Stability::Experimental)
        // Module nền: không gói nào tắt được (bước 35).
        .always_enabled()
        // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được
        // bật kèm (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
        .depends_on(["tax", "ledger"])
        .navigation(
            Navigation::default().group(NavGroup::new("finance", "Finance", "wallet", 80)).item(
                NavItem::new("finance.invoices", "finance", "Invoices", 20)
                    .permissions(&[permissions::READ.permission()]),
            ),
        )
        .migrations(migration::all)
        // Chứng từ kế toán lưu ít nhất 10 năm, kể cả khi xoá hẳn khách (Luật Kế toán 88/2015, Điều 41).
        .retained_tables([
            "invoices_series",
            "invoices_documents",
            "invoices_lines",
            "invoices_mandates",
            "invoices_archives",
        ])
        .records(entity::records())
        .permissions(permissions::all())
        .events(events::all())
        .unstable(|unstable| unstable.facts(events::facts()))
        .schedules([
            Schedule::new(issue::POLL_EINVOICES, issue::POLL_EINVOICES, Duration::from_secs(300)),
            Schedule::new(
                retention::PURGE_EXPIRED,
                retention::PURGE_EXPIRED,
                Duration::from_secs(86_400),
            ),
        ])
        .cross_tenant([issue::SWEEP_SUBMITTING, retention::SWEEP_EXPIRED])
        // Tách / gộp khách (bước 38).
        .relocation(
            Relocation::new()
                .by_org(&[
                    "invoices_series",
                    "invoices_documents",
                    "invoices_templates",
                    "invoices_exports",
                ])
                .follow("invoices_lines", "document_id", "invoices_documents")
                .table("invoices_mandates", TablePolicy::ByOrg { column: "principal_org_id" })
                .stay(&["invoices_archives"]),
        )
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = Arc::new(InvoicesService {
            tenants: context.kernel()?,
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            tax: context.require::<dyn autoxide_tax::api::TaxEngine>()?,
            ledger: context.require::<dyn autoxide_ledger::api::Ledger>()?,
            providers: context
                .contributions::<dyn autoxide_kernel::unstable::einvoice::EInvoiceProvider>(),
            templates: context.require::<autoxide_kernel::unstable::template::TemplateEngine>()?,
            storage: context.require::<dyn autoxide_kernel::unstable::storage::Storage>().ok(),
        });
        context.provide::<dyn api::Invoices>(Arc::new(provider::Provider(service.clone())))?;
        context.job(JobRegistration::new(
            issue::SUBMIT_EINVOICE,
            Arc::new(issue::SubmitJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            issue::POLL_EINVOICES,
            Arc::new(issue::PollJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            exports::BUILD_EXPORT,
            Arc::new(exports::BuildExportJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            retention::PURGE_EXPIRED,
            Arc::new(retention::PurgeExpiredJob(service.clone())),
        ))?;
        context.tools(tools::all(&service))?;
        context.routes(
            http::routes(service.clone())
                .merge(http_documents::routes(service.clone()))
                .merge(http_print::routes(service.clone()))
                .merge(vat::routes(service)),
        )
    }
}
