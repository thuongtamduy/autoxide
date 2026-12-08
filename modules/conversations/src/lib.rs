//! Module `conversations`: chat chăm sóc khách (bước 61).
//!
//! Người mua nhắn tin với cửa hàng hay gian hàng trên sàn, về một sản phẩm hay một đơn; nhân viên trả
//! lời từ hộp thư chung, nhận / giao cuộc trò chuyện, chuyển thành phiếu hỗ trợ (`support`). Tin mới
//! tới gần như tức thì qua stream SSE của kernel; người không online nhận thông báo gom lô. Câu đơn
//! giản được trả lời tự động bằng `AutoResponder` của `support`. Hướng dẫn:
//! `docs/CONVERSATIONS.md`.

mod abuse;
pub mod api;
mod assist;
mod config;
mod cross_tenant;
mod entity;
mod events;
mod http;
mod mask;
mod messages;
mod migration;
mod notify;
#[cfg(test)]
mod pause;
mod permissions;
mod privacy;
mod relocation;
mod resource;
mod service;
mod settings;
mod threads;
mod tools;
mod voice;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, Stability, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, PersonalData, RetentionPolicy};
use autoxide_kernel::unstable::http::BodyLimit;
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_kernel::unstable::work::WorkSource;

use crate::config::ConversationsConfig;
use crate::service::{ConversationsService, Parts};

/// Module `conversations`, để binary đăng ký trong `crates/app/src/modules.rs` — SAU `support`.
pub fn module() -> impl Module {
    ConversationsModule::default()
}

#[derive(Default)]
struct ConversationsModule {
    config: Option<ConversationsConfig>,
}

