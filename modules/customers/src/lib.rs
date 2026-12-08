//! Module `customers`: khách hàng và giữ chân khách (bước 47).
//!
//! - Hồ sơ bán hàng của từng người mua trong khách: theo tài khoản người mua và / hoặc số điện
//!   thoại (khoá HMAC theo khách, như `orders`) — khách quen ở quầy không cần tài khoản.
//! - Lịch sử mua dựng từ event của `orders`, tổng chi, số đơn.
//! - Liên hệ đã che cho nhân viên; xem đủ cần permission riêng và ghi audit.
//! - Nhóm khách tay hay theo quy tắc, cắm vào `orders` cho bảng giá và khuyến mại.
//!
//! Đăng ký SAU `orders` (nghe event của nó, cắm vào `dyn OrderExtensions`). Đặc tả:
//! `docs/steps/47-customers.md`.

pub mod api;
mod config;
mod cross_tenant;
mod engagement;
mod entity;
mod errors;
mod events;
mod facts;
mod http;
mod jobs;
mod listing;
mod loyalty;
mod membership;
mod migration;
mod permissions;
mod privacy;
mod profiles;
mod recent_views;
mod referrals;
mod relocation;
mod resource;
mod segments;
mod service;
mod stored_value;
mod tools;
mod wishlist_alerts;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, Module, StartContext};

use crate::service::{CUSTOMER, CustomersService};

/// Module `customers`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    CustomersModule::default()
}

#[derive(Default)]
struct CustomersModule {
    config: Option<config::CustomersConfig>,
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, job, event nghe, kiểm tra, trait cho module khác).
impl Module for CustomersModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
        let navigation = Navigation::default()
            .group(NavGroup::new("customers", "Customers", "users", 60))
            .item(
                NavItem::new("customers.list", "customers", "Customers", 20)
                    .permissions(&[permissions::READ.permission()]),
            )
            .item(
                NavItem::new("customers.groups", "customers", "Customer groups", 30)
                    .permissions(&[permissions::SEGMENTS_MANAGE.permission()]),
            );
        let mut schedules = membership::schedules();
        schedules.extend(jobs::schedules());
        Manifest::new(
            "customers",
            "Customer profiles keyed by buyer account or phone number, purchase history from orders, \
             masked contact details with audited reveal, and manual or rule-based customer groups for \
             price lists and promotions.",
        )
        // Thử nghiệm từ bước 71 G1: chưa có người dùng thật. Chỉ chạy khi
        // `AUTOXIDE_MODULES` nêu tên.
        .stability(autoxide_kernel::module::Stability::Experimental)
        .navigation(navigation)
        .relocation(relocation::relocation())
        .cross_tenant(cross_tenant::ALL)
        .migrations(migration::all)
        .records(entity::all())
        .retention(self.retention())
        .permissions(permissions::all())
        .events(events::all())
        .features([
            stored_value::GIFT_CARDS,
            stored_value::STORE_CREDIT,
            wishlist_alerts::WISHLIST_ALERTS,
        ])
        .schedules(schedules)
        .translation("vi", include_str!("../locales/vi.json"))
        // Trường tự định nghĩa của hồ sơ khách (bước 51 P19): nội bộ, nhân viên điền.
        .unstable(|unstable| {
            unstable.custom_field_targets([
                autoxide_kernel::unstable::custom_fields::CustomFieldTarget::new(
                    CUSTOMER,
                    permissions::READ.permission(),
                    permissions::MANAGE.permission(),
                ),
            ])
        })
    }

    fn configure(
        &mut self,
        reader: &mut autoxide_kernel::config::ConfigReader<'_>,
    ) -> Result<(), autoxide_kernel::config::Invalid> {
        self.config = Some(config::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let notifier = context.require::<dyn autoxide_notifications::api::Notifier>().ok();
        if let Some(notifier) = &notifier {
            notifier.declare(engagement::CART_REMINDER)?;
            notifier.declare(wishlist_alerts::WISHLIST_ALERT)?;
        }
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu đích cho trình biên dịch biết lấy handle nào.
        let service = Arc::new(CustomersService {
            tenants: context.kernel()?,
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            secret: (*context.require::<autoxide_kernel::secret::SecretKey>()?).clone(),
            // `compliance` đăng ký trước; thiếu thì không gắn hồ sơ theo số đã xác thực.
            accounts: context.require::<dyn autoxide_compliance::api::AccountVerification>().ok(),
            custom_fields: context.kernel()?,
            ledger: context.require::<dyn autoxide_ledger::api::Ledger>().ok(),
            promotions: context.require::<dyn autoxide_promotions::api::Promotions>().ok(),
            consents: context.require::<dyn autoxide_compliance::api::ConsentLedger>().ok(),
            notifier,
            config: self.config.clone().unwrap_or_default(),
            catalog: context.require::<dyn autoxide_catalog::api::Catalog>().ok(),
            inventory: context.require::<dyn autoxide_inventory::api::Inventory>().ok(),
            rules: context.require::<dyn autoxide_compliance::api::ComplianceRules>().ok(),
            entitlements: context.kernel()?,
        });
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(
            privacy::CustomerPrivacy,
        ))?;
        // Hồ sơ là một loại đối tượng: nhãn và ghi chú nội bộ của bước 51 gắn lên nó.
        context.resource_type(CUSTOMER, Arc::new(resource::CustomerResolver))?;
        context.taggable(CUSTOMER, permissions::MANAGE.permission())?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        for job in
            membership::registrations(&service).into_iter().chain(jobs::registrations(&service))
        {
            context.job(job)?;
        }
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "customers.stored_value",
            "Gift cards and store credit stay off unless the operator turned them on on purpose.",
            Arc::new(stored_value::StoredValueCheck(service.config.stored_value_enabled)),
        ))?;
        subscribe(context, &service)?;
        let provider = Arc::new(membership::Provider(service.clone()));
        context.provide::<dyn api::Customers>(provider.clone())?;
        // `orders` đăng ký trước nên không `require` được `customers`: tự cắm nhóm khách vào điểm cắm
        // của nó. Không có `orders` (vd test) thì bỏ qua.
        if let Ok(extensions) = context.require::<dyn autoxide_orders::api::OrderExtensions>() {
            extensions.set_buyer_groups(provider)?;
            // Điểm thưởng là một cách trả tiền của đơn.
            extensions.add_tender(Arc::new(loyalty::tender::PointsTender(service.clone())))?;
            // Thẻ quà tặng / số dư: TẮT mặc định — tắt thì không cắm tender.
            if service.config.stored_value_enabled {
                extensions.add_tender(Arc::new(stored_value::GiftCardTender(service.clone())))?;
                extensions.add_tender(Arc::new(stored_value::StoreCreditTender(service)))?;
            }
        }
        Ok(())
    }

    // Chế độ "nghỉ" (bước 70 P9): module tắt vẫn xuất hồ sơ khách và xoá trường cá nhân.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::CustomerPrivacy))?;
        context.on_user_deleted(Arc::new(privacy::CustomerPrivacy))?;
        // Lịch sử xem hàng quá hạn vẫn được dọn khi module tắt, theo lịch `customers.purge_recent_views`, chỉ ở
        // database có bảng của `customers`.
        let Some(config) = &self.config else {
            tracing::warn!(
                "turned-off module `customers` has no readable configuration: its recently-viewed clean-up does not run"
            );
            return Ok(());
        };
        context.retention_job(autoxide_kernel::job::JobRegistration::new(
            engagement::PURGE_RECENT_VIEWS,
            Arc::new(engagement::DormantPurgeRecentViewsJob(config.recent_views_days)),
        ))
    }
}

