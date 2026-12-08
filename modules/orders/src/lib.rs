//! Module `orders` (bước 45): giỏ hàng cho người mua và vãng lai, đặt hàng là chuỗi giữ chỗ có hạn
//! (tồn kho, lượt khuyến mại) rồi tạo đơn có số tuần tự, thanh toán qua đối tác có giấy phép theo
//! chế độ dòng tiền của khách, máy trạng thái của đơn, đổi trả, hoàn tiền, hoá đơn điện tử, bán tại
//! quầy, đánh giá sau mua. Gọi `catalog`, `inventory`, `promotions`, `shipping`, `tax`, `ledger` qua
//! `api` của chúng; core không bao giờ tự giữ tiền của người mua.
//! Đặc tả: `docs/steps/45-orders.md`.

mod abandoned;
mod accounting;
mod actions;
mod advance;
mod advance_cancel;
mod advance_flow;
pub mod api;
mod blocks;
mod buyer_identity;
mod carts;
mod checkout;
mod config;
mod entity;
mod errors;
mod events;
mod extensions;
mod facts;
mod fulfillments;
mod guests;
mod holds;
mod http;
mod invoice_request;
mod invoicing;
mod jobs;
mod lifecycle;
mod local_year;
mod migration;
mod notices;
mod orders_read;
mod payment_attempts;
mod payment_retry;
mod payments;
mod permissions;
mod pickups;
mod policy;
mod pos;
mod preorders;
mod pricing;
mod privacy;
mod reasons;
mod refunds;
mod relocation;
mod reports;
mod return_refund;
mod returns;
mod returns_buyer;
mod review_stats;
mod reviews;
mod risk;
mod service;
mod shipping_events;
mod tenders;
mod tools;
mod warranty;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};

use crate::config::OrdersConfig;
use crate::extensions::Extensions;
use crate::service::OrdersService;

/// Module `orders`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    OrdersModule::default()
}

