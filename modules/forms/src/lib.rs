//! Module `forms`: định nghĩa form với danh sách kiểu trường đóng, nhận bài gửi công khai qua bộ
//! chống spam chung của kernel (hai pha), hộp thư quản trị, xuất CSV, mail báo quản trị
//! viên, xuất / xoá theo email, tự xoá theo thời hạn.
//!
//! Chỉ API: website hiển thị form và gửi bài (repo giao diện riêng). Mail báo đi qua `dyn
//! Mailer`, file xuất CSV lớn lưu qua `dyn Storage`, nên module đăng ký SAU module `mail` và
//! `files`. Hướng dẫn dùng: `docs/FORMS.md`.

mod blocks;
mod config;
mod cross_tenant;
mod entity;
mod events;
mod forms;
mod http;
mod migration;
mod permissions;
mod privacy;
mod retention;
mod service;
mod submissions;
mod tools;
mod work;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Event, Subscription};
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::antispam::SpamGuard;
use autoxide_kernel::unstable::http::BodyLimit;
use autoxide_kernel::unstable::mail::Mailer;
use autoxide_kernel::unstable::public_url::PublicUrl;
use autoxide_kernel::unstable::storage::Storage;

use crate::config::FormsConfig;
use crate::service::{FormsService, Parts};

/// Module `forms`, để binary đăng ký trong `crates/app/src/modules.rs` — SAU module `mail` và
/// `files`.
pub fn module() -> impl Module {
    FormsModule::default()
}

#[derive(Default)]
struct FormsModule {
    /// Có sau `configure`.
    config: Option<FormsConfig>,
}