impl Module for ConversationsModule {
    fn manifest(&self) -> Manifest {
        use voice::{callbacks, recordings};
        let day = Duration::from_secs(24 * 3600);
        // Thời hạn lưu dữ liệu (bước 37) và giới hạn thân webhook đọc từ cấu hình: kernel đọc manifest sau
        // `configure`; trước đó (chưa có cấu hình) không khai thời hạn, giới hạn lấy mặc định.
        let retention = match &self.config {
            Some(config) => vec![
            RetentionPolicy::new(
                "conversations.messages",
                "Chat conversations and their messages, kept this many days after the last \
                 message; the customer's own messages are erased when their account is deleted.",
                DataCategory::Basic,
                Keep::Days(config.retention_days),
            )
            .setting(config::RETENTION_DAYS.name),
            RetentionPolicy::new(
                "conversations.recordings",
                "Call recordings (off unless the shop switches them on), kept this many days after \
                 the call; deleted on request and with the customer's account.",
                DataCategory::Sensitive,
                Keep::Days(config.recording_retention_days),
            )
            .setting(config::RECORDING_RETENTION_DAYS.name),
            RetentionPolicy::new(
                "conversations.callback_requests",
                "Call-back requests with the customer's verified phone number (encrypted); the \
                 number is erased with the account, the request goes with its conversation.",
                DataCategory::Basic,
                Keep::Days(config.retention_days),
            )
            .setting(config::RETENTION_DAYS.name),
            ],
            None => Vec::new(),
        };
        let webhook_max =
            self.config.as_ref().map_or(65536, |config| config.voice_webhook_max_bytes);
        Manifest::new(
            "conversations",
            "Customer chat with a shop or a marketplace store: shared inbox, assignment, read cursors, \
             real-time events, notices for people offline, hand-over to support tickets and automatic \
             answers from approved replies.",
        )
        // Thử nghiệm (bước 70 P3): API và bảng còn có thể đổi; chỉ chạy khi `AUTOXIDE_MODULES` nêu tên.
        .stability(Stability::Experimental)
        .migrations(migration::all)
        .records(entity::records())
        .permissions(permissions::all())
        .events(events::all())
        .org_settings(settings::all())
        .retention(retention)
        .cross_tenant(cross_tenant::all())
        .schedules([
            // Mỗi ngày: xoá cuộc trò chuyện quá hạn lưu (hạn tính theo ngày).
            Schedule::new(privacy::PURGE, privacy::PURGE, day),
            // Mỗi ngày: xoá bản ghi âm quá hạn lưu.
            Schedule::new(recordings::PURGE_RECORDINGS, recordings::PURGE_RECORDINGS, day),
            // Mỗi 15 phút: yêu cầu gọi lại quá hạn.
            Schedule::new(
                callbacks::EXPIRE_CALLBACKS,
                callbacks::EXPIRE_CALLBACKS,
                Duration::from_secs(15 * 60),
            ),
        ])
        .body_limits([BodyLimit::post("/voice/webhooks/{provider}/{line_token}", webhook_max)])
        .relocation(relocation::relocation())
        .translation("vi", include_str!("../locales/vi.json"))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(config::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self.config.clone().ok_or_else(|| {
            Error::internal("module `conversations` started before it was configured")
        })?;
        // `organizations`, `notifications`, `media`, `support`, `ai` đăng ký trước nhưng không bắt
        // buộc: thiếu thì mặc định chính sách, không gửi thông báo, không nhận ảnh, không chuyển phiếu
        // / trả lời tự động, không soạn nháp.
        let notifier = context.require::<dyn autoxide_notifications::api::Notifier>().ok();
        if let Some(notifier) = &notifier {
            notify::declare(notifier.as_ref())?;
        }
        let parts = Parts {
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            settings: settings::Settings {
                orgs: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            },
            verification: context.kernel()?,
            notifier,
            media: context.require::<dyn autoxide_media::api::Media>().ok(),
            intake: context.require::<dyn autoxide_support::api::SupportIntake>().ok(),
            responder: context.require::<dyn autoxide_support::api::AutoResponder>().ok(),
            ai: context.require::<dyn autoxide_kernel::unstable::ai::TextModel>().ok(),
            authenticator: context
                .require::<dyn autoxide_kernel::unstable::access::Authenticator>()
                .ok(),
            resources: Some(context.kernel()?),
            // Bộ nối nhà cung cấp thoại đăng ký TRƯỚC module này; không có thì không gọi điện.
            voice: context.contributions::<dyn autoxide_kernel::unstable::voice::VoiceProvider>(),
            accounts: context.require::<dyn autoxide_compliance::api::AccountVerification>().ok(),
            storage: context.require::<dyn autoxide_kernel::unstable::storage::Storage>().ok(),
            secret: context
                .require::<autoxide_kernel::secret::SecretKey>()
                .ok()
                .map(|key| (*key).clone()),
            translations: context.translations().clone(),
        };
        let service = Arc::new(ConversationsService::new(parts, config));
        let tenants: TenantDirectory = context.kernel()?;
        context.contribute::<dyn PersonalData>(service.clone())?;
        let copies = privacy::ProviderCopies { voice: service.parts.voice.clone() };
        context.contribute::<dyn autoxide_kernel::unstable::tenancy::BeforeTenantErased>(
            Arc::new(copies),
        )?;
        // Cuộc trò chuyện là một loại đối tượng: phiếu hỗ trợ chuyển từ chat trỏ về nó.
        context.resource_type("conversations.thread", Arc::new(resource::ThreadResolver))?;
        // Hộp việc (bước 51): yêu cầu gọi lại đang mở.
        context.contribute::<dyn WorkSource>(Arc::new(voice::work::Callbacks))?;
        // Tài khoản bị xoá: ẩn danh hoá phía người mua (`privacy.rs`).
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        use voice::{callbacks, calls, recordings};
        let jobs = [
            JobRegistration::new(
                assist::AUTO_REPLY,
                Arc::new(assist::AutoReplies(service.clone())),
            ),
            JobRegistration::new(notify::NOTIFY_UNREAD, Arc::new(notify::Unread(service.clone()))),
            JobRegistration::new(privacy::PURGE, Arc::new(privacy::Purge(service.clone()))),
            JobRegistration::new(
                calls::PROCESS_VOICE_EVENT,
                Arc::new(calls::ProcessEvents(service.clone())),
            ),
            JobRegistration::new(
                recordings::FETCH_RECORDING,
                Arc::new(recordings::Fetcher(service.clone())),
            ),
            JobRegistration::new(
                recordings::PURGE_RECORDINGS,
                Arc::new(recordings::Purger(service.clone(), tenants.clone())),
            ),
            JobRegistration::new(
                callbacks::EXPIRE_CALLBACKS,
                Arc::new(callbacks::ExpireCallbacks(service.clone(), tenants)),
            ),
        ];
        for job in jobs {
            context.job(job)?;
        }
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service))
    }

    // Chế độ nghỉ (bước 70 P9): module tắt vẫn xuất cuộc trò chuyện của người dùng và ẩn danh hoá khi
    // tài khoản bị xoá — cùng hàm với lúc bật, không cần service (xem `privacy.rs`). Bản ghi âm xoá qua kho
    // dùng chung và bộ nối thoại đang bật; thiếu thì báo lỗi để event được thử lại.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        let voice = context.contributions::<dyn autoxide_kernel::unstable::voice::VoiceProvider>();
        let part =
            Arc::new(privacy::DormantPrivacy { tenants: context.tenants(), voice: voice.clone() });
        context.personal_data(part.clone())?;
        let copies = privacy::ProviderCopies { voice: part.voice.clone() };
        context.before_tenant_erased(Arc::new(copies))?;
        context.on_user_deleted(part)?;
        // Dọn theo hạn vẫn chạy khi module tắt (cuộc trò chuyện quá hạn lưu, bản ghi âm quá hạn), theo lịch của
        // chính hai job đó trong `manifest` và chỉ ở database có bảng của `conversations`.
        context.retention_job(JobRegistration::new(
            voice::recordings::PURGE_RECORDINGS,
            Arc::new(voice::recordings::DormantPurger {
                tenants: context.tenants(),
                voice,
                retention_days: self.config.as_ref().map(|config| config.recording_retention_days),
            }),
        ))?;
        match &self.config {
            Some(config) => context.retention_job(JobRegistration::new(
                privacy::PURGE,
                Arc::new(privacy::DormantPurge { retention_days: config.retention_days }),
            )),
            None => {
                tracing::warn!(
                    "turned-off module `conversations` has no readable configuration: its conversation \
                     retention clean-up does not run"
                );
                Ok(())
            }
        }
    }
}
