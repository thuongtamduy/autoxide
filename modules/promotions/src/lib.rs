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

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, Module, StartContext};

use crate::config::PromotionsConfig;
use crate::service::PromotionsService;

/// Module `promotions`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    PromotionsModule::default()
}

#[derive(Default)]
struct PromotionsModule {
    config: Option<PromotionsConfig>,
}

// Hợp đồng module (D-20261126-module-manifest): `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, job, trait cho module khác).
impl Module for PromotionsModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "promotions",
            "Promotions as rules: automatic discounts, coupons and vouchers, flash sales, tiers, \
             bundles and gifts, stacking in three classes, usage holds for orders and legal limits as \
             dated data.",
        )
        // Thử nghiệm từ bước 71 G1 (D-20261130-module-tiers-1-0): chưa có người dùng thật. Chỉ chạy khi
        // `AUTOXIDE_MODULES` nêu tên.
        .stability(autoxide_kernel::module::Stability::Experimental)
        // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được
        // bật kèm (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
        .depends_on(["catalog"])
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::promotion::Model>(),
            RecordInfo::of::<entity::translation::Model>(),
            RecordInfo::of::<entity::target::Model>(),
            RecordInfo::of::<entity::customer_group::Model>(),
            RecordInfo::of::<entity::channel::Model>(),
            RecordInfo::of::<entity::condition::Model>(),
            RecordInfo::of::<entity::schedule::Model>(),
            RecordInfo::of::<entity::tier::Model>(),
            RecordInfo::of::<entity::gift_option::Model>(),
            RecordInfo::of::<entity::code::Model>(),
            RecordInfo::of::<entity::voucher::Model>(),
            RecordInfo::of::<entity::flash_item::Model>(),
            RecordInfo::of::<entity::funding::Model>(),
            RecordInfo::of::<entity::participation::Model>(),
            RecordInfo::of::<entity::customer_usage::Model>(),
            RecordInfo::of::<entity::daily_usage::Model>(),
            RecordInfo::of::<entity::redemption::Model>(),
            RecordInfo::of::<entity::hold::Model>(),
            RecordInfo::of::<entity::stats::Model>(),
            RecordInfo::of::<entity::version::Model>(),
            RecordInfo::of::<entity::notice::Model>(),
            RecordInfo::of::<entity::reminder::Model>(),
            RecordInfo::of::<entity::legal_pack::Model>(),
            RecordInfo::of::<entity::legal_limit::Model>(),
            RecordInfo::of::<entity::notice_rule::Model>(),
            RecordInfo::of::<entity::revision::Model>(),
        ])
        // Dữ liệu luật dùng chung mọi khách (D-198); khai bằng chữ để `cargo xtask check` đọc được.
        .control_plane_tables([
            "promotions_legal_packs",
            "promotions_legal_limits",
            "promotions_notice_rules",
        ])
        .org_settings(settings::all())
        .limits([programs::transitions::ACTIVE_PROMOTIONS])
        // Tách / gộp khách (bước 38, D-20261118-step38-relocation).
        .relocation(relocation::relocation())
        .permissions(permissions::all())
        .events(events::all())
        .schedules(jobs::schedules())
        .translation("vi", include_str!("../locales/vi.json"))
        // Khối flash sale và lưu voucher cho trang dựng từ khối (bước 67).
        .unstable(|unstable| unstable.blocks(blocks::all()))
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
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu đích cho trình biên dịch biết lấy handle nào.
        let service = Arc::new(PromotionsService {
            databases: context.kernel()?,
            control: context.kernel()?,
            outbox: context.kernel()?,
            entitlements: context.kernel()?,
            catalog,
            orgs,
            translations: context.translations().clone(),
            config,
            legal_cache: legal::LegalCache::default(),
            compiled: compiled::CompiledCache::default(),
            jobs: context.kernel()?,
            consents: context.require::<dyn autoxide_compliance::api::ConsentLedger>().ok(),
            notifier,
        });
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(
            vouchers::PromotionsPrivacy,
        ))?;
        context.resource_type(resource::PROMOTION, Arc::new(resource::PromotionResolver))?;
        let block_data = Arc::new(blocks::PromotionBlocks(service.clone()));
        for block in blocks::all() {
            context.block_data(block.name, block_data.clone())?;
        }
        // `catalog` không gọi thẳng `dyn Promotions` được (promotions phụ thuộc catalog — gọi ngược
        // là vòng phụ thuộc), nên promotions cắm nguồn giá giảm tự động vào catalog. Catalog thật
        // luôn có điểm cắm; bản giả trong test có thể không có thì bỏ qua.
        if let Ok(extensions) = context.require::<dyn autoxide_catalog::api::CatalogExtensions>() {
            extensions.set_sale_price_source(Arc::new(provider::SalePrices(service.clone())));
        }
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            Arc::new(vouchers::PromotionsPrivacy),
        ))?;
        for job in jobs::registrations(&service) {
            context.job(job)?;
        }
        context.task(legal::task(service.clone()))?;
        context.check(autoxide_kernel::doctor::Check::new(
            "promotion_limits",
            "Promotion law limits are loaded and none ends soon without one after it.",
            Arc::new(legal::LegalCheck(service.clone())),
        ))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        // `Arc<Provider>` tự đổi thành `Arc<dyn Promotions>`: module khác chỉ thấy trait.
        context.provide::<dyn api::Promotions>(Arc::new(provider::Provider(service)))
    }

    // Chế độ "nghỉ" (bước 70 P9): module tắt vẫn xuất ví voucher và thu hồi voucher của tài khoản bị xoá.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(vouchers::PromotionsPrivacy))?;
        context.on_user_deleted(Arc::new(vouchers::PromotionsPrivacy))
    }
}
