//! Module `shipping` (bước 44): sổ địa chỉ người mua, phí vận chuyển khách tự đặt, hãng vận chuyển
//! cắm qua trait, vận đơn, đối soát tiền thu hộ (COD). `orders` báo giá và đọc sổ địa chỉ qua
//! `autoxide_shipping::api`, gửi yêu cầu giao qua event; `shipping` không phụ thuộc `orders` hay
//! `catalog`. Đặc tả: `docs/steps/44-shipping.md`. Hướng dẫn: `docs/SHIPPING.md`.

mod addresses;
pub mod api;
mod booking;
mod calendars;
mod carriers;
mod cod;
mod config;
mod entity;
mod errors;
mod estimate;
mod eta;
mod events;
mod facts;
mod http;
mod jobs;
mod ledger;
mod limits;
mod listeners;
mod methods;
mod migration;
mod parcels;
mod permissions;
mod privacy;
mod public_guard;
mod quote;
mod registry;
mod relocation;
mod service;
mod settings;
mod shipments;
mod status;
mod tools;
mod webhooks;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, Module, Stability, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, PersonalData, RetentionPolicy};
use autoxide_kernel::unstable::doctor::{Check, Finding, Probe};

use crate::api::CarrierRegistry;
use crate::config::ShippingConfig;
use crate::registry::Registry;
use crate::service::ShippingService;

/// Module `shipping`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    ShippingModule::default()
}

#[derive(Default)]
struct ShippingModule {
    config: Option<ShippingConfig>,
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, job, event nghe, trait cho module khác).
impl Module for ShippingModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::unstable::reasons::{ReasonDefault, ReasonList};
        Manifest::new(
            "shipping",
            "Shipping: buyer address books, shipping rates set by each shop (zones by province, weight \
             tiers, free shipping, store pickup), carriers plugged in as connectors, shipments with \
             parcels and tracking, and cash-on-delivery reconciliation.",
        )
        // Thử nghiệm từ bước 71 G1: chưa có người dùng thật. Chỉ chạy khi
        // `AUTOXIDE_MODULES` nêu tên.
        .stability(Stability::Experimental)
        .migrations(migration::all)
        .records(entity::records())
        .permissions(permissions::all())
        .events(events::all())
        .features(service::features())
        .limits([service::CARRIER_ACCOUNTS_LIMIT])
        .schedules(jobs::schedules())
        .cross_tenant(jobs::CROSS_TENANT)
        .reason_lists([ReasonList::new(
            cod::RESOLUTION_LIST,
            vec![
                ReasonDefault::new("carrier_corrected", "The carrier corrected its statement"),
                ReasonDefault::new("delivered_confirmed", "Delivery confirmed with the carrier"),
                ReasonDefault::new("returned_confirmed", "Return confirmed with the carrier"),
                ReasonDefault::new("written_off", "Written off: will not be collected"),
            ],
        )])
        .relocation(relocation::relocation())
        .retention([RetentionPolicy::new(
            "shipping.webhook_inbox",
            "Carrier status webhooks as received (body and headers; may hold the recipient's name, \
             phone and address), kept to trace a shipment's updates.",
            DataCategory::Basic,
            // `jobs::KEEP_INBOX_DAYS`, viết số vì `Keep` cần `u32`.
            Keep::Days(30),
        )])
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(config::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self.config.clone().unwrap_or_default();
        // `address` đăng ký trước `shipping`; chưa cài thì không nhận địa chỉ Việt Nam (không
        // kiểm được xã thuộc tỉnh).
        let units = context.require::<dyn autoxide_address::api::AdministrativeUnits>().ok();
        let registry = Arc::new(Registry::default());
        if config.fake_carrier {
            registry.register(Arc::new(api::fake::FakeCarrier::new()))?;
        }
        let fake = config.fake_carrier;
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu đích cho trình biên dịch biết lấy handle nào.
        let parts = service::Parts {
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            entitlements: context.kernel()?,
            secret: (*context.require::<autoxide_kernel::secret::SecretKey>()?).clone(),
            providers: (*context
                .require::<autoxide_kernel::unstable::provider::ProviderAccounts>()?)
            .clone(),
            carriers: registry.clone(),
            // `ledger` đăng ký trước `shipping`; chưa cài thì không ghi sổ COD.
            ledger: context.require::<dyn autoxide_ledger::api::Ledger>().ok(),
            reasons: context.kernel()?,
            // `catalog` và `organizations` đăng ký trước `shipping`; thiếu thì không có ước tính công
            // khai / dùng giờ mở cửa mặc định.
            catalog: context.require::<dyn autoxide_catalog::api::Catalog>().ok(),
            orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            units,
        };
        let service = Arc::new(ShippingService::new(parts, config));
        context.contribute::<dyn PersonalData>(Arc::new(privacy::Erasure))?;
        context.contribute::<dyn autoxide_kernel::privacy::DataProcessors>(Arc::new(
            privacy::CarrierProcessors(registry.clone()),
        ))?;
        // `Arc<ShippingService>` tự đổi thành `Arc<dyn …>`: module khác chỉ thấy trait.
        context.provide::<dyn api::AddressBook>(service.clone())?;
        context.provide::<dyn api::ShippingRates>(service.clone())?;
        context.provide::<dyn api::CarrierRegistry>(registry)?;
        // `support` đăng ký trước `shipping`; chưa cài thì không có trả lời tự động về vận đơn.
        if let Ok(facts) = context.require::<dyn autoxide_support::api::SupportFacts>() {
            facts.attach(facts::ShippingFacts::new(context.translations().clone()))?;
        }
        // Yêu cầu giao / huỷ đơn của `orders` (có thể chưa cài: `optional`).
        for subscription in listeners::subscriptions(&service) {
            context.subscribe(subscription)?;
        }
        // Tài khoản bị xoá: xoá sổ địa chỉ (`privacy.rs`).
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            Arc::new(privacy::Erasure),
        ))?;
        for job in jobs::registrations(&service, &context.kernel()?) {
            context.job(job)?;
        }
        context.check(Check::new(
            "fake_carrier",
            "The in-memory fake carrier is off (it must never run in production).",
            Arc::new(FakeCarrierProbe(fake)),
        ))?;
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service))
    }

    // Chế độ "nghỉ" (bước 70 P9): module tắt vẫn xuất và xoá sổ địa chỉ của người mua.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::Erasure))?;
        context.on_user_deleted(Arc::new(privacy::Erasure))?;
        // Webhook của hãng quá hạn giữ vẫn được xoá khi module tắt.
        context.retention_job(autoxide_kernel::job::JobRegistration::new(
            jobs::CLEANUP_INBOX,
            Arc::new(jobs::InboxCleanup),
        ))
    }
}

/// `autoxide doctor`: cảnh báo khi hãng giả đang bật.
struct FakeCarrierProbe(bool);

#[autoxide_kernel::async_trait]
impl Probe for FakeCarrierProbe {
    async fn probe(&self) -> Finding {
        if self.0 {
            Finding::warning("the fake carrier `fake` is registered").with_hint(
                "Set AUTOXIDE_SHIPPING_FAKE_CARRIER=false outside development machines: shipments \
                 booked with it never reach a real carrier.",
            )
        } else {
            Finding::ok("the fake carrier is off")
        }
    }
}