#[derive(Default)]
struct OrdersModule {
    /// Điểm cắm cho module đăng ký sau (bước 46–49); có từ lúc tạo để `start` trao ra ngoài.
    extensions: Arc<Extensions>,
    config: Option<OrdersConfig>,
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, job, event nghe, nguồn xuất, trait cho module khác).
impl Module for OrdersModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "orders",
            "Orders: carts for buyers and guests, checkout with time-limited holds of stock and \
             promotions, orders with sequential numbers and a lifecycle, payments through licensed \
             partners, returns and refunds, electronic invoices, point of sale, product reviews.",
        )
        // Thử nghiệm từ bước 71 G1: chưa có người dùng thật. Chỉ chạy khi
        // `AUTOXIDE_MODULES` nêu tên.
        .stability(autoxide_kernel::module::Stability::Experimental)
        // Mã nhận hàng 6 số đọc ở quầy: ai có nó nhận được hàng — không vào bản xuất dữ liệu khách.
        .secret_columns([("orders_pickups", "code")])
        // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được
        // bật kèm (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
        .depends_on(["catalog"])
        .relocation(relocation::relocation())
        .migrations(migration::all)
        .records(entity::records())
        .permissions(permissions::all())
        .events(events::all())
        .org_settings(policy::all())
        .reason_lists(reasons::lists())
        .tenant_settings(guests::sms_templates())
        .schedules(jobs::schedules())
        .cross_tenant(jobs::CROSS_TENANT)
        .translation("vi", include_str!("../locales/vi.json"))
        .unstable(|unstable| {
            unstable
                .blocks(blocks::all())
                .facts(events::facts())
                // Trường tự định nghĩa của đơn (bước 51 P19): nội bộ (nhân sự), hay ô người mua nhập
                // lúc đặt hàng (`buyer_input` — "giờ nhận hàng mong muốn", "mã số thuế công ty").
                .custom_field_targets([
                    autoxide_kernel::unstable::custom_fields::CustomFieldTarget::new(
                        checkout::ORDER_TARGET,
                        permissions::READ.permission(),
                        permissions::MANAGE.permission(),
                    )
                    .visibilities(&["internal", "buyer_input"]),
                ])
        })
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(config::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self.config.clone().unwrap_or_default();
        // `catalog` bắt buộc (giá, biến thể); module khác chưa cài thì bước đó bỏ qua: không giữ
        // tồn, không khuyến mại, không phí giao, thuế 0.
        let sources = pricing::Sources {
            catalog: context.require::<dyn autoxide_catalog::api::Catalog>()?,
            inventory: context.require::<dyn autoxide_inventory::api::Inventory>().ok(),
            promotions: context.require::<dyn autoxide_promotions::api::Promotions>().ok(),
            shipping: context.require::<dyn autoxide_shipping::api::ShippingRates>().ok(),
            tax: context.require::<dyn autoxide_tax::api::TaxEngine>().ok(),
        };
        let parts = service::Parts {
            outbox: context.kernel()?,
            sources,
            address_book: context.require::<dyn autoxide_shipping::api::AddressBook>().ok(),
            units: context.require::<dyn autoxide_address::api::AdministrativeUnits>().ok(),
            extensions: self.extensions.clone(),
            tenants: context.kernel()?,
            // `ledger` đăng ký trước `orders`; chưa cài thì chỉ nhận COD.
            ledger: context.require::<dyn autoxide_ledger::api::Ledger>().ok(),
            secret: (*context.require::<autoxide_kernel::secret::SecretKey>()?).clone(),
            // Chính sách theo nút đọc từ cài đặt kế thừa; chưa cài `organizations`: mặc định.
            orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            reasons: context.kernel()?,
            // Ảnh kèm yêu cầu trả: hỏi `media` ai đã tải lên (chưa cài: không nhận ảnh).
            media: context.require::<dyn autoxide_media::api::Media>().ok(),
            sms: context.require::<dyn autoxide_kernel::unstable::sms::SmsSender>().ok(),
            // Ngân sách mã SMS chung (kernel luôn cung cấp): chặn dội SMS qua tra đơn / đổi địa chỉ.
            sms_codes: (*context
                .require::<autoxide_kernel::unstable::throttle::SmsCodeBudget>()?)
            .clone(),
            // `support` đăng ký trước `orders`; chưa cài thì nút "mở hỗ trợ" trả 404.
            support: context.require::<dyn autoxide_support::api::SupportIntake>().ok(),
            translations: context.translations().clone(),
            settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?,
            // `invoices`, `notifications` đăng ký trước `orders`; chưa cài thì bỏ bước đó.
            invoices: context.require::<dyn autoxide_invoices::api::Invoices>().ok(),
            notifier: context.require::<dyn autoxide_notifications::api::Notifier>().ok(),
            posting: context.kernel()?,
            text_model: context.require::<dyn autoxide_kernel::unstable::ai::TextModel>().ok(),
            custom_fields: context.kernel()?,
            // `compliance` đăng ký trước `orders`: ẩn đánh giá chỉ vì lý do luật cho (LG-12).
            moderation: context
                .require::<dyn autoxide_kernel::unstable::moderation::ModerationPolicy>()
                .ok(),
        };
        if let Some(notifier) = &parts.notifier {
            notices::declare(notifier.as_ref())?;
        }
        let service = Arc::new(OrdersService::new(parts, config));
        // `Arc<OrdersService>` tự đổi thành `Arc<dyn Orders>`: module khác chỉ thấy trait.
        // Đơn đặt bằng tài khoản: vào bản xuất dữ liệu cá nhân (rà soát bảo mật 2026-11).
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(
            privacy::OrderPrivacy,
        ))?;
        context.provide::<dyn api::Orders>(service.clone())?;
        context.provide::<dyn api::OrderHolds>(service.clone())?;
        context.provide::<dyn api::OrderRefunds>(service.clone())?;
        context.provide::<dyn api::OrderLookups>(service.clone())?;
        context
            .provide::<dyn autoxide_kernel::unstable::sms::VerifiedPhoneTokens>(service.clone())?;
        // Khối đánh giá cho trang dựng từ khối (bước 67); ba khối nút chỉ có props.
        context
            .block_data(blocks::REVIEWS.name, Arc::new(blocks::ReviewBlocks(service.clone())))?;
        // Trả lời tự động về trạng thái đơn cho `support`, khi có `support`.
        if let Ok(facts) = context.require::<dyn autoxide_support::api::SupportFacts>() {
            facts.attach(Arc::new(facts::OrderFacts::new(context.translations().clone())))?;
        }
        // Nhãn `verified_buyer` trên sản phẩm (hỏi đáp, bình luận); xuất đơn qua xuất chung.
        context.badge_source(
            "catalog.product",
            &["verified_buyer"],
            Arc::new(reviews::VerifiedBuyer(service.clone())),
        )?;
        context.contribute::<dyn autoxide_kernel::unstable::list_exports::ExportSource>(
            Arc::new(reports::OrderExport(service.clone())),
        )?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        for job in jobs::registrations(&service) {
            context.job(job)?;
        }
        for subscription in subscriptions(&service) {
            context.subscribe(subscription)?;
        }
        // `Arc<Extensions>` tự đổi thành `Arc<dyn OrderExtensions>`: module khác chỉ thấy trait.
        context.provide::<dyn api::OrderExtensions>(self.extensions.clone())?;
        Ok(())
    }

    // Chế độ "nghỉ" (bước 70 P9): module tắt vẫn xuất đơn của người dùng và xoá đánh giá của họ khi
    // tài khoản bị xoá.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::OrderPrivacy))?;
        context.on_user_deleted(Arc::new(reviews::UserDeleted))?;
        // Giỏ quá hạn vẫn được xoá khi module tắt, theo lịch `orders.purge_carts`, chỉ ở database có bảng của
        // `orders`. Các job còn lại (huỷ đơn quá hạn thanh toán, hoàn tiền…) là nghiệp vụ, không chạy khi tắt.
        context.retention_job(autoxide_kernel::job::JobRegistration::new(
            jobs::PURGE_CARTS,
            Arc::new(jobs::DormantPurge),
        ))
    }
}

/// Event module nghe: giữ tồn, kế toán, giao hàng, đặt trước, hoá đơn, thông báo, đánh giá, rủi ro, bảo hành,
/// thanh toán / hoàn ở `ledger`.
fn subscriptions(service: &Arc<OrdersService>) -> Vec<autoxide_kernel::event::Subscription> {
    let service = service.clone();
    let mut all = holds::subscriptions(&service);
    all.extend(accounting::subscriptions(&service));
    all.extend(shipping_events::subscriptions(&service));
    all.extend(preorders::subscriptions(&service));
    all.extend(invoicing::subscriptions(&service));
    all.extend(notices::subscriptions(&service));
    all.extend(reviews::subscriptions());
    all.extend(risk::subscriptions(&service));
    all.extend(warranty::subscriptions(&service));
    // Thanh toán xong ở `ledger` (có thể chưa cài: `optional`).
    all.push(autoxide_kernel::event::Subscription::optional(
        payments::LEDGER_PAYMENT_SUCCEEDED,
        Arc::new(payments::LedgerEvents(service.clone())),
    ));
    // Cổng hoàn xong sau (lượt hoàn `pending`).
    all.push(autoxide_kernel::event::Subscription::optional(
        refunds::LEDGER_PAYMENT_REFUNDED,
        Arc::new(refunds::LedgerRefunds(service)),
    ));
    all
}
