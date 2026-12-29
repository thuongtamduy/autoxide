//! Module `address`: danh mục đơn vị hành chính dùng chung mọi
//! khách (Việt Nam sau sáp nhập 2025: tỉnh → xã / phường / đặc khu, không cấp huyện), nhập từ
//! nguồn chính thức (bộ đóng gói tự nhập bằng job `address.import_bundled`, bộ khác bằng lệnh
//! `autoxide task address.import`), tra công khai qua REST / MCP, và
//! kiểm địa chỉ cho module khác qua [`api::AdministrativeUnits`].

pub mod api;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod cross_tenant;
mod entity;
mod events;
mod http;
mod import;
mod mapping;
mod migration;
mod service;
mod tools;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::content::ContentField;

use crate::service::AddressService;

/// The `address` module, to register before every module that checks addresses (the binary does it in
/// `crates/app/src/modules.rs`).
pub fn module() -> impl Module {
    AddressModule
}

struct AddressModule;

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký
// những gì cần service (route, tool MCP, lệnh `autoxide task`, kiểm `autoxide doctor`, trait cho module khác).
impl Module for AddressModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "address",
            "Administrative units of Vietnam (provinces and communes after the 2025 merger) and \
             address checks, shared by every tenant.",
        )
        // Module nền: không gói nào tắt được.
        .always_enabled()
        .migrations(migration::all)
        .control_plane_tables([
            "address_dataset",
            "address_unit",
            "address_mapping_set",
            "address_unit_mapping",
        ])
        .records([
            RecordInfo::of::<entity::Dataset>(),
            RecordInfo::of::<entity::Unit>(),
            RecordInfo::of::<entity::MappingSet>(),
            RecordInfo::of::<entity::UnitMapping>(),
        ])
        .events(events::all())
        // Bản cài chưa có danh mục (hay vừa nâng lên bản đóng gói danh mục mới hơn) tự nhập bộ đóng gói.
        .schedules([import::schedule()])
        .cross_tenant(cross_tenant::ALL)
        .translation("vi", include_str!("../locales/vi.json"))
        // Không trường nào cho bộ quét nội dung đọc (docs/DECISIONS.md, "MCP bắt buộc, năm thứ làm khi cần").
        .unstable(|unstable| {
            unstable.content(
                [],
                [ContentField::never_the_rest(
                    "The official list of provinces and communes, the same for every tenant: \
                     nobody types content here.",
                )],
            )
        })
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let service = Arc::new(AddressService {
            control: context.kernel()?,
            tenants: context.kernel()?,
            outbox: context.kernel()?,
        });
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        context.task(import::task(service.clone()))?;
        context.job(autoxide_kernel::job::JobRegistration::new(
            import::IMPORT_JOB,
            Arc::new(import::ImportJob(service.clone())),
        ))?;
        // Lệnh sinh dữ liệu đo, chỉ có khi bật feature `bench-seed` (bản phát hành không có).
        #[cfg(feature = "bench-seed")]
        context.task(bench_seed::task(context.kernel()?))?;
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "administrative_units",
            "An official list of administrative units (Vietnam) is imported, for checking addresses.",
            Arc::new(Dataset(service.clone())),
        ))?;
        context.provide::<dyn api::AdministrativeUnits>(service)
    }
}

/// `autoxide doctor`: bộ dữ liệu đang dùng (nguồn, ngày hiệu lực) hay chưa nhập.
struct Dataset(Arc<AddressService>);

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::doctor::Probe for Dataset {
    async fn probe(&self) -> autoxide_kernel::unstable::doctor::Finding {
        use autoxide_kernel::unstable::doctor::Finding;
        let bundled = import::bundled();
        match self.0.latest("VN").await {
            Ok(Some(dataset))
                if bundled.as_ref().is_ok_and(|(manifest, sha)| {
                    *sha != dataset.sha256 && manifest.effective_from > dataset.effective_from
                }) =>
            {
                Finding::warning(format!(
                    "The list in use ({}, in force from {}) is older than the one shipped with this \
                     server.",
                    dataset.title, dataset.effective_from
                ))
                .with_hint(format!("Run `{}` to import the shipped list.", autoxide_kernel::program::command("task address.import")))
            }
            Ok(Some(dataset)) => Finding::ok(format!(
                "{} ({} provinces, {} communes), in force from {}, from {} retrieved on {}.",
                dataset.title,
                dataset.province_count,
                dataset.commune_count,
                dataset.effective_from,
                dataset.source_url,
                dataset.retrieved_on
            )),
            Ok(None) => Finding::warning("No list of administrative units is imported: addresses cannot be checked.")
                .with_hint(format!(
                    "Run `{}` to import the list shipped with the server (see docs/ADDRESS.md).",
                    autoxide_kernel::program::command("task address.import")
                )),
            Err(error) => Finding::failed(format!("cannot read the administrative units: {error}")),
        }
    }
}
