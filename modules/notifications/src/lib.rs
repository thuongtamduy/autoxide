//! Module `notifications`: thông báo tới người dùng qua email, SMS, web push, đẩy di động và
//! hộp thư trong ứng dụng.
//!
//! - Module khác khai loại thông báo ([`api::NotificationKind`]) và gửi qua [`api::Notifier`].
//! - Mỗi loại thuộc một nhóm: bảo mật (không tắt được) hay giao dịch (theo tuỳ chọn của người nhận). Không có
//!   nhóm quảng cáo: tin quảng cáo cần sổ đồng ý, khung giờ, nhãn và link huỷ nhận (NĐ 91/2020) mà core không
//!   giữ; module nào gửi quảng cáo thì tự lo kênh đó.
//! - Bên gửi của từng kênh là trait của kernel (`Mailer`, `SmsSender`, `WebPushSender`, `MobilePushSender`) do
//!   module khác cung cấp; thiếu bên nào thì kênh đó tắt: tin của kênh được ghi `skipped` với lý do
//!   `channel_disabled` (người gọi thấy trong `skipped` của kết quả), không lỗi, không thử lại.
//! - Thông báo của nền tảng tới quản trị viên mọi khách.

pub mod api;
mod approval_notices;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod branding;
mod config;
mod consent;
mod cross_tenant;
mod custom;
mod custom_preview;
mod delivery;
mod devices;
mod digest;
mod entity;
mod events;
mod group;
mod group_units;
mod http_admin;
mod http_group;
mod http_inbox;
mod http_me;
mod http_schedule;
mod http_templates;
mod inbox;
mod incidents;
mod kernel_events;
mod layout;
mod link;
mod listeners;
mod mail_extras;
mod manual_email;
mod me;
mod merge_content;
mod messages;
mod migration;
mod permissions;
mod platform;
mod privacy;
mod private_mail;
mod provider;
mod purge;
mod recipients;
mod registry;
mod responsible;
mod revoked_access;
mod sandbox;
mod schedule;
mod service;
mod templates;
mod tools;
mod tools_admin;
mod tools_group;
mod tools_inbox;
mod tools_me;
mod unsubscribe;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{Job as _, JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::throttle::Throttle;
use autoxide_kernel::unstable::content::ContentField;

use crate::config::NotificationsConfig;
use crate::registry::Kinds;
use crate::service::{Deliver, NotificationsService};

/// Số lần gửi thử mẫu mỗi người mỗi giờ.
const TEST_SENDS_PER_HOUR: u32 = 10;

/// Lệnh người vận hành gieo dữ liệu đo vào khách nêu theo tên (chỉ có khi bật feature `bench-seed`; khai luôn để
/// danh sách lý do xuyên khách của module không đổi theo feature).
pub(crate) const BENCH_SEED: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "notifications.bench_seed",
        "The operator's benchmark seed command fills the tenant it names by short name with made-up inbox notifications.",
    );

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
            "Notifications to users by email, SMS, web push, mobile push and an in-app inbox, with \
             templates and preferences.",
        )
        // Tin bảo mật và giao dịch là nền của mọi module khác, không bán theo gói.
        .always_enabled()
        .navigation(navigation)
        .relocation(relocation())
        .migrations(migration::all)
        .records(entity::all())
        .retention(self.retention())
        // Bảng throttle chỉ giữ bộ đếm ngắn hạn (≤ 25 giờ, khoá HMAC) — không phải dữ liệu của khách — và dấu "đã gửi"
        // của tin riêng tư (`crate::private_mail`) chỉ có khi `privacy` gửi thư (địa chỉ khớp): không vào bản xuất khách.
        .unexported_tables(["notifications_throttle"])
        .permissions(permissions::all())
        // Gửi theo nhóm người giữ quyền: có `auth` thì dùng, không thì gửi theo nhóm báo lỗi.
        .optional::<dyn autoxide_kernel::unstable::access::PermissionHolders>()
        // Module gửi thông báo khai `optional::<dyn Notifier>()` thì kernel khởi động nó sau module này, và nó vẫn chạy khi
        // `notifications` tắt.
        .provides::<dyn api::Notifier>()
        .events(events::all())
        .schedules([Schedule::new(purge::PURGE, purge::PURGE, Duration::from_secs(86_400))])
        .cross_tenant(cross_tenant::ALL.into_iter().chain([BENCH_SEED]))
        .translation("vi", include_str!("../locales/vi.json"))
        // Không trường nào cho bộ quét nội dung đọc (docs/DECISIONS.md, "Sáu thứ mỗi module phủ đủ").
        .unstable(|unstable| {
            unstable.content(
                [],
                [ContentField::never_the_rest(
                    "Message templates written by staff with permission, and messages to one \
                     person with their personal data: nothing people publish for others to see.",
                )],
            )
        })
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = config::read(reader)?;
        self.configured = true;
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn autoxide_kernel::unstable::tenancy::RelocationCheck>(Arc::new(
            merge_content::MergeContent,
        ))?;
        let kinds = Arc::new(Kinds::default());
        for kind in registry::BUILT_IN {
            kinds.declare(kind)?;
        }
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
            phones: context.require::<dyn autoxide_auth::api::VerifiedPhones>().ok(),
            holders: context
                .optional::<dyn autoxide_kernel::unstable::access::PermissionHolders>()?,
            permissions: context.permissions().clone(),
            tenants: context.require::<autoxide_kernel::unstable::tenancy::TenantAdmin>().ok(),
            mailer: context.require::<dyn autoxide_kernel::mail::Mailer>().ok(),
            sms: context.require::<dyn autoxide_kernel::unstable::sms::SmsSender>().ok(),
            web_push: context.require::<dyn autoxide_kernel::unstable::push::WebPushSender>().ok(),
            mobile_push: context
                .require::<dyn autoxide_kernel::unstable::push::MobilePushSender>()
                .ok(),
            files: context.require::<dyn autoxide_files::api::Files>().ok(),
            mail_check: context.require::<dyn autoxide_mail::api::MailCheck>().ok(),
            consents: context.later::<dyn autoxide_privacy::api::Consents>(),
            templates: context
                .require::<autoxide_kernel::unstable::template::TemplateEngine>()
                .map(|engine| (*engine).clone())
                .unwrap_or_default(),
            links: link::Links::new(
                context
                    .require::<autoxide_kernel::public_url::PublicUrl>()
                    .ok()
                    .and_then(|url| url.base().ok().map(str::to_owned)),
                context
                    .require::<autoxide_kernel::tenancy::SiteLinks>()
                    .map(|links| (*links).clone())
                    .unwrap_or_default(),
                &self.config.link_hosts,
            ),
            test_throttle: Throttle::new(
                "notifications",
                TEST_SENDS_PER_HOUR,
                Duration::from_secs(3_600),
            )?,
            // Tin riêng tư đã đưa sang `mail` (chống gửi trùng khi event giao lại; `crate::private_mail`): trần 0 nên
            // một lần `record` là khoá đủ một ngày.
            private_sent: Throttle::new("notifications", 0, Duration::from_secs(86_400))?,
        });
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(
            privacy::NotificationsPersonalData,
        ))?;
        // Mẫu thông báo trong sandbox.
        context.contribute::<dyn autoxide_kernel::unstable::tenancy::sandbox::SandboxCopy>(
            Arc::new(sandbox::Templates { service: service.clone() }),
        )?;
        context.routes(
            http_me::routes(service.clone())
                .merge(http_inbox::routes(service.clone()))
                .merge(http_schedule::routes(service.clone()))
                .merge(http_templates::routes(service.clone()))
                .merge(http_admin::routes(service.clone()))
                .merge(http_group::routes(service.clone()))
                .merge(unsubscribe::routes(service.clone())),
        )?;
        context.tools(tools::all(&service))?;
        // Lệnh sinh dữ liệu đo: chỉ có khi bật cargo feature `bench-seed`.
        #[cfg(feature = "bench-seed")]
        context.task(bench_seed::task(context.kernel()?))?;
        context.job(JobRegistration::new(
            Deliver::KIND,
            Arc::new(delivery::DeliverJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            crate::service::SendDigest::KIND,
            Arc::new(digest::DigestJob(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            group::GroupSend::KIND,
            Arc::new(group::GroupSendRunner(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            group_units::UnitsSend::KIND,
            Arc::new(group_units::UnitsSendRunner(service.clone())),
        ))?;
        context
            .job(JobRegistration::new(purge::PURGE, Arc::new(purge::PurgeJob(service.clone()))))?;
        context.job(JobRegistration::new(
            platform::PlatformNoticeJob::KIND,
            Arc::new(platform::PlatformNoticeRunner(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            platform::TenantNoticeJob::KIND,
            Arc::new(platform::TenantNoticeRunner(service.clone())),
        ))?;
        // Kernel có event job xong / ghi chú: báo người yêu cầu, người được nhắc.
        if context.events().contains(kernel_events::JOB_FINISHED) {
            let listener = Arc::new(kernel_events::KernelListener(service.clone()));
            context.subscribe(Subscription::new(kernel_events::JOB_FINISHED, listener))?;
        }
        // Tài khoản khẩn cấp đăng nhập (module `auth`): báo mọi quản trị viên của khách.
        if context.events().contains(kernel_events::EMERGENCY_SIGN_IN) {
            context.subscribe(Subscription::new(
                kernel_events::EMERGENCY_SIGN_IN,
                Arc::new(kernel_events::EmergencySignInListener(service.clone())),
            ))?;
        }
        // Mật khẩu đổi (module `auth`): mail bảo mật tới chính chủ tài khoản.
        if context.events().contains(listeners::PASSWORD_CHANGED) {
            context.subscribe(Subscription::new(
                listeners::PASSWORD_CHANGED,
                Arc::new(listeners::PasswordChangedListener(service.clone())),
            ))?;
        }
        // Nhân sự nền tảng xin vào dữ liệu của khách (module `auth`): báo người duyệt được.
        if context.events().contains(listeners::SUPPORT_ACCESS_REQUESTED) {
            context.subscribe(Subscription::new(
                listeners::SUPPORT_ACCESS_REQUESTED,
                Arc::new(listeners::SupportRequestListener(service.clone())),
            ))?;
        }
        // Hạn luật định của yêu cầu chủ thể dữ liệu / báo vi phạm (module `privacy`): nhắc người quản trị.
        for name in
            [listeners::REQUEST_DEADLINE, listeners::BREACH_DEADLINE, listeners::DOSSIER_DEADLINE]
        {
            if context.events().contains(name) {
                context.subscribe(Subscription::new(
                    name,
                    Arc::new(listeners::PrivacyDeadlineListener(service.clone())),
                ))?;
            }
        }
        // Yêu cầu của chủ thể được gia hạn / đóng (module `privacy`): báo chủ thể và người gửi thay.
        if context.events().contains(listeners::REQUEST_OUTCOME) {
            let recipients = context.later::<dyn autoxide_privacy::api::OutcomeRecipients>();
            context.subscribe(Subscription::new(
                listeners::REQUEST_OUTCOME,
                Arc::new(listeners::PrivacyOutcomeListener {
                    service: service.clone(),
                    recipients,
                }),
            ))?;
        }
        // Chủ thể không tài khoản xin lại link yêu cầu (module `privacy`): thư tới đúng địa chỉ người đó gõ.
        if context.events().contains(listeners::REQUEST_LINK_REQUESTED) {
            let links = context.later::<dyn autoxide_privacy::api::RequestLinks>();
            context.subscribe(Subscription::new(
                listeners::REQUEST_LINK_REQUESTED,
                Arc::new(listeners::PrivacyRequestLinkListener { service: service.clone(), links }),
            ))?;
        }
        // Địa chỉ để lại cùng yêu cầu chưa xác nhận (module `privacy`): thư xin xác nhận tới địa chỉ đó.
        if context.events().contains(listeners::REQUEST_CONTACT_ADDED) {
            let confirmations = context.later::<dyn autoxide_privacy::api::ContactConfirmations>();
            context.subscribe(Subscription::new(
                listeners::REQUEST_CONTACT_ADDED,
                Arc::new(listeners::PrivacyContactListener {
                    service: service.clone(),
                    confirmations,
                }),
            ))?;
        }
        // Lượt nhập / xuất file xong hay hỏng: báo người bấm.
        for name in [kernel_events::IMPORT_FINISHED, kernel_events::EXPORT_FINISHED] {
            if context.events().contains(name) {
                context.subscribe(Subscription::new(
                    name,
                    Arc::new(kernel_events::FileRunListener(service.clone())),
                ))?;
            }
        }
        // Role, API key, đơn vị chờ duyệt: báo người duyệt được (`crate::approval_notices`).
        for name in approval_notices::ALL {
            if context.events().contains(name) {
                context.subscribe(Subscription::new(
                    name,
                    Arc::new(approval_notices::ApprovalListener(service.clone())),
                ))?;
            }
        }
        // Yêu cầu của chủ thể dữ liệu vừa giao (module `privacy`): báo người được giao.
        if context.events().contains(listeners::REQUEST_ASSIGNED) {
            context.subscribe(Subscription::new(
                listeners::REQUEST_ASSIGNED,
                Arc::new(listeners::PrivacyRequestAssignedListener(service.clone())),
            ))?;
        }
        // Sự cố webhook / file / mail / tên miền / nhật ký / dữ liệu cá nhân: báo người phụ trách (`crate::incidents`).
        for name in incidents::ALL {
            if context.events().contains(name) {
                context.subscribe(Subscription::new(
                    name,
                    Arc::new(incidents::IncidentListener(service.clone())),
                ))?;
            }
        }
        // Tài khoản bị khoá hết cửa vào vì có thể người lạ đã giữ nó: gỡ kênh đẩy người đó đã gắn.
        if context.events().contains(autoxide_kernel::unstable::accounts::ACCESS_REVOKED) {
            context.subscribe(Subscription::new(
                autoxide_kernel::unstable::accounts::ACCESS_REVOKED,
                Arc::new(revoked_access::AccessRevokedListener),
            ))?;
        }
        // Tài khoản bị xoá (module `auth`): xoá dữ liệu của người đó.
        if context.events().contains(autoxide_kernel::privacy::USER_DELETED) {
            context.subscribe(Subscription::new(
                autoxide_kernel::privacy::USER_DELETED,
                Arc::new(privacy::UserDeletedListener),
            ))?;
        }
        // Test gọi thẳng listener (giao lại cùng một event) cần chính service của module.
        #[cfg(test)]
        context.provide::<NotificationsService>(service.clone())?;
        context.provide::<dyn api::Notifier>(Arc::new(provider::Provider(service)))
    }

    // Chế độ "nghỉ": module tắt vẫn xuất hộp thư / tuỳ chọn và xoá chúng khi tài khoản bị xoá.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::NotificationsPersonalData))?;
        context.on_user_deleted(Arc::new(privacy::UserDeletedListener))?;
        context.relocation_check(Arc::new(merge_content::MergeContent));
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
    // Thời hạn lưu dữ liệu cá nhân, đọc từ cấu hình đang có.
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

// Tách / gộp khách.
fn relocation() -> autoxide_kernel::tenancy::Relocation {
    use autoxide_kernel::tenancy::{OnSplit, Relocation};
    use autoxide_kernel::unstable::tenancy::{OnMerge, TablePolicy};
    // Mẫu và nhận diện thương hiệu quyết nội dung thư gửi mọi người của khách: tách thì khách mới có bản sao; gộp thì
    // không sang, kể cả khi khách nhận chưa có — nội dung thông báo của khách nhận không đi theo mẫu do khách khác soạn.
    // Kế hoạch nêu tên chúng (`merge_content.rs`).
    let content = || TablePolicy::TenantWide { on_split: OnSplit::Copy, on_merge: OnMerge::Skip };
    Relocation::new()
        .table("notifications_template_drafts", content())
        .table("notifications_template_versions", content())
        .table("notifications_template_live", content())
        .table("notifications_branding", content())
        .stay(&["notifications_messages", "notifications_inbox", "notifications_delivery_settings"])
        // Thứ một người đã tắt đi cùng tài khoản của họ: tách mà bỏ lại thì khách mới lại gửi thư họ đã từ chối.
        .by_record("notifications_preferences", "user_id")
        // Lần gửi chờ (giờ yên lặng, mail tổng hợp, thử lại) đi cùng tin của nó; gộp thì tin chưa gửi bị bỏ lại
        // (`merge_content.rs`) nên job cũng không sang. Gửi theo nhóm dở dang nhắm tới người của khách nguồn: không sang.
        .follow_jobs(Deliver::KIND, "message_id", "notifications_messages")
        .follow_jobs(crate::service::SendDigest::KIND, "message_id", "notifications_messages")
        .ephemeral_jobs(&[
            group::GroupSend::KIND,
            group_units::UnitsSend::KIND,
            platform::PlatformNoticeJob::KIND,
            platform::TenantNoticeJob::KIND,
        ])
        // Trình duyệt và máy nhận thông báo đẩy: tách thì ở lại khách nguồn. Gộp thì không sang — tài khoản hai khách
        // cùng có sẽ nhận thêm một nơi giao thông báo của khách nhận. Phiên đăng nhập cũng không sang: người dùng đăng
        // nhập lại và ứng dụng đăng ký lại máy.
        .ephemeral(&["notifications_push_subscriptions", "notifications_device_tokens"])
        .ephemeral(&["notifications_throttle"])
        .sealed("notifications_push_subscriptions", "auth_secret", "notifications.push_auth", "id")
        .sealed("notifications_device_tokens", "token", "notifications.device_token", "id")
}
