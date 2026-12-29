//! Module `mail`: gửi mail cho mọi module.
//!
//! Module khác gọi `dyn Mailer` (`autoxide_kernel::mail`); mail vào job queue của module
//! này và được gửi nền, lỗi thì thử lại. Có `AUTOXIDE_MAIL_SMTP_URL` thì gửi qua SMTP;
//! không có thì ghi file `.eml` vào `AUTOXIDE_MAIL_FILE_DIR` (cho dev và test).

mod accept;
pub mod api;
mod attachments;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod bounces;
mod client_config;
mod compose;
mod config;
mod doctor;
mod erasure;
mod messages;
mod migration;
mod outage;
mod personal;
mod private;
mod processors;
mod rate;
mod recheck;
mod sender;
mod service;
mod tenant_smtp;
mod test_send;
mod tools;
mod transport;

#[cfg(test)]
mod attribution_tests;
#[cfg(test)]
mod bounce_tests;
#[cfg(test)]
mod copies_tests;
#[cfg(test)]
mod erasure_tests;
#[cfg(test)]
mod feature_tests;
#[cfg(test)]
mod key_rotation_tests;
#[cfg(test)]
mod messages_tests;
#[cfg(test)]
mod outage_tests;
#[cfg(test)]
mod personal_tests;
#[cfg(test)]
mod private_admin_tests;
#[cfg(test)]
mod private_block_tests;
#[cfg(test)]
mod private_feedback_tests;
#[cfg(test)]
mod private_tests;
#[cfg(test)]
mod rate_tests;
#[cfg(test)]
mod recheck_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod transaction_tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::EventInfo;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::mail::Mailer;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
use autoxide_kernel::tenancy::Relocation;
use autoxide_kernel::unstable::connections::ConnectionProbe;
use autoxide_kernel::unstable::content::ContentField;

use crate::config::MailConfig;
use crate::sender::Sender;
use crate::service::MailService;
use crate::transport::Transport;

/// Lệnh người vận hành gieo dữ liệu đo vào khách nêu theo tên (chỉ có khi bật feature `bench-seed`; khai luôn để
/// danh sách lý do xuyên khách của module không đổi theo feature).
pub(crate) const BENCH_SEED: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "mail.bench_seed",
        "The operator's benchmark seed command fills the tenant it names by short name with made-up mail log rows and bounce records.",
    );

/// Module `mail`, để binary đăng ký trong `crates/app/src/modules.rs` — TRƯỚC các module gửi mail (bên cần
/// `dyn Mailer` đăng ký sau bên cung cấp).
pub fn module() -> impl Module {
    MailModule::default()
}

#[derive(Default)]
struct MailModule {
    /// Có sau `configure`.
    config: Option<MailConfig>,
}

