//! Module `newsletter`: danh sách bản tin; người đăng ký với xác nhận hai bước; huỷ một chạm
//! (RFC 8058) và trang lựa chọn; chiến dịch (nháp, hẹn giờ, gửi, tạm dừng, tiếp tục, huỷ) gửi
//! theo lô có giới hạn tốc độ, không gửi trùng khi chạy lại; danh sách chặn và bounce; chiến dịch
//! tự tạo khi `content` đăng bài (tuỳ chọn theo danh sách). Không đo lượt mở / lượt bấm.
//!
//! Chỉ API: website hiển thị ô đăng ký, trang xác nhận, trang lựa chọn (repo giao diện riêng).
//! Mail đi qua `dyn Mailer` nên module đăng ký SAU module `mail`; bài mới lấy qua sổ đối tượng
//! của kernel nên đăng ký SAU `content`. Hướng dẫn dùng: `docs/NEWSLETTER.md`.

mod audience;
mod blocks;
mod bulk;
mod campaigns;
mod config;
mod consents;
mod cross_tenant;
mod entity;
mod events;
mod http;
mod migration;
mod permissions;
mod privacy;
mod public;
mod retention;
mod service;
mod summary;
mod tenant_config;
mod text;
mod tools;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::antispam::SpamGuard;
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_kernel::unstable::public_url::PublicUrl;

use crate::config::NewsletterConfig;
use crate::service::{NewsletterService, Parts};

/// Module `newsletter`, để binary đăng ký trong `crates/app/src/modules.rs` — SAU `mail` (gửi
/// mail) và `content` (bài mới).
pub fn module() -> impl Module {
    NewsletterModule::default()
}

