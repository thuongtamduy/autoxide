//! Module `mail`: gửi mail cho mọi module.
//!
//! Module khác gọi `dyn Mailer` (`autoxide_kernel::unstable::mail`); mail vào job queue của module
//! này và được gửi nền, lỗi thì thử lại. Có `AUTOXIDE_MAIL_SMTP_URL` thì gửi qua SMTP;
//! không có thì ghi file `.eml` vào `AUTOXIDE_MAIL_FILE_DIR` (cho dev và test).

pub mod api;
mod bounces;
mod client_config;
mod config;
mod doctor;
mod migration;
mod processors;
mod service;
mod transport;

#[cfg(test)]
mod bounce_tests;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::EventInfo;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
use autoxide_kernel::unstable::connections::ConnectionProbe;
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_kernel::unstable::tenancy::Relocation;

use crate::config::MailConfig;
use crate::service::{MailService, Sender};
use crate::transport::Transport;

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
        Manifest::new(
            "mail",
            "Outgoing mail for every module, queued and retried, over SMTP or to files in development.",
        )
        .always_enabled()
        .migrations(migration::all)
        .records([RecordInfo::of::<bounces::entity::MailBounce>()])
        .relocation(Relocation::new().ephemeral(&["mail_bounces"]))
        .permissions([bounces::BOUNCES_READ, bounces::BOUNCES_MANAGE])
        .retention([RetentionPolicy::new(
            "mail.bounces",
            "Email addresses whose mail bounced, why, and whether they are suppressed.",
            DataCategory::Basic,
            Keep::Days(days),
        )
        .setting(config::BOUNCE_RETENTION_DAYS.name)])
        .schedules([Schedule::new(
            bounces::CLEANUP,
            bounces::CLEANUP,
            std::time::Duration::from_secs(24 * 3600),
        )])
        .cross_tenant([bounces::SWEEP_RETENTION])
        .events([
            bounces::ADDRESS_SUPPRESSED,
            bounces::SUPPRESSION_RELEASED,
            EventInfo::of::<service::DeliveryFailed>(
                "A mail was refused for good because of its recipient address (SMTP enhanced status \
             5.1.x or 5.2.x); `to` is the address, `dedupe_key` the sender's key, `enhanced` the \
             enhanced status, `hard` whether the address itself does not work (5.1.1, 5.1.2, \
             5.1.3, 5.1.6, 5.1.10): stop mailing it only when `hard` is true.",
            )
            // Payload mang địa chỉ email: ai nhận nó ra ngoài (webhook, quy tắc tự động) phải đọc được sổ dội.
            .personal(bounces::BOUNCES_READ)
            .about_tenant(),
        ])
        .tenant_settings([
            service::TENANT_SMTP_URL,
            service::TENANT_FROM,
            service::TENANT_SMTP_COUNTRY,
        ])
        .translation("vi", include_str!("../locales/vi.json"))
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
        service::allow_private_networks(config.allow_private_networks);
        // Trước khi `config.file_dir` bị chuyển vào `Transport`.
        let processors = processors::MailProcessors::new(
            &config,
            context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?,
        );
        context.contribute::<dyn autoxide_kernel::privacy::DataProcessors>(Arc::new(processors))?;
        context.client_config(client_config::section(&config)?)?;
        let transport = Arc::new(Transport::new(config.smtp_url.as_deref(), config.file_dir)?);
        let probe = Arc::new(doctor::SmtpProbe { transport: transport.clone() });
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "smtp",
            "Mail can be handed to the configured SMTP server.",
            probe,
        ))?;
        let settings = context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?;
        let bounces = Arc::new(bounces::Bounces {
            hard_limit: config.hard_bounce_limit,
            retention_days: config.bounce_retention_days,
            outbox: context.kernel()?,
        });
        context.job(JobRegistration::new(
            bounces::CLEANUP,
            Arc::new(bounces::Cleanup(bounces.clone())),
        ))?;
        context.routes(bounces::http::routes(bounces.clone()))?;
        let sender = Arc::new(Sender::new(
            transport,
            config.from,
            context.kernel()?,
            settings,
            bounces.clone(),
            config.allow_private_networks,
        ));
        // Thử kết nối SMTP từ trang cài đặt (`POST /kernel/settings/{name}/test`).
        context.contribute::<dyn ConnectionProbe>(sender.clone())?;
        context.job(JobRegistration::new(service::SEND, sender))?;
        let service = MailService::new(context.kernel()?, bounces);
        context.provide::<dyn Mailer>(Arc::new(service))
    }

    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        // Sổ thư bị dội (địa chỉ email của người nhận) quá hạn giữ vẫn được xoá khi module tắt, theo lịch
        // `mail.bounces_cleanup`, chỉ ở database có bảng của `mail`. Hàng đợi gửi thư không chạy.
        let Some(config) = &self.config else {
            tracing::warn!(
                "turned-off module `mail` has no readable configuration: its bounce clean-up does not run"
            );
            return Ok(());
        };
        context.retention_job(JobRegistration::new(
            bounces::CLEANUP,
            Arc::new(bounces::DormantCleanup(config.bounce_retention_days)),
        ))
    }
}
