//! Module `organizations`: cây tổ chức trong mỗi khách — trụ sở → vùng → cửa
//! hàng / kho / người bán…, loại nút do khách tự đặt, vòng đời của nút (chờ duyệt, hoạt động, tạm
//! khoá, lưu trữ: khoá một nút thì cả nhánh ngừng ghi), dời nút.
//!
//! Cấu trúc cây ở kernel (`autoxide_kernel::tenancy::OrgTree`) để module nào cũng lọc dữ
//! liệu của mình theo nhánh được; module này giữ phần nghĩa của nút và API quản lý cây.

pub mod api;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod config;
mod content;
mod entity;
mod events;
mod export;
mod figures;
mod find;
mod groups;
mod http;
mod http_groups;
mod http_settings;
mod migration;
mod permissions;
mod service;
mod settings;
mod settings_rename;
mod tools;
mod tools_groups;
mod tools_settings;
mod tools_types;
mod unit_resource;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_mcp;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantSeed;

use crate::config::OrganizationsConfig;
use crate::service::OrgService;

/// Lệnh người vận hành gieo dữ liệu đo vào khách nêu theo tên (chỉ có khi bật feature `bench-seed`; khai luôn để
/// danh sách lý do xuyên khách của module không đổi theo feature).
pub(crate) const BENCH_SEED: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "organizations.bench_seed",
        "The operator's benchmark seed command fills the tenant it names by short name with made-up organization units, groups and members.",
    );

/// Module `organizations`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    OrganizationsModule::default()
}

#[derive(Default)]
struct OrganizationsModule {
    config: Option<OrganizationsConfig>,
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, seed khách mới, trait cho module khác).
impl Module for OrganizationsModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::tenancy::Relocation;
        use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
        use autoxide_kernel::unstable::tenancy::TablePolicy;
        let navigation = Navigation::default()
            .group(NavGroup::new("organization", "Organization", "sitemap", 90))
            .item(
                NavItem::new("organization.tree", "organization", "Organization tree", 10)
                    .permissions(&[crate::permissions::UNITS_READ.permission()]),
            );
        Manifest::new(
            "organizations",
            "The organization tree inside each tenant (head office, regions, stores, sellers…), its \
             unit types, life cycle and settings.",
        )
        // Kiểm địa chỉ của nút qua module `address` khi app có nó (`service/address.rs`).
        .optional::<dyn autoxide_address::api::AdministrativeUnits>()
        // Module nền: không gói nào tắt được.
        .always_enabled()
        .navigation(navigation)
        // Tách / gộp khách.
        .relocation(
            Relocation::new()
                .copy_on_split(&["organizations_unit_type"])
                .table("organizations_unit", TablePolicy::OrgTree { id: "id", parent: "parent_id" })
                .by_org(&["organizations_setting"])
                // Nhóm nút: nhóm chép sang khách mới khi tách (nhập khi gộp), thành viên đi theo
                // nút của nó.
                .copy_on_split(&["organizations_group"])
                .table("organizations_group_member", TablePolicy::ByOrg { column: "org_id" }),
        )
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::Unit>(),
            RecordInfo::of::<entity::UnitType>(),
            RecordInfo::of::<entity::Setting>(),
            RecordInfo::of::<entity::Group>(),
            RecordInfo::of::<entity::GroupMember>(),
        ])
        .org_settings(settings::all())
        .limits([service::UNITS_LIMIT])
        .permissions(permissions::all())
        .cross_tenant([BENCH_SEED, settings_rename::RENAMED_SETTINGS])
        // Giá trị của cài đặt đổi tên chuyển sang khoá mới (`settings_rename.rs`).
        .schedules([settings_rename::schedule()])
        .events(events::all())
        .exporters([export::UNITS_EXPORT])
        .translation("vi", include_str!("../locales/vi.json"))
        .unstable(|unstable| {
            unstable.content(content::KINDS.iter().copied(), content::FIELDS.iter().copied())
        })
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(OrganizationsConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .ok_or_else(|| Error::internal("module `organizations` started before `configure`"))?;
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu đích cho trình biên dịch biết lấy handle nào.
        let mut service = OrgService::new(context.kernel()?, config, context.kernel()?);
        service.entitlements = context.kernel()?;
        // Kho giá trị theo nút cắm vào hệ cài đặt của kernel: đọc có cache, lưu có kiểm chéo.
        let settings = context.require::<autoxide_kernel::unstable::tenancy::SettingSystem>()?;
        settings.use_org_store(Arc::new(settings::Store(service.catalog.clone())))?;
        service.settings = Some(settings.as_ref().clone());
        // Kiểm địa chỉ của nút nếu app có module `address` (đăng ký trước `organizations`); không có thì nút không nhận
        // địa chỉ.
        service.addresses = context.optional::<dyn autoxide_address::api::AdministrativeUnits>()?;
        service.recheck = Some(context.recheck());
        context.usage_counter(&service::UNITS_LIMIT, Arc::new(service::UnitCounter))?;
        context.job(autoxide_kernel::job::JobRegistration::new(
            settings_rename::MOVE_JOB,
            settings_rename::job(service.catalog.clone(), service.settings.clone()),
        ))?;
        let service = Arc::new(service);
        context.resource_type(unit_resource::UNIT, Arc::new(unit_resource::UnitResolver))?;
        // Người duyệt lệnh của agent thấy tên nút cạnh `org_id`, chỉ nút họ được xem.
        context.record_labels(unit_resource::UNIT_FIELDS, Arc::new(unit_resource::UnitLabels))?;
        // Khách mới bắt đầu với nút gốc.
        context.contribute::<dyn TenantSeed>(service.clone())?;
        context.contribute::<dyn autoxide_kernel::figures::FigureSource>(Arc::new(
            figures::PendingUnits,
        ))?;
        context.contribute::<dyn autoxide_kernel::find::FinderSource>(Arc::new(find::Units))?;
        context.contribute::<dyn autoxide_kernel::unstable::content::ContentSource>(Arc::new(
            content::OrgContent,
        ))?;
        context.export_handler(
            &export::UNITS_EXPORT,
            Arc::new(export::UnitsExport(service.clone())),
        )?;
        // Lệnh sinh dữ liệu đo: chỉ có khi bật cargo feature `bench-seed`.
        #[cfg(feature = "bench-seed")]
        context.task(bench_seed::task(context.kernel()?, service.clone(), config.max_depth))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        // Kernel hỏi "nút này có thuộc khách không" (gắn tên miền với một cửa hàng…).
        context.provide::<dyn autoxide_kernel::unstable::tenancy::OrgNodes>(service.clone())?;
        context.provide::<dyn api::OrgGroups>(service.clone())?;
        context.provide::<dyn api::OrgDirectory>(service)
    }
}
