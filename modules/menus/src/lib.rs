//! Module `menus`: menu của website (thanh danh mục, bảng xổ lớn, menu chân trang, menu phụ) do
//! người quản trị dựng, mục trỏ tới địa chỉ hay tới đối tượng của bất kỳ module nào qua sổ đối
//! tượng của kernel (D-238, bước 68). Không nhầm với sổ điều hướng của bước 51
//! (`Module::navigation`): đó là menu của trang quản trị.
//!
//! Mọi bảng theo khách (bước 33): menu, cache menu công khai và lệnh nhập menu cũ đều của một
//! khách.
//!
//! Đăng ký SAU `media` (ảnh của ô gợi ý) và `content` (nhập menu cũ); đối tượng của module đăng
//! ký sau vẫn tra được, vì sổ đối tượng đọc lúc chạy.

mod blocks;
mod client_config;
mod config;
mod entity;
mod events;
mod http;
mod items;
mod legacy;
mod migration;
mod permissions;
mod public;
mod relocation;
mod sample;
mod service;
mod tools;
mod usages;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_content::api::LegacyMenus;
use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_media::api::Media;

use crate::config::MenusConfig;
use crate::service::{Dependencies, MenuService};

/// Module `menus`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    MenusModule::default()
}

#[derive(Default)]
struct MenusModule {
    config: Option<MenusConfig>,
}

// Hợp đồng module (D-20261126-module-manifest): `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, khối, lệnh nhập menu cũ, cấu hình cho giao diện…).
impl Module for MenusModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::module::navigation::{NavGroup, NavItem, Navigation};
        // Không nhầm với sổ điều hướng của trang quản trị: đây chính là sổ đó, mục "Menus" của nhóm nội dung.
        let navigation =
            Navigation::default().group(NavGroup::new("content", "Content", "file", 50)).item(
                NavItem::new("content.menus", "content", "Menus", 30)
                    .permissions(&[crate::permissions::MENUS_READ]),
            );
        Manifest::new(
            "menus",
            "Website menus (top bar, mega menu, footer) whose items point to addresses or to \
             records of any module.",
        )
        .navigation(navigation)
        // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được
        // bật kèm (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
        .depends_on(["media"])
        // Tách / gộp khách (bước 38): chính sách ở `relocation.rs`.
        .relocation(relocation::relocation())
        .migrations(migration::all)
        .records([RecordInfo::of::<entity::menu::Menu>(), RecordInfo::of::<entity::item::Item>()])
        .tenant_settings([config::TENANT_LOCALES, config::TENANT_DEFAULT_LOCALE])
        .permissions(permissions::all())
        .events(events::all())
        .translation("vi", include_str!("../locales/vi.json"))
        .unstable(|unstable| unstable.blocks(blocks::all()))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(MenusConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `menus` started before it was configured"))?;
        let databases: autoxide_kernel::tenancy::DatabaseRegistry = context.kernel()?;
        let dependencies = Dependencies {
            resources: context.kernel()?,
            media: context.require::<dyn Media>()?,
            // Không có `content` thì không có menu cũ để nhập: module vẫn chạy, chỉ lệnh nhập báo
            // không có nguồn.
            legacy: context.require::<dyn LegacyMenus>().ok(),
            // Tuỳ chọn như `legacy`: không có `organizations` thì mọi website dùng cấu hình chung.
            orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>().ok(),
        };
        // Luật chéo lúc lưu (D-20261128-settings-one-system): ngôn ngữ mặc định đã đặt phải thuộc danh sách ngôn ngữ.
        let server_locales = config.locales.clone();
        context.require::<autoxide_kernel::tenancy::SettingSystem>()?.rule(
            autoxide_kernel::tenancy::SettingRule::new(
                &[config::TENANT_LOCALES.name(), config::TENANT_DEFAULT_LOCALE.name()],
                move |view| config::locales_fit(view, &server_locales),
            ),
        )?;
        let service = Arc::new(MenuService::new(context.kernel()?, dependencies, config.clone()));
        context.contribute::<dyn autoxide_kernel::unstable::usages::ReferenceSource>(Arc::new(
            usages::Menus,
        ))?;
        // Khối `menus.menu` của trang dựng từ khối (bước 67).
        context.block_data(blocks::MENU.name, Arc::new(blocks::MenuBlocks(service.clone())))?;
        // Dữ liệu mẫu cho khách mới (gói có `sample_data`) và cho `autoxide demo`.
        context.contribute::<dyn autoxide_kernel::tenancy::SampleData>(Arc::new(
            sample::SampleMenus(service.clone()),
        ))?;
        // Ngôn ngữ là cấu hình theo khách: request xác định được khách thì lấy của khách.
        if let Some(section) = client_config::section(&config)? {
            context.client_config(
                section.per_tenant(Arc::new(client_config::TenantLanguages(service.clone()))),
            )?;
        }
        context.task(legacy::task(service.clone(), databases))?;
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service))
    }
}
