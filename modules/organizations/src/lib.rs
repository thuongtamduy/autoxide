//! Module `organizations`: cây tổ chức trong mỗi khách (bước 34, D-185) — trụ sở → vùng → cửa
//! hàng / kho / người bán…, loại nút do khách tự đặt, vòng đời của nút (chờ duyệt, hoạt động, tạm
//! khoá, lưu trữ: khoá một nút thì cả nhánh ngừng ghi), dời nút.
//!
//! Cấu trúc cây ở kernel (`autoxide_kernel::tenancy::OrgTree`, D-303) để module nào cũng lọc dữ
//! liệu của mình theo nhánh được; module này giữ phần nghĩa của nút và API quản lý cây.

pub mod api;
mod config;
mod entity;
mod events;
mod groups;
mod http;
mod http_groups;
mod http_profile;
mod migration;
mod permissions;
mod profile;
mod service;
mod settings;
mod storefront;
mod suggest;
mod tools;
mod tools_groups;
mod unit_resource;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantSeed;

use crate::config::OrganizationsConfig;
use crate::service::OrgService;

/// Module `organizations`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    OrganizationsModule::default()
}

#[derive(Default)]
struct OrganizationsModule {
    config: Option<OrganizationsConfig>,
}

// Hợp đồng module (D-20261126-module-manifest): `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, seed khách mới, trait cho module khác).
impl Module for OrganizationsModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::module::navigation::{NavGroup, NavItem, Navigation};
        use autoxide_kernel::tenancy::{Relocation, TablePolicy};
        let navigation = Navigation::default()
            .group(NavGroup::new("organization", "Organization", "sitemap", 90))
            .item(
                NavItem::new("organization.tree", "organization", "Organization tree", 10)
                    .permissions(&[crate::permissions::UNITS_READ]),
            );
        Manifest::new(
            "organizations",
            "The organization tree inside each tenant (head office, regions, stores, sellers…), its \
             unit types, life cycle and settings.",
        )
        // Module nền: không gói nào tắt được (bước 35, D-323).
        .always_enabled()
        .navigation(navigation)
        // Tách / gộp khách (bước 38, D-20261118-step38-relocation).
        .relocation(
            Relocation::new()
                .copy_on_split(&["organizations_unit_type"])
                .table("organizations_unit", TablePolicy::OrgTree { id: "id", parent: "parent_id" })
                .by_org(&["organizations_setting", "organizations_profile"])
                // Nhóm nút (D-232): nhóm chép sang khách mới khi tách (nhập khi gộp), thành viên đi theo
                // nút của nó.
                .copy_on_split(&["organizations_group"])
                .table("organizations_group_member", TablePolicy::ByOrg { column: "org_id" }),
        )
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::Unit>(),
            RecordInfo::of::<entity::UnitType>(),
            RecordInfo::of::<entity::Setting>(),
            RecordInfo::of::<entity::ProfileRow>(),
            RecordInfo::of::<entity::Group>(),
            RecordInfo::of::<entity::GroupMember>(),
        ])
        .org_settings(settings::all())
        .limits([service::UNITS_LIMIT])
        .permissions(permissions::all())
        .events(events::all())
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(OrganizationsConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .ok_or_else(|| Error::internal("module `organizations` started before `configure`"))?;
        let units = context.require::<dyn autoxide_address::api::AdministrativeUnits>().ok();
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu đích cho trình biên dịch biết lấy handle nào.
        let mut service =
            OrgService::new(context.kernel()?, config, context.kernel()?).with_units(units);
        service.entitlements = context.kernel()?;
        // Kho giá trị theo nút cắm vào hệ cài đặt của kernel: đọc có cache, lưu có kiểm chéo.
        let settings = context.require::<autoxide_kernel::tenancy::SettingSystem>()?;
        settings.use_org_store(Arc::new(settings::Store))?;
        service.settings = Some(settings.as_ref().clone());
        context.usage_counter(&service::UNITS_LIMIT, Arc::new(service::UnitCounter))?;
        let service = Arc::new(service);
        context.resource_type(profile::STORE, Arc::new(profile::StoreResolver))?;
        context.resource_type(unit_resource::UNIT, Arc::new(unit_resource::UnitResolver))?;
        // Gợi ý tìm của website (D-201): cửa hàng công khai.
        context.contribute::<dyn autoxide_kernel::unstable::suggest::SuggestSource>(Arc::new(
            suggest::Stores(service.clone()),
        ))?;
        // Khách mới bắt đầu với nút gốc.
        context.contribute::<dyn TenantSeed>(service.clone())?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        // Kernel hỏi "nút này có thuộc khách không" (gắn tên miền với một cửa hàng…).
        context.provide::<dyn autoxide_kernel::tenancy::OrgNodes>(service.clone())?;
        context.provide::<dyn api::OrgGroups>(service.clone())?;
        context.provide::<dyn api::OrgDirectory>(service)
    }
}
