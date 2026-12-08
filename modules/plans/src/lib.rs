//! Module `plans` (bước 35): bán phần mềm theo gói mà không sửa code. Gói là dữ liệu
//! (module + tính năng + hạn mức + giá theo kỳ), có gói thêm và ghi đè riêng cho từng khách; module
//! công bố quyền dùng gộp lại của mỗi khách cho kernel (`dyn Entitlements`), kernel cưỡng chế.
//!
//! Không có gói nào (hay không có gói mặc định) thì khách không thuê bao không bị giới hạn: cài
//! module này vào bản một khách không đổi gì.

// Bản release tính bố cục (layout) của future `async` lồng nhau sâu ở job vòng đời thuê bao vượt mức
// mặc định 128 của trình biên dịch ("queries overflow the depth limit"); bản debug không gặp. Nâng mức
// theo đúng gợi ý của trình biên dịch — chỉ ảnh hưởng lúc biên dịch, không đổi code sinh ra.
#![recursion_limit = "256"]

pub mod api;
mod billing;
mod billing_profile;
mod config;
mod cross_tenant;
mod entity;
mod events;
mod http;
mod http_lifecycle;
mod jobs;
mod lifecycle;
mod merge;
mod migration;
mod notices;
mod permissions;
mod provider;
mod provisioning;
mod service;
mod signup;
mod signup_http;
mod store;
mod store_http;
mod tools;
mod usage;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
use autoxide_kernel::unstable::tenancy::Relocation;

use crate::config::PlansConfig;
use crate::service::{Cache, PlansService};

pub fn module() -> impl Module {
    PlansModule::default()
}

#[derive(Default)]
struct PlansModule {
    config: Option<PlansConfig>,
}

