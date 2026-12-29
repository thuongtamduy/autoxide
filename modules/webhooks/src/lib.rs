//! Module `webhooks`: gửi event của mọi module tới hệ thống khác qua HTTPS, có chữ ký
//! theo chuẩn Standard Webhooks, thử lại khi lỗi và lưu lịch sử gửi.
//!
//! Quản trị viên (permission `webhooks.manage`) khai nơi nhận và các event muốn nhận ở
//! `/api/v1/webhooks`. Module nhận mọi event qua `StartContext::subscribe`, mỗi lần gửi là
//! một job trong `webhooks_jobs`.

#[cfg(test)]
mod agent_tests;
pub mod api;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod cleanup;
mod config;
mod delivery;
mod endpoint_limit;
#[cfg(test)]
mod endpoint_limit_tests;
mod entity;
mod events;
mod headers;
mod health;
mod http;
mod load;
mod merge_cap;
#[cfg(test)]
mod merge_cap_tests;
mod migration;
mod network;
mod payload;
mod permissions;
mod processors;
mod scope;
mod service;
mod signature;
#[cfg(test)]
mod step_up_tests;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
use autoxide_kernel::tenancy::Relocation;
use autoxide_kernel::unstable::content::ContentField;
use autoxide_kernel::unstable::module::navigation::{
    MobilePlacement, NavGroup, NavItem, Navigation,
};

use crate::cleanup::Cleanup;
use crate::config::WebhooksConfig;
use crate::delivery::{CLEANUP_KIND, SEND_KIND, Sender};
use crate::service::WebhookService;

/// Lệnh người vận hành gieo dữ liệu đo vào khách nêu theo tên (chỉ có khi bật feature `bench-seed`; khai luôn để
/// danh sách lý do xuyên khách của module không đổi theo feature).
pub(crate) const BENCH_SEED: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "webhooks.bench_seed",
        "The operator's benchmark seed command fills the tenant it names by short name with made-up webhook endpoints, deliveries and attempts.",
    );

/// Module `webhooks`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    WebhooksModule::default()
}

#[derive(Default)]
struct WebhooksModule {
    /// Có sau `configure`.
    config: Option<WebhooksConfig>,
}