// Hợp đồng module: `manifest` khai mọi thứ tĩnh (đọc lại sau `configure`, nên
// thời hạn lưu và giới hạn thân request lấy được từ cấu hình), `start` dựng service rồi đăng ký những gì cần service.
impl Module for FormsModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
        use autoxide_kernel::unstable::tenancy::Relocation;
        let navigation = Navigation::default()
            .group(NavGroup::new("marketing", "Marketing", "megaphone", 40))
            .item(
                NavItem::new("marketing.forms", "marketing", "Forms", 20)
                    .permissions(&[
                        crate::permissions::FORMS_READ.permission(),
                        crate::permissions::FORMS_EXPORT.permission(),
                    ])
                    .counter("forms.new_submissions"),
            );
        let max_body = self.config.as_ref().map_or(65_536, |config| config.max_submission_bytes);
        Manifest::new(
            "forms",
            "Forms with typed fields, public submissions behind spam protection, an inbox, CSV \
             export and retention.",
        )
        // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được
        // bật kèm (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
        .depends_on(["mail", "files"])
        // Tách / gộp khách (bước 38).
        .relocation(
            Relocation::new()
                .by_org(&["forms_forms"])
                .follow("forms_form_versions", "form_id", "forms_forms")
                .follow("forms_submissions", "form_id", "forms_forms")
                .follow("forms_exports", "form_id", "forms_forms")
                .ephemeral(&["forms_throttle", "forms_antispam_nonces"]),
        )
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::form::Model>(),
            RecordInfo::of::<entity::form_version::Model>(),
            RecordInfo::of::<entity::submission::Model>(),
            RecordInfo::of::<entity::export::Model>(),
        ])
        .permissions(permissions::all())
        .events(events::with_activity())
        .retention(self.retention())
        .cross_tenant(cross_tenant::ALL)
        .translation("vi", include_str!("../locales/vi.json"))
        // Khối cho trang dựng bằng khối (bước 67): hạng thử nghiệm, khai trong `unstable`.
        .unstable(|unstable| unstable.blocks(blocks::all()))
        .tenant_settings([config::TENANT_RETENTION_DAYS])
        .schedules([Schedule::new(
            retention::CLEANUP,
            retention::CLEANUP,
            std::time::Duration::from_secs(24 * 3600),
        )])
        .body_limits([BodyLimit::post("/public/{key}/submissions", max_body)])
        .navigation(navigation)
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(FormsConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `forms` started before it was configured"))?;
        let parts = Parts {
            outbox: context.kernel()?,
            guard: context.require::<SpamGuard>()?,
            secret: (*context.require::<SecretKey>()?).clone(),
            mailer: context.require::<dyn Mailer>()?,
            translations: context.translations().clone(),
            storage: context.require::<dyn Storage>()?,
            jobs: context.kernel()?,
            public_url: context.require::<PublicUrl>()?,
            settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?,
            sensitive: context.require::<autoxide_kernel::privacy::SensitiveReads>()?,
        };
        let tenants: autoxide_kernel::unstable::tenancy::TenantDirectory = context.kernel()?;
        let service = Arc::new(FormsService::new(parts, config));
        context.contribute::<dyn PersonalData>(service.clone())?;
        context.contribute::<dyn autoxide_kernel::unstable::work::WorkSource>(Arc::new(
            work::NewSubmissions,
        ))?;
        context.contribute::<dyn autoxide_kernel::unstable::summary::SummaryMetric>(Arc::new(
            work::NewSubmissions,
        ))?;
        // Khối `forms.embed` của trang dựng từ khối (bước 67).
        context.block_data(blocks::EMBED.name, Arc::new(blocks::FormBlocks(service.clone())))?;
        // Bài vào hộp thư: mail báo quản trị viên (`submissions/notify.rs`).
        context.subscribe(Subscription::new(
            events::SubmissionReceived::NAME,
            Arc::new(submissions::notify::Notifier(service.clone())),
        ))?;
        // Tài khoản bị xoá: bỏ `created_by` (`privacy.rs`).
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        context.job(JobRegistration::new(
            retention::CLEANUP,
            Arc::new(retention::Cleanup { service: service.clone(), tenants }),
        ))?;
        context.job(JobRegistration::new(
            submissions::exports::EXPORT,
            Arc::new(submissions::exports::Exporter(service.clone())),
        ))?;
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service))
    }

    // Chế độ nghỉ (bước 70 P9): module tắt vẫn xuất form người dùng tạo và bỏ `created_by` khi tài
    // khoản bị xoá — cùng hàm với lúc bật, không cần service (xem `privacy.rs`) — và vẫn dọn theo hạn.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::DormantPrivacy))?;
        context.on_user_deleted(Arc::new(privacy::DormantPrivacy))?;
        // Dọn theo hạn vẫn chạy khi module tắt (bài quá hạn, dấu vết IP, file CSV xuất theo `expires_at`), theo lịch
        // `forms.cleanup` và chỉ ở database có bảng của `forms` (`retention.rs`).
        if let Some(config) = &self.config {
            context.retention_job(JobRegistration::new(
                retention::CLEANUP,
                Arc::new(retention::DormantCleanup {
                    config: config.clone(),
                    tenants: context.tenants(),
                    guard: context.api::<autoxide_kernel::unstable::antispam::SpamGuard>(),
                    settings: context.api::<dyn autoxide_kernel::tenancy::TenantSettings>(),
                }),
            ))?;
        } else {
            tracing::warn!(
                "turned-off module `forms` has no readable configuration: its retention clean-up does not run"
            );
        }
        Ok(())
    }
}

