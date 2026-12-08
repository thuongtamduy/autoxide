//! Module `notifications` (bước 37 phần B): thông báo tới người dùng qua email, SMS, Zalo ZNS,
//! web push, đẩy di động và hộp thư trong ứng dụng.
//!
//! - Module khác khai loại thông báo ([`api::NotificationKind`]) và gửi qua [`api::Notifier`].
//! - Mỗi loại thuộc một nhóm: bảo mật (không tắt được), giao dịch, quảng cáo (cần đồng ý trong sổ của
//!   `compliance`, khung giờ và nhãn quảng cáo theo quy tắc có ngày hiệu lực, link huỷ nhận).
//! - Bên gửi của từng kênh là trait của kernel (`Mailer`, `SmsSender`, `ZnsSender`, `WebPushSender`,
//!   `MobilePushSender`) do module khác cung cấp; thiếu bên nào thì kênh đó bị bỏ qua
//!   (`channel_disabled`).
//! - Thông báo của nền tảng tới quản trị viên mọi khách (bước 35).

pub mod api;
mod branding;
mod config;
mod cross_tenant;
mod custom;
mod delivery;
mod entity;
mod events;
mod http_admin;
mod http_inbox;
mod http_me;
mod http_templates;
mod inbox;
mod kernel_events;
mod layout;
mod me;
mod messages;
mod migration;
mod opt_out;
mod permissions;
mod platform;
mod privacy;
mod provider;
mod purge;
mod registry;
mod sandbox;
mod service;
mod templates;
mod tools;
mod tools_inbox;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{Job as _, JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::throttle::Throttle;

use crate::config::NotificationsConfig;
use crate::registry::Kinds;
use crate::service::{Deliver, NotificationsService};

/// Số lần gửi thử mẫu mỗi người mỗi giờ.
const TEST_SENDS_PER_HOUR: u32 = 10;

/// Module `notifications`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    NotificationsModule { config: NotificationsConfig::default(), configured: false }
}