impl Module for PlansModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "plans",
            "Plans that sell modules, features and limits per tenant, with add-ons, overrides, \
             subscriptions and usage.",
        )
        // Gói không tự tắt được chính module quản lý gói.
        .always_enabled()
        .navigation(
            Navigation::default()
                .group(NavGroup::new("settings", "Settings", "gear", 110))
                .group(NavGroup::new("platform", "Platform", "server", 200).platform())
                .item(NavItem::new("settings.plan", "settings", "Plan and subscription", 30))
                .item(
                    NavItem::new("platform.plans", "platform", "Plans", 20)
                        .permissions(&[permissions::PLANS_READ, permissions::PLANS_MANAGE]),
                )
                .item(
                    NavItem::new("platform.subscriptions", "platform", "Subscriptions", 30)
                        .permissions(&[permissions::SUBSCRIPTIONS_READ, permissions::BILLING_READ]),
                ),
        )
        .migrations(migration::all)
        .records(entity::records())
        .control_plane_tables([
            "plans_plan",
            "plans_plan_module",
            "plans_plan_feature",
            "plans_plan_limit",
            "plans_price",
            "plans_subscription",
            "plans_subscription_addon",
            "plans_override",
            "plans_settings",
            "plans_usage",
            "plans_reservation",
            "plans_usage_record",
            "plans_billing_period",
            "plans_billing_profile",
            "plans_provisioning",
            "plans_signup",
            "plans_store_product",
            "plans_store_purchase",
            "plans_store_notification",
        ])
        .permissions(permissions::all())
        // Mọi lý do chạm khách khác khách được trao (G20): một chỗ, xem `cross_tenant.rs`.
        .cross_tenant(cross_tenant::all())
        .events(events::all())
        .schedules(jobs::schedules())
        // Tách / gộp khách (bước 38).
        .relocation(
            Relocation::new()
                // Thuê bao, hạn mức, hoá đơn thuê bao là của từng khách: không đi đâu cả. Khách mới khi
                // tách bắt đầu không thuê bao; khách bị gộp giữ lịch sử của mình.
                .ephemeral(&[
                    "plans_subscription",
                    "plans_subscription_addon",
                    "plans_override",
                    "plans_usage",
                    "plans_reservation",
                    "plans_usage_record",
                    "plans_billing_period",
                    "plans_billing_profile",
                    "plans_provisioning",
                    "plans_signup",
                    "plans_throttle",
                    "plans_antispam_nonces",
                    // Giao dịch cửa hàng ứng dụng gắn với khách (bước 69 P4).
                    "plans_store_purchase",
                ]),
        )
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(PlansConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `plans` started before `configure`"))?;
        let service = Arc::new(PlansService {
            directory: context.kernel()?,
            control: context.kernel()?,
            outbox: context.kernel()?,
            entitlements: context.kernel()?,
            cache: Cache::new(config.cache),
            hold: config.hold,
            tenants: context.require::<autoxide_kernel::unstable::tenancy::TenantAdmin>().ok(),
            mailer: context.require::<dyn autoxide_kernel::unstable::mail::Mailer>().ok(),
            translations: context.translations().clone(),
            reminder_days: config.reminder_days.clone(),
            exports: context.require::<autoxide_kernel::unstable::tenancy::TenantExports>().ok(),
            units: context.require::<dyn autoxide_address::api::AdministrativeUnits>().ok(),
            jobs: context.kernel()?,
            invitations: context.require::<dyn autoxide_auth::api::Invitations>().ok(),
            invoices: context.require::<dyn autoxide_invoices::api::Invoices>().ok(),
            ledger: context.require::<dyn autoxide_ledger::api::Ledger>().ok(),
            tax_category: config.tax_category.clone(),
            notifier: context.require::<dyn autoxide_notifications::api::Notifier>().ok(),
            kyc: context.require::<dyn autoxide_compliance::api::KycGate>().ok(),
            acceptance: context.require::<dyn autoxide_compliance::api::AcceptanceGate>().ok(),
            guard: context.require::<autoxide_kernel::unstable::antispam::SpamGuard>()?,
            signup: config.signup.clone(),
            store_sandbox: config.store_sandbox,
            // Cửa hàng ứng dụng (bước 69 P4): module kết nối đăng ký TRƯỚC `plans` góp vào.
            stores: context.contributions::<dyn autoxide_kernel::unstable::store::StorePurchases>(),
        });
        if let Some(notifier) = &service.notifier {
            notices::declare(notifier.as_ref())?;
        }
        // `invoices` / `ledger` là module thử nghiệm (bước 71 G1), không bật mặc định: nói rõ phần thu phí nào
        // không chạy thay vì để người vận hành tự đoán.
        if service.invoices.is_none() || service.ledger.is_none() {
            tracing::info!(
                invoices = service.invoices.is_some(),
                ledger = service.ledger.is_some(),
                "plans: billing periods get no invoice and cannot be paid online while the `invoices` \
                 and `ledger` modules are off; add `tax,ledger,invoices` to AUTOXIDE_MODULES to turn them on"
            );
        }
        context.provide::<dyn api::Provisioning>(Arc::new(provisioning::Provisioner(
            service.clone(),
        )))?;
        context.provide::<dyn autoxide_kernel::unstable::entitlement::Entitlements>(Arc::new(
            provider::Provider(service.clone()),
        ))?;
        // Chỉ nghe event của module có mặt (event chưa ai khai thì kernel từ chối đăng ký nghe).
        // Tiền thuê bao về (module `ledger`): đánh dấu kỳ đã trả.
        if service.ledger.is_some() {
            context.subscribe(Subscription::new(
                "ledger.payment_succeeded",
                Arc::new(billing::PaymentListener(service.clone())),
            ))?;
        }
        // Thuê bao quá hạn / tạm khoá: báo quản trị viên khách (module `notifications`).
        if service.notifier.is_some() {
            context.subscribe(Subscription::new(
                "plans.subscription_status_changed",
                Arc::new(notices::StatusNotices(service.clone())),
            ))?;
        }
        // Định danh của khách tự đăng ký xong (module `compliance`): cấp phát hay từ chối.
        if service.kyc.is_some() {
            for event in
                [autoxide_compliance::api::KYC_VERIFIED, autoxide_compliance::api::KYC_REJECTED]
            {
                context.subscribe(Subscription::new(
                    event,
                    Arc::new(signup::KycListener(service.clone())),
                ))?;
            }
        }
        for job in jobs::registrations(&service) {
            context.job(job)?;
        }
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service))
    }
}