impl FormsModule {
    // Thời hạn lưu dữ liệu cá nhân (bước 37 C5), đọc từ cấu hình đang có.
    fn retention(&self) -> Vec<autoxide_kernel::privacy::RetentionPolicy> {
        use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
        let Some(config) = &self.config else {
            return Vec::new();
        };
        let submissions = match config.retention_days {
            0 => Keep::UntilDeleted,
            days => Keep::Days(days),
        };
        vec![
            RetentionPolicy::new(
                "forms.submissions",
                "Answers sent through forms (may hold names, emails, phone numbers).",
                DataCategory::Basic,
                submissions,
            )
            .setting(config::RETENTION_DAYS.name),
            RetentionPolicy::new(
                "forms.spam",
                "Submissions marked as spam.",
                DataCategory::Basic,
                Keep::Days(config.spam_retention_days),
            )
            .setting(config::SPAM_RETENTION_DAYS.name),
            RetentionPolicy::new(
                "forms.ip_hashes",
                "Hashed network address of each submission.",
                DataCategory::Security,
                Keep::Days(config.ip_retention_days),
            )
            .setting(config::IP_RETENTION_DAYS.name),
        ]
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! Đồ dùng chung cho test trong crate này.

    /// Bên gửi mail giả dùng chung (testkit).
    pub use autoxide_testkit::FakeMailer;

    /// Manifest của module (lý do xuyên khách mà sổ khách của test nhận, như lúc chạy thật).
    pub fn manifest() -> autoxide_kernel::module::Manifest {
        use autoxide_kernel::module::Module as _;
        crate::FormsModule::default().manifest()
    }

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
    use autoxide_testkit::{MemoryStorage, TestDatabase};
    use uuid::Uuid;

    use crate::config::FormsConfig;
    use crate::service::{FormsService, Parts};

    /// Service trên database (đã migrate) của test; chống spam không chờ 3 giây.
    pub async fn service(
        test: &TestDatabase,
        config: FormsConfig,
    ) -> (Arc<FormsService>, Arc<FakeMailer>, Database) {
        let antispam = AntispamConfig::default().min_fill(Duration::ZERO);
        service_with(test, config, antispam).await
    }

    /// Như [`service`], với cấu hình chống spam riêng.
    pub async fn service_with(
        test: &TestDatabase,
        config: FormsConfig,
        antispam: AntispamConfig,
    ) -> (Arc<FormsService>, Arc<FakeMailer>, Database) {
        let (service, mailer, database, _) = service_with_storage(test, config, antispam).await;
        (service, mailer, database)
    }

    /// Như [`service_with`], trả thêm nơi lưu trong bộ nhớ mà service ghi file xuất vào.
    pub async fn service_with_storage(
        test: &TestDatabase,
        config: FormsConfig,
        antispam: AntispamConfig,
    ) -> (Arc<FormsService>, Arc<FakeMailer>, Database, Arc<MemoryStorage>) {
        let settings = Arc::new(autoxide_testkit::FakeTenantSettings::default());
        service_with_settings(test, config, antispam, settings).await
    }

    /// Như [`service_with_storage`], đọc cấu hình theo khách từ `settings` (vd của một `TestApp`).
    pub async fn service_with_settings(
        test: &TestDatabase,
        config: FormsConfig,
        antispam: AntispamConfig,
        settings: Arc<dyn autoxide_kernel::tenancy::TenantSettings>,
    ) -> (Arc<FormsService>, Arc<FakeMailer>, Database, Arc<MemoryStorage>) {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let kernel = Config::read(&mut reader);
        let (kernel, _) = reader.finish(kernel).unwrap();
        let database = Database::connect(&kernel.database).await.unwrap();
        // Bảng của kernel: cây tổ chức (bước 34) mà kiểm quyền theo nút đọc tới.
        autoxide_kernel::unstable::module::Modules::new(Vec::new())
            .unwrap()
            .migrator()
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        Migrator::new(vec![ModuleMigrations::new("forms", crate::migration::all())])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let secret =
            SecretKey::new(database.clone(), Some(b"forms-test-secret-key-0123456789".to_vec()));
        let guard = Arc::new(SpamGuard::new(secret.clone(), antispam));
        let mailer = Arc::new(FakeMailer::default());
        let storage = Arc::new(MemoryStorage::new());
        let translations =
            Translations::new(vec![("forms", vec![("vi", include_str!("../locales/vi.json"))])])
                .unwrap();
        let parts = Parts {
            outbox: Outbox::standalone("forms", crate::events::all()),
            guard,
            secret,
            mailer: mailer.clone(),
            translations,
            storage: storage.clone(),
            jobs: JobQueue::new("forms"),
            public_url: Arc::new(PublicUrl::default()),
            settings,
            sensitive: Arc::new(autoxide_kernel::privacy::SensitiveReads::standalone()),
        };
        (Arc::new(FormsService::new(parts, config)), mailer, database, storage)
    }

    /// Người có các permission `permissions` (`forms.` thêm sẵn).
    pub fn user(permissions: &[&str]) -> Principal {
        Principal::new(Uuid::now_v7(), permissions.iter().map(|p| format!("forms.{p}")))
    }

    /// Mọi quyền quản trị của module (không có `forms.submit`: quản trị viên gửi form như mọi
    /// người).
    pub fn admin() -> Principal {
        user(&["read", "manage", "review", "export", "read_personal"])
    }
}