#[derive(Default)]
struct NewsletterModule {
    /// Có sau `configure`.
    config: Option<NewsletterConfig>,
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh, `start` dựng service rồi đăng ký những
// gì cần service (route, tool MCP, job, nghe event, dữ liệu cá nhân, số liệu, thao tác hàng loạt).
impl Module for NewsletterModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
        use autoxide_kernel::unstable::tenancy::Relocation;
        let navigation = Navigation::default()
            .group(NavGroup::new("marketing", "Marketing", "megaphone", 40))
            .item(NavItem::new("marketing.newsletter", "marketing", "Newsletter", 30).permissions(
                &[crate::permissions::NEWSLETTER_READ, crate::permissions::NEWSLETTER_EXPORT],
            ));
        let day = std::time::Duration::from_secs(24 * 3600);
        let hour = std::time::Duration::from_secs(3600);
        Manifest::new(
            "newsletter",
            "Newsletter lists, double opt-in subscribers, one-click unsubscribe and campaigns sent \
             in rate-limited batches.",
        )
        .navigation(navigation)
        // Thử nghiệm (bước 70 P3): API và bảng còn có thể đổi; chỉ chạy khi `AUTOXIDE_MODULES` nêu tên.
        .stability(autoxide_kernel::module::Stability::Experimental)
        // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được
        // bật kèm (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
        .depends_on(["mail"])
        // Tách / gộp khách (bước 38).
        .relocation(
            Relocation::new()
                // Người đăng ký là dữ liệu cá nhân của khách nguồn: ở lại khi tách, chuyển khi gộp.
                .stay(&[
                    "newsletter_lists",
                    "newsletter_subscribers",
                    "newsletter_subscriptions",
                    "newsletter_campaigns",
                    "newsletter_deliveries",
                    "newsletter_suppressions",
                ])
                .ephemeral(&[
                    "newsletter_throttle",
                    "newsletter_antispam_nonces",
                    "newsletter_tokens",
                ]),
        )
        .retention(self.retention())
        .cross_tenant(cross_tenant::ALL)
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::ListRow>(),
            RecordInfo::of::<entity::SubscriberRow>(),
            RecordInfo::of::<entity::SubscriptionRow>(),
            RecordInfo::of::<entity::CampaignRow>(),
            RecordInfo::of::<entity::DeliveryRow>(),
            RecordInfo::of::<entity::SuppressionRow>(),
        ])
        .unstable(|unstable| unstable.blocks(blocks::all()))
        .permissions(permissions::all())
        .events(events::all())
        .tenant_settings(tenant_config::all())
        .translation("vi", include_str!("../locales/vi.json"))
        .schedules([
            Schedule::new(retention::CLEANUP, retention::CLEANUP, day),
            // Ghi sổ đồng ý cho đăng ký sổ chưa biết (đăng ký có sẵn, lần gọi sổ bị lỗi).
            Schedule::new(consents::BACKFILL, consents::BACKFILL, hour),
        ])
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(NewsletterConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self.config.clone().ok_or_else(|| {
            Error::internal("module `newsletter` started before it was configured")
        })?;
        let parts = Parts {
            outbox: context.kernel()?,
            guard: context.require::<SpamGuard>()?,
            secret: (*context.require::<SecretKey>()?).clone(),
            mailer: context.require::<dyn Mailer>()?,
            translations: context.translations().clone(),
            jobs: context.kernel()?,
            public_url: context.require::<PublicUrl>()?,
            resources: context.kernel()?,
            tenants: context.kernel()?,
        };
        // Nghe event của module khác bằng tên — chỉ khi module đó có trong chương trình (đăng ký
        // nhận một event không ai khai là lỗi khởi động).
        let listens_published = context.events().contains(campaigns::new_posts::ENTRY_PUBLISHED);
        let listens_failures =
            context.events().contains(autoxide_kernel::unstable::mail::DELIVERY_FAILED);
        // Link trong thư theo khách: `kernel.public_url` và trang riêng `newsletter.link.*` (kernel kiểm host).
        let links = context
            .require::<autoxide_kernel::unstable::tenancy::SiteLinks>()
            .map(|links| (*links).clone())
            .unwrap_or_default();
        let settings = context.require::<dyn autoxide_kernel::tenancy::TenantSettings>().ok();
        let legal = context.require::<dyn autoxide_compliance::api::LegalProfiles>().ok();
        // Sổ đồng ý chung (bước 37 C3): `newsletter` đăng ký SAU `compliance`.
        let consents = context.require::<dyn autoxide_compliance::api::ConsentLedger>().ok();
        let listens_consents = consents.is_some()
            && context.events().contains(autoxide_compliance::api::CONSENT_WITHDRAWN);
        let templates = context
            .require::<autoxide_kernel::unstable::template::TemplateEngine>()
            .map(|engine| (*engine).clone())
            .unwrap_or_default();
        let service = Arc::new(
            NewsletterService::new(parts, config)
                .with_links(links)
                .with_consents(consents)
                .with_marketing_limits(
                    context.require::<dyn autoxide_compliance::api::MarketingLimits>().ok(),
                )
                .with_templates(templates)
                .with_tenant_config(settings, legal),
        );
        context.contribute::<dyn PersonalData>(service.clone())?;
        context.contribute::<dyn autoxide_kernel::unstable::summary::SummaryMetric>(Arc::new(
            summary::Subscribers,
        ))?;
        context.contribute::<dyn autoxide_kernel::unstable::summary::SummaryMetric>(Arc::new(
            summary::Suppressed,
        ))?;
        for action in bulk::actions(&service) {
            context.contribute::<dyn autoxide_kernel::unstable::bulk::BulkAction>(action)?;
        }
        // Tài khoản bị xoá: bỏ `created_by` (`privacy.rs`).
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        if listens_published {
            context.subscribe(Subscription::new(
                campaigns::new_posts::ENTRY_PUBLISHED,
                Arc::new(campaigns::new_posts::NewPostHandler(service.clone())),
            ))?;
        }
        if listens_consents {
            context.subscribe(Subscription::new(
                autoxide_compliance::api::CONSENT_WITHDRAWN,
                Arc::new(consents::ConsentWithdrawn(service.clone())),
            ))?;
        }
        if listens_failures {
            context.subscribe(Subscription::new(
                autoxide_kernel::unstable::mail::DELIVERY_FAILED,
                Arc::new(audience::bounces::DeliveryFailures(service.clone())),
            ))?;
        }
        context.job(JobRegistration::new(
            campaigns::sending::PREPARE,
            Arc::new(campaigns::sending::Preparer(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            campaigns::sending::SEND,
            Arc::new(campaigns::sending::Sender(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            public::SUBSCRIBE,
            Arc::new(public::Subscriber(service.clone())),
        ))?;
        context.job(JobRegistration::new(
            consents::BACKFILL,
            Arc::new(consents::Backfill(service.clone())),
        ))?;
        // Lượt xoá lần hai sau khi xoá tài khoản (`privacy.rs`).
        context.job(JobRegistration::new(
            privacy::FORGET_AGAIN,
            Arc::new(privacy::ForgetAgainRunner),
        ))?;
        context.job(JobRegistration::new(
            retention::CLEANUP,
            Arc::new(retention::Cleanup { service: service.clone() }),
        ))?;
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service))
    }

    // Chế độ nghỉ (bước 70 P9): module tắt vẫn xuất danh sách / chiến dịch người dùng tạo và bỏ `created_by` khi tài khoản bị
    // xoá — cùng hàm với lúc bật, không cần service (xem `privacy.rs`).
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::DormantPrivacy))?;
        context.on_user_deleted(Arc::new(privacy::DormantPrivacy))?;
        // Dọn theo hạn vẫn chạy khi module tắt (đăng ký chưa xác nhận quá hạn, người không còn đăng ký nào), theo
        // lịch `newsletter.cleanup`, chỉ ở database có bảng của `newsletter` (`retention.rs`).
        if let Some(config) = &self.config {
            context.retention_job(JobRegistration::new(
                retention::CLEANUP,
                Arc::new(retention::DormantCleanup {
                    config: config.clone(),
                    tenants: context.tenants(),
                    guard: context.api::<autoxide_kernel::unstable::antispam::SpamGuard>(),
                }),
            ))?;
        } else {
            tracing::warn!(
                "turned-off module `newsletter` has no readable configuration: its retention clean-up does not run"
            );
        }
        Ok(())
    }
}