struct NotificationsModule {
    config: NotificationsConfig,
    /// `configure` đọc được cấu hình (module tắt mà cấu hình hỏng thì không dọn theo hạn mặc định).
    configured: bool,
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, job, event nghe, bản sao sandbox, trait cho module khác).
impl Module for NotificationsModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
        let navigation =
            Navigation::default().group(NavGroup::new("settings", "Settings", "gear", 110)).item(
                NavItem::new("settings.notifications", "settings", "Notification templates", 60)
                    .permissions(&[crate::permissions::TEMPLATES_MANAGE]),
            );
        Manifest::new(
            "notifications",
            "Notifications to users by email, SMS, Zalo ZNS, web push, mobile push and an in-app \
             inbox, with templates and preferences.",
        )
        // Tin bảo mật và giao dịch là nền của mọi module khác, không bán theo gói.
        .always_enabled()
        .navigation(navigation)
        .relocation(relocation())
        .migrations(migration::all)
        .records(entity::all())
        .tenant_settings([config::UNSUBSCRIBE_LINK, config::SMS_OPT_OUT_TEXT])
        .retention(self.retention())
        .permissions(permissions::all())
        .events(events::all())
        .schedules([Schedule::new(purge::PURGE, purge::PURGE, Duration::from_secs(86_400))])
        .cross_tenant(cross_tenant::ALL)
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = config::read(reader)?;
        self.configured = true;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let kinds = Arc::new(Kinds::default());
        kinds.declare(registry::PLATFORM_NOTICE)?;
        kinds.declare(registry::PLATFORM_SECURITY_NOTICE)?;
        kinds.declare(registry::JOB_FINISHED)?;
        kinds.declare(registry::MENTIONED)?;
        kinds.declare(registry::OPT_OUT_CONFIRMED)?;
        kinds.declare(registry::EMERGENCY_SIGN_IN)?;
        let throttle = Throttle::new(
            "notifications",
            self.config.per_recipient_per_hour,
            Duration::from_secs(3_600),
        )?;
        // `kernel::<…>()`: một cách lấy mọi handle của kernel; kiểu đích cho trình biên dịch biết lấy handle nào.
        let service = Arc::new(NotificationsService {
            directory: context.kernel()?,
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            kinds,
            translations: context.translations().clone(),
            config: self.config.clone(),
            throttle,
            secret: context
                .require::<autoxide_kernel::secret::SecretKey>()
                .ok()
                .map(|key| (*key).clone()),
            users: context.require::<dyn autoxide_auth::api::Users>().ok(),
            admins: context.require::<dyn autoxide_auth::api::TenantAdmins>().ok(),
            tenants: context.require::<autoxide_kernel::unstable::tenancy::TenantAdmin>().ok(),
            settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>().ok(),
            consents: context.require::<dyn autoxide_compliance::api::ConsentLedger>().ok(),
            rules: context.require::<dyn autoxide_compliance::api::ComplianceRules>().ok(),
            marketing_limits: context
                .require::<dyn autoxide_compliance::api::MarketingLimits>()
                .ok(),
            mailer: context.require::<dyn autoxide_kernel::unstable::mail::Mailer>().ok(),
            sms: context.require::<dyn autoxide_kernel::unstable::sms::SmsSender>().ok(),
            zns: context.require::<dyn autoxide_kernel::unstable::zns::ZnsSender>().ok(),
            web_push: context.require::<dyn autoxide_kernel::unstable::push::WebPushSender>().ok(),
            mobile_push: context
                .require::<dyn autoxide_kernel::unstable::push::MobilePushSender>()
                .ok(),
            templates: context
                .require::<autoxide_kernel::unstable::template::TemplateEngine>()
                .map(|engine| (*engine).clone())
                .unwrap_or_default(),
            legal: context.require::<dyn autoxide_compliance::api::LegalProfiles>().ok(),
            test_throttle: Throttle::new(
                "notifications",
                TEST_SENDS_PER_HOUR,
                Duration::from_secs(3_600),
            )?,
            links: context
                .require::<autoxide_kernel::unstable::tenancy::SiteLinks>()
                .map(|links| (*links).clone())
                .unwrap_or_default(),
        });
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(
            privacy::NotificationsPersonalData,
        ))?;
        // Mẫu thông báo trong sandbox (bước 38).
        context.contribute::<dyn autoxide_kernel::unstable::tenancy::sandbox::SandboxCopy>(
            Arc::new(sandbox::Templates { service: service.clone() }),
        )?;
        context.routes(
            http_me::routes(service.clone())
                .merge(http_inbox::routes(service.clone()))
                .merge(http_templates::routes(service.clone()))
                .merge(http_admin::routes(service.clone())),
        )?;
        context.tools(tools::all(&service))?;
        context.job(JobRegistration::new(
            Deliver::KIND,
            Arc::new(delivery::DeliverJob(service.clone())),
        ))?;
        context
            .job(JobRegistration::new(purge::PURGE, Arc::new(purge::PurgeJob(service.clone()))))?;
        context.job(JobRegistration::new(
            platform::PlatformNoticeJob::KIND,
            Arc::new(platform::PlatformNoticeRunner(service.clone())),
        ))?;
        // Người nhận rút đồng ý quảng cáo (module `compliance`, khi có sổ đồng ý): huỷ tin quảng cáo đang chờ của họ.
        if service.consents.is_some()
            && context.events().contains(autoxide_compliance::api::CONSENT_WITHDRAWN)
        {
            context.subscribe(Subscription::new(
                autoxide_compliance::api::CONSENT_WITHDRAWN,
                Arc::new(delivery::ConsentWithdrawnListener(service.clone())),
            ))?;
        }
        // Kernel có event job xong / ghi chú (bước 51): báo người yêu cầu, người được nhắc.
        if context.events().contains(kernel_events::JOB_FINISHED) {
            let listener = Arc::new(kernel_events::KernelListener(service.clone()));
            context.subscribe(Subscription::new(kernel_events::JOB_FINISHED, listener.clone()))?;
            context.subscribe(Subscription::new(kernel_events::NOTE_ADDED, listener))?;
        }
        // Tài khoản khẩn cấp đăng nhập (module `auth`, bước 54): báo mọi quản trị viên của khách.
        if context.events().contains(kernel_events::EMERGENCY_SIGN_IN) {
            context.subscribe(Subscription::new(
                kernel_events::EMERGENCY_SIGN_IN,
                Arc::new(kernel_events::EmergencySignInListener(service.clone())),
            ))?;
        }
        // Tài khoản bị xoá (module `auth`): xoá dữ liệu của người đó.
        if context.events().contains(autoxide_kernel::privacy::USER_DELETED) {
            context.subscribe(Subscription::new(
                autoxide_kernel::privacy::USER_DELETED,
                Arc::new(privacy::UserDeletedListener),
            ))?;
        }
        context.provide::<dyn api::Notifier>(Arc::new(provider::Provider(service)))
    }

    // Chế độ "nghỉ" (bước 70 P9): module tắt vẫn xuất hộp thư / tuỳ chọn và xoá chúng khi tài khoản bị xoá.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::NotificationsPersonalData))?;
        context.on_user_deleted(Arc::new(privacy::UserDeletedListener))?;
        // Dọn theo hạn vẫn chạy khi module tắt, theo lịch `notifications.purge`, chỉ ở database có bảng của module.
        if !self.configured {
            tracing::warn!(
                "turned-off module `notifications` has no readable configuration: its retention clean-up does not run"
            );
            return Ok(());
        }
        context.retention_job(JobRegistration::new(
            purge::PURGE,
            Arc::new(purge::DormantPurgeJob(self.config.clone())),
        ))
    }
}

impl NotificationsModule {
    // Thời hạn lưu dữ liệu cá nhân (bước 37 C5), đọc từ cấu hình đang có.
    fn retention(&self) -> Vec<autoxide_kernel::privacy::RetentionPolicy> {
        use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
        let days = |value: i64| Keep::Days(u32::try_from(value).unwrap_or(u32::MAX));
        vec![
            RetentionPolicy::new(
                "notifications.send_log",
                "Address and filled-in values of sent notifications (the log row stays, blanked).",
                DataCategory::Basic,
                days(self.config.retention_days),
            )
            .setting(config::RETENTION_DAYS.name),
            RetentionPolicy::new(
                "notifications.inbox",
                "Notifications in the in-app inbox; ones marked done are deleted 90 days after, ones the person \
                 saved are kept until unsaved or the account is deleted.",
                DataCategory::Basic,
                days(self.config.inbox_retention_days),
            )
            .setting(config::INBOX_RETENTION_DAYS.name),
        ]
    }
}

// Tách / gộp khách (bước 38).
fn relocation() -> autoxide_kernel::unstable::tenancy::Relocation {
    use autoxide_kernel::unstable::tenancy::Relocation;
    Relocation::new()
        .copy_on_split(&[
            "notifications_template_drafts",
            "notifications_template_versions",
            "notifications_template_live",
            "notifications_branding",
        ])
        .stay(&[
            "notifications_messages",
            "notifications_inbox",
            "notifications_preferences",
            "notifications_push_subscriptions",
            "notifications_device_tokens",
        ])
        .ephemeral(&["notifications_invitations", "notifications_throttle"])
        .sealed("notifications_push_subscriptions", "auth_secret", "notifications.push_auth", "id")
        .sealed("notifications_device_tokens", "token", "notifications.device_token", "id")
}
