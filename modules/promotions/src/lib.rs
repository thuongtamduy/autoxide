//! Module `promotions` (bước 43): chương trình khuyến mại là luật — giảm tự động, coupon, voucher
//! trong ví; mua X tặng Y, flash sale, bậc thang, combo, mua kèm, chọn quà; cộng dồn theo ba lớp
//! `product` / `order` / `shipping`; giữ → xác nhận → trả lượt dùng cho `orders`; hạn mức pháp
//! luật là dữ liệu có ngày hiệu lực. `orders` (bước 45) gọi `autoxide_promotions::api`.
//! Đặc tả: `docs/steps/43-promotions.md`.

pub mod api;
mod blocks;
mod codes;
mod compiled;
mod compliance;
mod config;
mod engine;
mod entity;
mod evaluate;
mod events;
mod for_product;
mod http;
mod insights;
mod jobs;
mod legal;
mod migration;
mod model;
mod notices;
mod participations;
mod permissions;
mod programs;
mod provider;
mod public;
mod reasons;
mod redemption;
mod relocation;
mod reminders;
mod resource;
mod service;
mod settings;
mod tools;
mod vouchers;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::EventInfo;
use autoxide_kernel::migration::prelude::MigrationTrait;
use autoxide_kernel::module::{Module, StartContext};

use crate::config::PromotionsConfig;
use crate::service::PromotionsService;

/// Module `promotions`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    PromotionsModule::default()
}

#[derive(Default)]
struct PromotionsModule {
    config: Option<PromotionsConfig>,
    /// Có sau `start`.
    service: Option<Arc<PromotionsService>>,
}