// Hợp đồng module: khai tĩnh trong `manifest`, đăng ký thứ cần service trong `start`.
impl Module for WebhooksModule {
    fn manifest(&self) -> Manifest {
        // Số ngày là hằng số của job dọn, không phải cấu hình.
        let days = u32::try_from(delivery::KEEP_DELIVERIES_DAYS).unwrap_or(u32::MAX);
        Manifest::new(
            "webhooks",
            "Signed webhooks (Standard Webhooks) that send module events to other systems, with \
             retries and delivery history.",
        )
        // Module nền: không gói nào tắt được.
        .always_enabled()
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::EndpointRow>(),
            RecordInfo::of::<entity::DeliveryRow>(),
            RecordInfo::of::<entity::AttemptRow>(),
            RecordInfo::of::<entity::SlotRow>(),
        ])
        .limits([endpoint_limit::ENDPOINTS_LIMIT])
        .tenant_settings([health::PAUSE_AFTER])
        .permissions(permissions::all())
        .cross_tenant([BENCH_SEED, cleanup::CLEANUP_REASON])
        .events(events::all())
        .translation("vi", include_str!("../locales/vi.json"))
        // Không trường nào cho bộ quét nội dung đọc (docs/DECISIONS.md, "Sáu thứ mỗi module phủ đủ").
        .unstable(|unstable| {
            unstable.content(
                [],
                [ContentField::never_the_rest(
                    "Addresses, secret headers and notes of integrations, seen only by the \
                     administrators who set them up.",
                )],
            )
        })
        .schedules([Schedule::new(CLEANUP_KIND, CLEANUP_KIND, Duration::from_secs(24 * 3600))])
        .retention([RetentionPolicy::new(
            "webhooks.deliveries",
            "Each delivery attempt with the event payload sent (may hold personal data from the \
             event); the payload itself is removed AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS days (7 by default) after \
             the delivery ended.",
            DataCategory::Basic,
            Keep::Days(days),
        )])
        .navigation(
            Navigation::default().group(NavGroup::new("settings", "Settings", "gear", 110)).item(
                NavItem::new("settings.webhooks", "settings", "Webhooks", 50)
                    .permissions(&[crate::permissions::WEBHOOKS_MANAGE.permission()])
                    .mobile(MobilePlacement::Hidden, 50),
            ),
        )
        // Tách / gộp khách.
        .relocation(
            Relocation::new()
                // Điểm nhận webhook là cấu hình của khách nguồn (URL, secret): khách mới tự khai.
                .stay(&["webhooks_endpoint"])
                // Bộ đếm giới hạn tần suất (gửi thử / gửi lại hàng loạt) theo endpoint: endpoint ở lại khách nguồn.
                .ephemeral(&["webhooks_throttle"])
                // Chỗ gửi đang giữ: chỉ sống trong một lần gửi.
                .ephemeral(&["webhooks_send_slot"])
                .follow("webhooks_delivery", "endpoint_id", "webhooks_endpoint")
                .sealed("webhooks_endpoint", "secret", "webhooks.endpoint_secret", "id")
                .sealed("webhooks_endpoint", "previous_secret", "webhooks.endpoint_secret", "id")
                .sealed("webhooks_endpoint", "headers", headers::HEADERS_PURPOSE, "id")
                .follow("webhooks_attempt", "delivery_id", "webhooks_delivery")
                // Lần gửi đang chờ thử lại đi cùng dòng của nó; lúc gửi còn xét lại chủ và trạng thái của endpoint.
                .follow_jobs(SEND_KIND, "delivery_id", "webhooks_delivery"),
        )
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(WebhooksConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `webhooks` started before it was configured"))?;
        let secrets = context.require::<autoxide_kernel::secret::SecretKey>()?;
        let service = Arc::new(
            WebhookService::new(
                secrets.as_ref().clone(),
                context.kernel()?,
                context.events().clone(),
                config.allow_http,
                config.allow_private_networks,
            )
            .with_translations(context.translations().clone())
            .with_keep_bodies_days(config.keep_bodies_days)
            .with_max_endpoints(config.max_endpoints)
            .with_entitlements(context.kernel()?),
        );
        context.usage_counter(
            &endpoint_limit::ENDPOINTS_LIMIT,
            Arc::new(endpoint_limit::EndpointCounter),
        )?;
        // Chung cho bộ nhận event (lúc ghi lần gửi) và bộ gửi (xét lại khi endpoint đã đổi).
        let owners = Arc::new(scope::Owners::new(context.recheck(), context.events()));
        let sender = Arc::new(Sender {
            secrets: secrets.as_ref().clone(),
            client: Sender::client(config.timeout, config.allow_private_networks)?,
            allow_private_networks: config.allow_private_networks,
            allow_http: config.allow_http,
            settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?,
            outbox: context.kernel()?,
            // Cho gửi vào mạng riêng: không giữ câu trả lời, để endpoint trỏ vào dịch vụ nội bộ không thành cách đọc
            // câu trả lời của dịch vụ đó.
            keep_answers: !config.allow_private_networks,
            limits: load::Limits::new(config.endpoint_concurrency, config.timeout),
            owners: owners.clone(),
        });
        let fanout = delivery::fanout(owners, context.kernel()?, config.keep_bodies_days);
        context.subscribe(Subscription::new(Subscription::ALL, fanout))?;
        context.job(JobRegistration::new(SEND_KIND, sender))?;
        context.job(JobRegistration::new(
            CLEANUP_KIND,
            Arc::new(Cleanup {
                keep_attempts_days: config.keep_attempts_days,
                keep_bodies_days: config.keep_bodies_days,
            }),
        ))?;
        context.contribute::<dyn autoxide_kernel::privacy::DataProcessors>(Arc::new(
            processors::WebhookProcessors,
        ))?;
        // Gộp khách: kiểm trần endpoint của khách nhận trước khi kernel chép gì.
        context.contribute::<dyn autoxide_kernel::unstable::tenancy::RelocationCheck>(Arc::new(
            merge_cap::MergeCap { max: config.max_endpoints, entitlements: context.kernel()? },
        ))?;
        #[cfg(feature = "bench-seed")]
        context.task(bench_seed::task(
            context.kernel::<autoxide_kernel::tenancy::TenantDirectory>()?,
            secrets.as_ref().clone(),
        ))?;
        context.tools(http::tools(service.clone()))?;
        context.routes(http::routes(service))
    }

    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        // Lịch sử gửi (thân event, có thể chứa dữ liệu cá nhân) quá hạn giữ vẫn được xoá khi module tắt, theo lịch
        // `webhooks.cleanup`, chỉ ở database có bảng của `webhooks`. Việc gửi webhook không chạy.
        let config = self.config.clone().unwrap_or_default();
        // Endpoint vẫn đi theo khi gộp khách lúc module tắt: trần của khách nhận vẫn phải giữ.
        context.relocation_check(Arc::new(merge_cap::MergeCap {
            max: config.max_endpoints,
            entitlements: context.entitlements(),
        }));
        context.retention_job(JobRegistration::new(
            CLEANUP_KIND,
            Arc::new(Cleanup {
                keep_attempts_days: config.keep_attempts_days,
                keep_bodies_days: config.keep_bodies_days,
            }),
        ))
    }
}