// Hợp đồng module: khai tĩnh trong `manifest`, đăng ký thứ cần service trong `start`.
impl Module for MailModule {
    fn manifest(&self) -> Manifest {
        // Thời hạn giữ sổ dội theo cấu hình; trước `configure` thì mặc định 365 ngày (như trước).
        let days = self.config.as_ref().map_or(365, |config| config.bounce_retention_days);
        let message_days = self.config.as_ref().map_or(90, |config| config.message_retention_days);
        Manifest::new(
            "mail",
            "Outgoing mail for every module, queued and retried, over SMTP or to files in development.",
        )
        .always_enabled()
        .migrations(migration::all)
        .records([
            RecordInfo::of::<bounces::entity::MailBounce>(),
            RecordInfo::of::<messages::entity::MailMessage>(),
            RecordInfo::of::<private::entity::PrivateRecipient>(),
            RecordInfo::of::<private::entity::PrivateBlock>(),
        ])
        // `mail_private_recipients` ở lại cùng job của nó: tách khách thì job không đi theo (kernel chỉ chờ job tới hạn
        // chạy xong), chạy tiếp ở khách nguồn; gộp thì kernel đưa job chưa xong vào dead-letter. `mail_private_blocks`
        // như sổ dội (HMAC theo khoá của khách nguồn).
        // Nhật ký thư như sổ dội: mã băm người nhận dùng khoá của khách nguồn, gộp sang khách khác thì không tra được nữa —
        // ở lại khách nguồn khi tách, bỏ khi gộp.
        .relocation(Relocation::new().ephemeral(&[
            "mail_bounces",
            "mail_throttle",
            "mail_messages",
            "mail_private_recipients",
            "mail_private_blocks",
        ])
        // Thư chờ gửi lại: địa chỉ bị chặn và nhật ký thư không sang khách nào, nên thư cũng không — gửi từ khách nhận thì
        // có thể tới người đã từ chối thư.
        .ephemeral_jobs(&[service::SEND, accept::ACCEPT]))
        // Thư riêng tư (nhật ký riêng, dấu chặn): người quản trị của khách không được biết người nhận — không vào bản
        // xuất dữ liệu khách.
        .unexported_tables(["mail_private_recipients", "mail_private_blocks"])
        .permissions([
            bounces::BOUNCES_READ,
            bounces::BOUNCES_MANAGE,
            bounces::feedback::FEEDBACK_WRITE,
            test_send::MAIL_TEST,
            messages::MESSAGES_READ,
        ])
        .retention([RetentionPolicy::new(
            "mail.bounces",
            "Email addresses whose mail bounced or drew a spam complaint, why, and whether they are suppressed; an \
             address suppressed after a complaint or by hand is kept until it is released or deleted.",
            DataCategory::Basic,
            Keep::Days(days),
        )
        .setting(config::BOUNCE_RETENTION_DAYS.name),
        RetentionPolicy::new(
            "mail.messages",
            "The log of outgoing mail: masked recipient address and its keyed hash, template, status and provider \
             code of each mail (never its subject or body); kept from the time the mail was queued.",
            DataCategory::Basic,
            Keep::Days(message_days),
        )
        .setting(config::MESSAGE_RETENTION_DAYS.name),
        RetentionPolicy::new(
            "mail.private_recipients",
            "The log of a mail whose sender marked its recipient private: status, Message-ID and a keyed hash of the \
             recipient, never listed by any API nor exported; while the mail waits to be sent, also the mail itself \
             (raw address, subject, body), cleared once it is sent or given up on (the daily clean-up clears any left \
             over). Kept from the time the mail was queued.",
            DataCategory::Basic,
            Keep::Days(message_days),
        )
        .setting(config::MESSAGE_RETENTION_DAYS.name),
        RetentionPolicy::new(
            "mail.private_blocks",
            "A keyed hash of an address that a mail with a private recipient hard-bounced at: later mail with a \
             private recipient to it is not sent. Never listed by any API; deleted when the address is released or \
             deleted from the bounce list (suppress it by hand, then release it), and after the bounce keep time.",
            DataCategory::Basic,
            Keep::Days(days),
        )
        .setting(config::BOUNCE_RETENTION_DAYS.name)])
        .schedules([
            Schedule::new(bounces::CLEANUP, bounces::CLEANUP, std::time::Duration::from_secs(24 * 3600)),
            Schedule::new(
                messages::CLEANUP,
                messages::CLEANUP,
                std::time::Duration::from_secs(24 * 3600),
            ),
        ])
        .cross_tenant([
            bounces::SWEEP_RETENTION,
            messages::SWEEP_RETENTION,
            BENCH_SEED,
            bounces::feedback::FEEDBACK_ROUTING,
        ])
        .events([
            bounces::ADDRESS_SUPPRESSED,
            bounces::SUPPRESSION_RELEASED,
            outage::SMTP_FAILING,
            EventInfo::of::<sender::DeliveryFailed>(
                "A mail was refused for good because of its recipient address (SMTP enhanced status \
             5.1.x or 5.2.x); `message_id` is the mail in the mail log (`GET /api/v1/mail/messages/{id}`, masked \
             recipient), `user_id` the account it was sent to (or `null`), `dedupe_key` the sender's key, `enhanced` \
             the enhanced status, `hard` whether the address itself does not work (5.1.1, 5.1.2, 5.1.3, 5.1.6, \
             5.1.10): stop mailing it only when `hard` is true; `copy` says whether the recipient was the mail's \
             `to`, a `cc` or a `bcc` (each recipient is sent on its own). The address itself is never in the event.",
            )
            // Payload gắn với một người (`user_id`, sổ dội): ai nhận nó ra ngoài (webhook, quy tắc tự động) phải đọc được
            // sổ dội.
            .personal(bounces::BOUNCES_READ)
            .about_tenant(),
        ])
        .tenant_settings([
            tenant_smtp::TENANT_SMTP_URL,
            tenant_smtp::TENANT_FROM,
            tenant_smtp::TENANT_SMTP_COUNTRY,
            rate::TENANT_PER_MINUTE,
            rate::TENANT_PER_HOUR,
        ])
        .limits([rate::PLAN_PER_MINUTE, rate::PLAN_PER_HOUR])
        .translation("vi", include_str!("../locales/vi.json"))
        // Không trường nào cho bộ quét nội dung đọc (docs/DECISIONS.md, "MCP bắt buộc, năm thứ làm khi cần").
        .unstable(|unstable| {
            unstable.content(
                [],
                [ContentField::never_the_rest(
                    "Email addresses and what mail servers reported about them: personal data.",
                )],
            )
        })
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(MailConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `mail` started before it was configured"))?;
        if config.smtp_url.is_none() {
            // Mức info lúc khởi động: `migrate`, `backup`, `user create`… cũng khởi động module mà không gửi thư nào.
            // Cảnh báo (warn) đến đúng lúc có thư thật sự bị ghi ra file (`transport.rs`), và `autoxide doctor` nêu nó.
            tracing::info!(
                directory = %config.file_dir.display(),
                "AUTOXIDE_MAIL_SMTP_URL is not set: mail is written to files instead of being \
                 sent; set it for production"
            );
        }
        tenant_smtp::allow_private_networks(config.allow_private_networks);
        // Trước khi `config.file_dir` bị chuyển vào `Transport`.
        let processors = processors::MailProcessors::new(
            &config,
            context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?,
        );
        context.contribute::<dyn autoxide_kernel::privacy::DataProcessors>(Arc::new(processors))?;
        context.client_config(client_config::section(&config)?)?;
        let transport = Arc::new(Transport::new(config.smtp_url.as_deref(), config.file_dir)?);
        let probe = Arc::new(doctor::SmtpProbe {
            transport: transport.clone(),
            from: config.from.clone(),
            url: config.smtp_url.clone(),
        });
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "smtp",
            "Mail can be handed to the configured SMTP server.",
            probe,
        ))?;
        let settings = context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?;
        // Nhật ký từng thư: người nhận băm bằng khoá riêng của khách, dẫn xuất từ khoá gốc của máy chủ.
        let messages = Arc::new(messages::MessageLog::new(
            context.require::<autoxide_kernel::secret::SecretKey>()?,
        ));
        context.job(JobRegistration::new(
            messages::CLEANUP,
            Arc::new(messages::Cleanup(
                config.message_retention_days,
                config.bounce_retention_days,
            )),
        ))?;
        context.routes(messages::http::routes(messages.clone()))?;
        // Lệnh sinh dữ liệu đo: chỉ có khi bật cargo feature `bench-seed`.
        #[cfg(feature = "bench-seed")]
        {
            let seed = bench_seed::task(
                context.kernel::<autoxide_kernel::tenancy::TenantDirectory>()?,
                messages.clone(),
                context.later::<dyn autoxide_auth::api::Users>(),
            );
            context.task(seed)?;
        }
        // Phần của mail trong bản xuất dữ liệu cá nhân: địa chỉ của người dùng hỏi module tài khoản (đăng ký SAU `mail`,
        // nên lấy bằng `later`).
        let users = context.later::<dyn autoxide_auth::api::Users>();
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(Arc::new(
            personal::MailPersonalData {
                users: personal::UsersSource::Later(users),
                messages: messages.clone(),
            },
        ))?;
        // Tài khoản bị xoá: xoá thư và dòng sổ dội gắn với nó (`erasure.rs`).
        context.subscribe(autoxide_kernel::event::Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            Arc::new(erasure::ForgetUser),
        ))?;
        let bounces = Arc::new(bounces::Bounces {
            hard_limit: config.hard_bounce_limit,
            retention_days: config.bounce_retention_days,
            outbox: context.kernel()?,
            messages: Some(messages.clone()),
            directory: Some(Arc::new(context.kernel()?)),
        });
        context.job(JobRegistration::new(
            bounces::CLEANUP,
            Arc::new(bounces::Cleanup(bounces.clone())),
        ))?;
        context.routes(bounces::http::routes(bounces.clone()))?;
        let rate = Arc::new(rate::SendRate::new(
            config.tenant_per_minute,
            config.tenant_per_hour,
            (config.account_per_minute, config.account_per_hour),
            context.kernel()?,
            settings.clone(),
        ));
        // Module gửi thư đăng ký sau `mail`, nên câu trả lời của chúng cũng lấy sau khi mọi module khởi động xong.
        let rechecks = recheck::Rechecks(context.later_contributions());
        // Đính kèm đọc qua `dyn Files` của module `files`, người gửi kiểm lại qua bộ xác thực của module tài khoản —
        // cả hai đăng ký SAU `mail` (module khác gửi thư cần `dyn Mailer` đăng ký trước), nên lấy bằng `later`: kernel
        // điền sau khi mọi module khởi động xong.
        let attachments = Arc::new(attachments::Attachments::new(
            context.later::<dyn autoxide_files::api::Files>(),
            context.recheck(),
            config.limits,
        ));
        let sender = Arc::new(Sender::new(
            (transport, config.from.clone(), config.return_path.clone()),
            context.kernel()?,
            settings,
            bounces.clone(),
            config.allow_private_networks,
            rate.clone(),
            (messages.clone(), attachments.clone(), rechecks.clone(), context.later()),
        )?);
        // Thử kết nối SMTP từ trang cài đặt (`POST /kernel/settings/{name}/test`).
        context.contribute::<dyn ConnectionProbe>(sender.clone())?;
        context.job(JobRegistration::new(service::SEND, sender))?;
        let service = MailService::new(
            context.kernel()?,
            bounces.clone(),
            messages.clone(),
            attachments,
            (rate, rechecks),
            config.limits,
        );
        let service = Arc::new(service);
        // Thư xếp trong transaction của module khác (`Mailer::send_in`).
        let users = context.later::<dyn autoxide_auth::api::Users>();
        let accept = accept::Accept { service: service.clone(), users };
        context.job(JobRegistration::new(accept::ACCEPT, Arc::new(accept)))?;
        context.provide::<dyn Mailer>(service.clone())?;
        // Kiểm trước một thư (cùng luật với `send`) cho module khác báo lỗi ngay lúc nhận yêu cầu.
        context.provide::<dyn api::MailCheck>(service)?;
        // Bộ nối nhà cung cấp (module đăng ký sau) báo dội / khiếu nại qua trait này.
        context.provide::<dyn api::MailFeedback>(bounces.clone())?;
        // Lấy lại `dyn Mailer` từ kernel: bản đã bọc lớp cách ly sandbox, để thư thử của khách sandbox không ra ngoài.
        let mailer = context.require::<dyn Mailer>()?;
        let test = Arc::new(test_send::TestMail::new(mailer, context.translations().clone())?);
        context.routes(test_send::http::routes(test.clone()))?;
        context.tools(tools::all(&bounces, &test, &messages))
    }

    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        // Sổ thư bị dội (địa chỉ email của người nhận) quá hạn giữ vẫn được xoá khi module tắt, theo lịch
        // `mail.bounces_cleanup` (và nhật ký thư, `mail.messages_cleanup`), chỉ ở database có bảng của `mail`. Hàng đợi gửi thư không chạy.
        // Tài khoản bị xoá khi module tắt: vẫn xoá dữ liệu mail của nó (như lúc bật; chỉ cần database, không cần cấu hình).
        context.on_user_deleted(Arc::new(erasure::ForgetUser))?;
        let Some(config) = &self.config else {
            tracing::warn!(
                "turned-off module `mail` has no readable configuration: its bounce clean-up does not run"
            );
            return Ok(());
        };
        context.retention_job(JobRegistration::new(
            bounces::CLEANUP,
            Arc::new(bounces::DormantCleanup(config.bounce_retention_days)),
        ))?;
        // Nhật ký thư (người nhận che bớt và băm) cũng được dọn theo hạn khi module tắt.
        context.retention_job(JobRegistration::new(
            messages::CLEANUP,
            Arc::new(messages::Cleanup(
                config.message_retention_days,
                config.bounce_retention_days,
            )),
        ))?;
        // Bản xuất dữ liệu cá nhân vẫn có phần của mail khi module tắt (như lúc bật).
        let Some(secrets) = context.api::<autoxide_kernel::secret::SecretKey>() else {
            return Err(Error::internal(
                "turned-off module `mail`: the server secret key is not published",
            ));
        };
        context.personal_data(Arc::new(personal::MailPersonalData {
            users: personal::UsersSource::Fixed(context.api::<dyn autoxide_auth::api::Users>()),
            messages: Arc::new(messages::MessageLog::new(secrets)),
        }))
    }
}