impl Module for PromotionsModule {
    fn name(&self) -> &'static str {
        "promotions"
    }

    // Thử nghiệm từ bước 71 G1 (D-20261130-module-tiers-1-0): chưa có người dùng thật. Chỉ chạy khi
    // `AUTOXIDE_MODULES` nêu tên.
    fn stability(&self) -> autoxide_kernel::module::Stability {
        autoxide_kernel::module::Stability::Experimental
    }

    // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được
    // bật kèm (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
    fn depends_on(&self) -> Vec<&'static str> {
        vec!["catalog"]
    }

    fn description(&self) -> &'static str {
        "Promotions as rules: automatic discounts, coupons and vouchers, flash sales, tiers, \
         bundles and gifts, stacking in three classes, usage holds for orders and legal limits as \
         dated data."
    }

    fn migrations(&self) -> Vec<Box<dyn MigrationTrait>> {
        migration::all()
    }

    fn control_plane_tables(&self) -> Vec<&'static str> {
        // Dữ liệu luật dùng chung mọi khách (D-198); khai bằng chữ để `cargo xtask check` đọc được.
        vec!["promotions_legal_packs", "promotions_legal_limits", "promotions_notice_rules"]
    }

    fn org_settings(&self) -> Vec<autoxide_kernel::tenancy::OrgSetting> {
        settings::all()
    }

    fn limits(&self) -> Vec<autoxide_kernel::entitlement::Limit> {
        vec![programs::transitions::ACTIVE_PROMOTIONS]
    }

    fn relocation(&self) -> autoxide_kernel::tenancy::Relocation {
        relocation::relocation()
    }

    fn permissions(&self) -> Vec<Permission> {
        permissions::all()
    }

    fn blocks(&self) -> Vec<autoxide_kernel::unstable::blocks::BlockType> {
        blocks::all()
    }

    fn events(&self) -> Vec<EventInfo> {
        events::all()
    }

    fn translations(&self) -> Vec<(&'static str, &'static str)> {
        vec![("vi", include_str!("../locales/vi.json"))]
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(config::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self.config.clone().unwrap_or_default();
        // `catalog` đăng ký trước `promotions` (bắt buộc); `organizations` có thì đọc cài đặt kế
        // thừa và múi giờ cửa hàng.
        let catalog = context.require::<dyn autoxide_catalog::api::Catalog>()?;
        let orgs = context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok();
        // `notifications` có thì khai loại thông báo nhắc flash sale (đăng ký trước promotions).
        let notifier = context.require::<dyn autoxide_notifications::api::Notifier>().ok();
        if let Some(notifier) = &notifier {
            notifier.declare(reminders::FLASH_SALE_STARTING)?;
        }
        let service = Arc::new(PromotionsService {
            databases: context.tenancy(),
            outbox: context.outbox()?,
            entitlements: context.entitlements(),
            catalog,
            orgs,
            translations: context.translations().clone(),
            config,
            legal_cache: legal::LegalCache::default(),
            compiled: compiled::CompiledCache::default(),
            jobs: context.jobs(),
            consents: context.require::<dyn autoxide_compliance::api::ConsentLedger>().ok(),
            notifier,
        });
        context.personal_data(Arc::new(vouchers::PromotionsPrivacy))?;
        context.resource_type(resource::PROMOTION, Arc::new(resource::PromotionResolver))?;
        // Khối flash sale và lưu voucher cho trang dựng từ khối (bước 67).
        let block_data = Arc::new(blocks::PromotionBlocks(service.clone()));
        for block in blocks::all() {
            context.block_data(block.name, block_data.clone())?;
        }
        self.service = Some(service.clone());
        // `catalog` không gọi thẳng `dyn Promotions` được (promotions phụ thuộc catalog — gọi ngược
        // là vòng phụ thuộc), nên promotions cắm nguồn giá giảm tự động vào catalog. Catalog thật
        // luôn có điểm cắm; bản giả trong test có thể không có thì bỏ qua.
        if let Ok(extensions) = context.require::<dyn autoxide_catalog::api::CatalogExtensions>() {
            extensions.set_sale_price_source(Arc::new(provider::SalePrices(service.clone())));
        }
        // `Arc<Provider>` tự đổi thành `Arc<dyn Promotions>`: module khác chỉ thấy trait.
        context.provide::<dyn api::Promotions>(Arc::new(provider::Provider(service)))
    }

    fn routes(&self) -> utoipa_axum::router::OpenApiRouter {
        self.service.clone().map_or_else(utoipa_axum::router::OpenApiRouter::new, http::routes)
    }

    fn tools(&self) -> Vec<autoxide_kernel::mcp::Tool> {
        self.service.as_ref().map_or_else(Vec::new, tools::all)
    }

    fn jobs(&self) -> Vec<autoxide_kernel::job::JobRegistration> {
        self.service.as_ref().map_or_else(Vec::new, jobs::registrations)
    }

    fn schedules(&self) -> Vec<autoxide_kernel::job::Schedule> {
        jobs::schedules()
    }

    fn subscriptions(&self) -> Vec<autoxide_kernel::event::Subscription> {
        vec![autoxide_kernel::event::Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            Arc::new(vouchers::PromotionsPrivacy),
        )]
    }

    // Chế độ "nghỉ" (bước 70 P9): module tắt vẫn xuất ví voucher và thu hồi voucher của tài khoản bị xoá.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.personal_data(Arc::new(vouchers::PromotionsPrivacy))?;
        context.on_user_deleted(Arc::new(vouchers::PromotionsPrivacy))
    }

    fn tasks(&self) -> Vec<autoxide_kernel::task::Task> {
        self.service.clone().map_or_else(Vec::new, |service| vec![legal::task(service)])
    }

    fn checks(&self) -> Vec<autoxide_kernel::doctor::Check> {
        self.service.clone().map_or_else(Vec::new, |service| {
            vec![autoxide_kernel::doctor::Check::new(
                "promotion_limits",
                "Promotion law limits are loaded and none ends soon without one after it.",
                Arc::new(legal::LegalCheck(service)),
            )]
        })
    }
}