impl CustomersModule {
    // Thời hạn lưu và loại dữ liệu (bước 37), đọc từ cấu hình đang có (rỗng trước `configure`).
    fn retention(&self) -> Vec<autoxide_kernel::privacy::RetentionPolicy> {
        use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
        let Some(config) = &self.config else {
            return Vec::new();
        };
        vec![
            RetentionPolicy::new(
                "customers.profiles",
                "Customer profiles: name, phone number, email, birthday, gender, purchase history, groups, \
                 points; deleted (personal fields) with the account.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            ),
            RetentionPolicy::new(
                "customers.recent_views",
                "Products a signed-in buyer viewed, kept only with the separate consent \
                 `customers.recently_viewed` and deleted when it is withdrawn. Sensitive: linked to an account \
                 they are a history of online activity.",
                // Nhạy cảm: lịch sử xem hàng gắn tài khoản là lịch sử hoạt động trực tuyến của một người — NĐ
                // 356/2025/NĐ-CP Điều 4 xếp vào dữ liệu nhạy cảm; chỉ lưu khi có đồng ý riêng.
                DataCategory::Sensitive,
                Keep::Days(u32::try_from(config.recent_views_days).unwrap_or(u32::MAX)),
            )
            .setting(config::RECENT_VIEWS_DAYS.name),
        ]
    }
}

/// Event module nghe: tài khoản bị xoá, đơn hàng (lịch sử mua, giữ điểm), giỏ bỏ dở, rút đồng ý, tín hiệu giá / tồn.
fn subscribe(context: &mut StartContext<'_>, service: &Arc<CustomersService>) -> Result<(), Error> {
    use autoxide_catalog::api::events as catalog;
    use autoxide_orders::api::events as orders;
    let handler = Arc::new(facts::OrderEvents(service.clone()));
    let holds = Arc::new(loyalty::tender::OrderHolds(service.clone()));
    let engagement = Arc::new(engagement::EngagementEvents(service.clone()));
    let alerts = Arc::new(wishlist_alerts::signals::AlertSignals(service.clone()));
    let all = [
        Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            Arc::new(privacy::CustomerPrivacy),
        ),
        Subscription::optional(orders::ORDER_PLACED, handler.clone()),
        Subscription::optional(orders::ORDER_STATUS_CHANGED, handler.clone()),
        Subscription::optional(orders::REFUND_COMPLETED, handler),
        Subscription::optional(orders::ORDER_CONFIRMED, holds.clone()),
        Subscription::optional(orders::ORDER_CANCELLED, holds),
        Subscription::optional(orders::CART_ABANDONED, engagement.clone()),
        Subscription::optional(autoxide_compliance::api::CONSENT_WITHDRAWN, engagement),
        // Báo yêu thích: tín hiệu giá / tồn.
        Subscription::optional(catalog::DISPLAY_PRICE_CHANGED, alerts.clone()),
        Subscription::optional(catalog::PRICE_CHANGED, alerts.clone()),
        Subscription::optional(catalog::PRICE_EFFECTIVE, alerts.clone()),
        Subscription::optional(autoxide_inventory::api::events::LEVEL_CHANGED, alerts),
    ];
    for subscription in all {
        context.subscribe(subscription)?;
    }
    Ok(())
}