impl NewsletterModule {
    /// Các loại dữ liệu cá nhân module giữ và thời hạn giữ (cần cấu hình, nên rỗng trước `configure`).
    fn retention(&self) -> Vec<autoxide_kernel::privacy::RetentionPolicy> {
        use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
        let Some(config) = &self.config else {
            return Vec::new();
        };
        vec![
            RetentionPolicy::new(
                "newsletter.subscribers",
                "Subscribers (email address, name) and their subscriptions, kept until they \
                 unsubscribe from every list or are erased on request.",
                DataCategory::Basic,
                Keep::UntilDeleted,
            ),
            RetentionPolicy::new(
                "newsletter.unconfirmed",
                "Sign-ups whose email address was never confirmed.",
                DataCategory::Basic,
                Keep::Days(config.unconfirmed_days),
            )
            .setting(config::UNCONFIRMED_DAYS.name),
        ]
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! Đồ dùng chung cho test trong crate này.

    /// Bên gửi mail giả dùng chung (testkit).
    pub use autoxide_testkit::FakeMailer;

    use autoxide_kernel::module::Module as _;
    use autoxide_kernel::tenancy::TenantContext;
    use autoxide_kernel::unstable::tenancy::TenantDirectory;

    use std::sync::Arc;
    use std::time::Duration;

    use autoxide_kernel::access::Principal;
    use autoxide_kernel::config::ConfigReader;
    use autoxide_kernel::database::Database;
    use autoxide_kernel::unstable::antispam::{AntispamConfig, SpamGuard};
    use autoxide_kernel::unstable::config::{Config, ConfigSource};

    use autoxide_kernel::event::Outbox;
    use autoxide_kernel::i18n::Translations;
    use autoxide_kernel::job::JobQueue;

    use autoxide_kernel::migration::ModuleMigrations;

    use autoxide_kernel::secret::SecretKey;
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_kernel::unstable::public_url::PublicUrl;
    use autoxide_kernel::unstable::resource::ResourceDirectory;
    use autoxide_testkit::TestDatabase;
    use uuid::Uuid;

    use crate::config::NewsletterConfig;
    use crate::service::{NewsletterService, Parts};

    /// Cấu hình đủ để gửi: trang xác nhận, trang lựa chọn, website, địa chỉ người gửi.
    pub fn config() -> NewsletterConfig {
        NewsletterConfig {
            confirm_url: Some("https://www.example.com/confirm?token={token}".to_owned()),
            preferences_url: Some("https://www.example.com/preferences?token={token}".to_owned()),
            site_url: Some("https://www.example.com".to_owned()),
            postal_address: Some("Example Ltd, 1 Example Street, Hanoi".to_owned()),
            ..NewsletterConfig::default()
        }
    }

    #[derive(Clone)]
    pub struct Harness {
        pub service: Arc<NewsletterService>,
        pub mailer: Arc<FakeMailer>,
        pub database: Database,
        /// Khách mặc định trên database của test.
        pub tenant: TenantContext,
        pub resources: ResourceDirectory,
    }

    /// Service trên database (đã migrate) của test; chống spam không chờ 3 giây.
    pub async fn service(test: &TestDatabase, config: NewsletterConfig) -> Harness {
        let antispam = AntispamConfig::default().min_fill(Duration::ZERO);
        service_with(test, config, antispam).await
    }

    /// Như [`service`], với cấu hình chống spam riêng.
    pub async fn service_with(
        test: &TestDatabase,
        config: NewsletterConfig,
        antispam: AntispamConfig,
    ) -> Harness {
        build(test, config, antispam, None, None, None).await
    }

    /// Như [`service`], với sổ đồng ý `ledger` (bản giả của test).
    pub async fn service_with_ledger(
        test: &TestDatabase,
        config: NewsletterConfig,
        ledger: Arc<dyn autoxide_compliance::api::ConsentLedger>,
    ) -> Harness {
        let antispam = AntispamConfig::default().min_fill(Duration::ZERO);
        build(test, config, antispam, None, Some(ledger), None).await
    }

    /// Như [`service`], với bộ đếm thư quảng cáo 24 giờ dùng chung `limits` (bản giả của test).
    pub async fn service_with_limits(
        test: &TestDatabase,
        config: NewsletterConfig,
        limits: Arc<dyn autoxide_compliance::api::MarketingLimits>,
    ) -> Harness {
        let antispam = AntispamConfig::default().min_fill(Duration::ZERO);
        build(test, config, antispam, None, None, Some(limits)).await
    }

    /// Như [`service`], tra khách qua sổ khách `tenants` (vd sổ nhiều khách của một `TestApp`:
    /// `app.tenant_directory(&manifest())`).
    pub async fn service_in(
        test: &TestDatabase,
        config: NewsletterConfig,
        tenants: TenantDirectory,
    ) -> Harness {
        let antispam = AntispamConfig::default().min_fill(Duration::ZERO);
        build(test, config, antispam, Some(tenants), None, None).await
    }

    /// Manifest của module (lý do xuyên khách mà sổ khách của test nhận, như lúc chạy thật).
    pub fn manifest() -> autoxide_kernel::module::Manifest {
        crate::NewsletterModule::default().manifest()
    }

    async fn build(
        test: &TestDatabase,
        config: NewsletterConfig,
        antispam: AntispamConfig,
        tenants: Option<TenantDirectory>,
        ledger: Option<Arc<dyn autoxide_compliance::api::ConsentLedger>>,
        limits: Option<Arc<dyn autoxide_compliance::api::MarketingLimits>>,
    ) -> Harness {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let kernel = Config::read(&mut reader);
        let (kernel, _) = reader.finish(kernel).unwrap();
        let database = Database::connect(&kernel.database).await.unwrap();
        Migrator::new(vec![ModuleMigrations::new("newsletter", crate::migration::all())])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let secret = SecretKey::new(
            database.clone(),
            Some(b"newsletter-test-secret-key-0123456789".to_vec()),
        );
        let guard = Arc::new(SpamGuard::new(secret.clone(), antispam));
        let mailer = Arc::new(FakeMailer::default());
        let translations = Translations::new(vec![(
            "newsletter",
            vec![("vi", include_str!("../locales/vi.json"))],
        )])
        .unwrap();
        let resources = ResourceDirectory::default();
        let parts = Parts {
            outbox: Outbox::standalone("newsletter", crate::events::all()),
            guard,
            secret,
            mailer: mailer.clone(),
            translations,
            jobs: JobQueue::new("newsletter"),
            public_url: Arc::new(PublicUrl::new(Some("https://api.example.com".to_owned()))),
            resources: resources.clone(),
            tenants: tenants
                .unwrap_or_else(|| autoxide_testkit::tenant_directory(&database, &manifest())),
        };
        let service = Arc::new(
            NewsletterService::new(parts, config)
                .with_consents(ledger)
                .with_marketing_limits(limits),
        );
        let tenant = TenantContext::default_on(database.clone());
        Harness { service, mailer, database, tenant, resources }
    }

    /// Người có các permission `permissions` (`newsletter.` thêm sẵn).
    pub fn user(permissions: &[&str]) -> Principal {
        Principal::new(Uuid::now_v7(), permissions.iter().map(|p| format!("newsletter.{p}")))
    }

    pub fn admin() -> Principal {
        user(&["read", "manage", "send", "export", "read_personal"])
    }
}
