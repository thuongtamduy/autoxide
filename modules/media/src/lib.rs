//! Module `media`: thư viện media — ảnh, video, âm thanh, tài liệu trong thư mục lồng nhau,
//! cho website và module khác dùng lại.
//!
//! Nội dung lưu ở nơi lưu chung của chương trình (`dyn Storage` do module `files` công
//! bố — ổ đĩa hay S3), dưới khoá `media/<item_id>/<version_id>` (khách khác khách mặc định: dưới
//! `tenants/<khách>/`); thông tin nằm trong `media_item` / `media_folder`. Module không đọc, ghi
//! hay tham chiếu bảng của `files`. Mọi bảng theo khách (bước 33).
//!
//! REST ở `/api/v1/media` (hướng dẫn: `docs/MEDIA.md`), tool MCP, trait [`api::Media`]
//! cho module khác, hai job định kỳ (dọn thùng rác, dọn nội dung mồ côi).

pub mod api;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod client_config;
mod config;
mod cross_tenant;
mod entity;
mod events;
mod find;
mod http;
mod images;
mod jobs;
mod library;
mod migration;
mod permissions;
mod resource;
mod service;
mod summary;
mod tools;
mod trash;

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
use autoxide_kernel::unstable::http::BodyLimit;
use autoxide_kernel::unstable::storage::Storage;

use crate::config::MediaConfig;
use crate::images::variants::{Generator, MAKE_VARIANTS};
use crate::jobs::{CLEAN_ORPHANS, CleanOrphans, PURGE_TRASH, PurgeTrash};
use crate::service::MediaService;

/// Module `media`, để binary đăng ký trong `crates/app/src/modules.rs` — SAU module `files`
/// (cần `dyn Storage` của nó).
pub fn module() -> impl Module {
    MediaModule::default()
}

#[derive(Default)]
struct MediaModule {
    /// Có sau `configure`.
    config: Option<MediaConfig>,
}

impl Module for MediaModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::unstable::module::navigation::{
            MobilePlacement, NavGroup, NavItem, Navigation,
        };
        use autoxide_kernel::unstable::tenancy::Relocation;
        let navigation =
            Navigation::default().group(NavGroup::new("content", "Content", "file", 50)).item(
                NavItem::new("content.media", "content", "Media library", 40)
                    .permissions(&[crate::permissions::MEDIA_READ.permission()])
                    .mobile(MobilePlacement::Primary, 50),
            );
        // Tải lên và thay nội dung nhận tới giới hạn của item, thay cho giới hạn chung.
        let max = self.config.as_ref().map_or(0, |config| config.limits.max_bytes);
        let bytes = usize::try_from(max).unwrap_or(usize::MAX);
        let day = Duration::from_secs(24 * 3600);
        Manifest::new(
            "media",
            "Media library: images, video, audio and documents in nested folders, with tags, alt \
             text and resized copies.",
        )
        // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được
        // bật kèm (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
        .depends_on(["ai", "files"])
        // Tách / gộp khách (bước 38).
        .relocation(
            Relocation::new()
                .copy_on_split(&["media_folder", "media_lock", "media_tag"])
                .by_org(&["media_item"])
                .follow("media_item_tag", "item_id", "media_item")
                .follow("media_variant", "item_id", "media_item")
                .follow("media_alt_translations", "media_id", "media_item")
                .ephemeral(&["media_uploads"]),
        )
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::item::Model>(),
            RecordInfo::of::<entity::folder::Model>(),
            RecordInfo::of::<entity::tag::Model>(),
            RecordInfo::of::<entity::item_tag::Model>(),
            RecordInfo::of::<entity::variant::Model>(),
            RecordInfo::of::<entity::alt_translation::Model>(),
            RecordInfo::of::<entity::lock::Model>(),
        ])
        .permissions(permissions::all())
        .events(events::with_activity())
        .body_limits([BodyLimit::post("/", bytes), BodyLimit::put("/{id}/content", bytes)])
        .tenant_settings([config::TENANT_ALT_LOCALES])
        .cross_tenant(cross_tenant::all())
        .retention(self.retention())
        .translation("vi", include_str!("../locales/vi.json"))
        .schedules([
            Schedule::new(PURGE_TRASH, PURGE_TRASH, day),
            // Một lần cho cả bản cài: job quét mọi nơi lưu, đối chiếu với database của đúng khách.
            Schedule::new(CLEAN_ORPHANS, CLEAN_ORPHANS, day).on_control_only(),
            // Lượt tải thẳng bỏ dở (bước 40 P4): bảng ở database của từng khách.
            Schedule::new(
                library::direct::PURGE_UPLOADS,
                library::direct::PURGE_UPLOADS,
                Duration::from_secs(3600),
            ),
        ])
        .navigation(navigation)
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(MediaConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `media` started before it was configured"))?;
        let storage = context.require::<dyn Storage>()?;
        let ai = context.require::<dyn autoxide_kernel::unstable::ai::TextModel>()?;
        let section = client_config::section(&config)?;
        let service = Arc::new(
            MediaService::new(storage, context.kernel()?, context.kernel()?, ai, config)
                .with_resources(context.kernel()?)
                .with_settings(context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?),
        );
        let tenants: autoxide_kernel::unstable::tenancy::TenantDirectory = context.kernel()?;
        // Ngôn ngữ dịch `alt` là cấu hình theo khách: request xác định được khách thì lấy của khách.
        if let Some(section) = section {
            context.client_config(
                section.per_tenant(Arc::new(client_config::TenantAltLocales(service.clone()))),
            )?;
        }
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(service.clone())?;
        context.contribute::<dyn autoxide_kernel::unstable::find::FinderSource>(Arc::new(
            find::Items,
        ))?;
        context.resource_type(resource::ITEM, Arc::new(resource::ItemResolver))?;
        context.contribute::<dyn autoxide_kernel::unstable::summary::SummaryMetric>(Arc::new(
            summary::Items,
        ))?;
        // Gieo dòng khoá cây thư mục cho khách mới (bước 33).
        context.contribute::<dyn autoxide_kernel::tenancy::TenantSeed>(Arc::new(LockSeed))?;
        // Tài khoản bị xoá: bỏ liên kết item tới người đó (item vẫn giữ).
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        context.job(JobRegistration::new(
            PURGE_TRASH,
            Arc::new(PurgeTrash { service: service.clone(), tenants: tenants.clone() }),
        ))?;
        context.job(JobRegistration::new(
            CLEAN_ORPHANS,
            Arc::new(CleanOrphans { service: service.clone(), tenants: tenants.clone() }),
        ))?;
        context.job(JobRegistration::new(
            library::direct::PURGE_UPLOADS,
            Arc::new(library::direct::PurgeUploads {
                service: service.clone(),
                tenants: tenants.clone(),
            }),
        ))?;
        context.job(JobRegistration::new(MAKE_VARIANTS, Arc::new(Generator(service.clone()))))?;
        context.job(JobRegistration::new(
            images::avif::MAKE_AVIF,
            Arc::new(images::avif::AvifGenerator(service.clone())),
        ))?;
        context.task(images::refresh::task(service.clone(), tenants.clone()))?;
        for task in bench_tasks(service.clone(), tenants) {
            context.task(task)?;
        }
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service.clone()))?;
        context.provide::<dyn api::Media>(service)
    }

    // Chế độ nghỉ (bước 70 P9): module tắt vẫn xuất item người dùng tải lên và bỏ liên kết khi tài
    // khoản bị xoá — cùng hàm với lúc bật, không cần service (xem `service.rs`).
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(service::DormantPrivacy))?;
        context.on_user_deleted(Arc::new(service::DormantPrivacy))?;
        // Thùng rác quá hạn vẫn được xoá khi module tắt (ảnh có thể chụp người), theo lịch `media.purge_trash`, chỉ ở
        // database có bảng của `media` (`trash.rs`).
        if let Some(config) = &self.config {
            context.retention_job(autoxide_kernel::job::JobRegistration::new(
                PURGE_TRASH,
                Arc::new(trash::DormantPurgeTrash {
                    trash_days: config.trash_days,
                    tenants: context.tenants(),
                }),
            ))?;
        } else {
            tracing::warn!(
                "turned-off module `media` has no readable configuration: its trash clean-up does not run"
            );
        }
        // Nội dung mồ côi (xoá file lỗi sau khi đã xoá dòng) vẫn được dọn khi module tắt; không cần cấu hình.
        context.retention_job(autoxide_kernel::job::JobRegistration::new(
            CLEAN_ORPHANS,
            Arc::new(jobs::DormantCleanOrphans { tenants: context.tenants() }),
        ))?;
        Ok(())
    }
}

impl MediaModule {
    // Thời hạn lưu dữ liệu cá nhân (bước 37 C5), đọc từ cấu hình đang có.
    fn retention(&self) -> Vec<autoxide_kernel::privacy::RetentionPolicy> {
        use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
        let Some(config) = &self.config else {
            return Vec::new();
        };
        vec![
            RetentionPolicy::new(
                "media.trash",
                "Media items in the trash (may show people) before they are deleted for good.",
                DataCategory::Basic,
                Keep::Days(config.trash_days),
            )
            .setting(config::TRASH_DAYS.name),
        ]
    }
}

/// Lệnh sinh dữ liệu đo (bước 39 B1): chỉ có khi bật cargo feature `bench-seed`.
#[cfg(feature = "bench-seed")]
fn bench_tasks(
    service: Arc<MediaService>,
    tenants: autoxide_kernel::unstable::tenancy::TenantDirectory,
) -> Vec<autoxide_kernel::unstable::task::Task> {
    vec![bench_seed::task(service, tenants)]
}

#[cfg(not(feature = "bench-seed"))]
fn bench_tasks(
    _: Arc<MediaService>,
    _: autoxide_kernel::unstable::tenancy::TenantDirectory,
) -> Vec<autoxide_kernel::unstable::task::Task> {
    Vec::new()
}

/// Gieo dòng khoá cây thư mục (`media_lock.folder_tree`) cho khách mới (bước 33). Khách mặc định
/// có dòng từ migration `m0001`.
struct LockSeed;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::tenancy::TenantSeed for LockSeed {
    async fn seed(&self, tenant: &autoxide_kernel::tenancy::TenantContext) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        library::folders::seed_lock(&transaction, tenant).await?;
        transaction.commit().await
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! Đồ dùng chung cho test trong crate này.

    use std::sync::Arc;

    use autoxide_kernel::access::Principal;
    use autoxide_kernel::config::ConfigReader;
    use autoxide_kernel::database::Database;
    use autoxide_kernel::event::Outbox;
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::config::{Config, ConfigSource};
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_kernel::unstable::storage::ByteStream;
    use autoxide_testkit::{MemoryStorage, TestDatabase};
    use bytes::Bytes;
    use futures_util::StreamExt as _;
    use uuid::Uuid;

    use crate::config::{Limits, MediaConfig};
    use crate::service::MediaService;

    /// Cửa sang khách khác mà module nhận lúc khởi động, trên sổ một khách của `database`: chỉ nhận lý do xuyên khách
    /// `media` khai trong manifest, như lúc chạy thật.
    pub fn tenants(database: &Database) -> autoxide_kernel::unstable::tenancy::TenantDirectory {
        use autoxide_kernel::module::Module as _;
        autoxide_testkit::tenant_directory(database, &crate::MediaModule::default().manifest())
    }

    pub fn limits() -> Limits {
        let source = ConfigSource::default();
        let mut reader = ConfigReader::new(&source);
        let config = MediaConfig::read(&mut reader);
        reader.finish(config).unwrap().0.limits
    }

    /// Service trên database (đã migrate) của test, nội dung trong bộ nhớ; AI tắt.
    pub async fn service(
        test: &TestDatabase,
        limits: Limits,
    ) -> (Arc<MediaService>, Arc<MemoryStorage>, Database) {
        let ai = Arc::new(autoxide_testkit::ai::FakeTextModel::disabled());
        service_with_ai(test, limits, ai, false).await
    }

    /// Như [`service`], với mô hình AI cho trước; `send_private`: cho gửi ảnh riêng tư.
    pub async fn service_with_ai(
        test: &TestDatabase,
        limits: Limits,
        ai: Arc<dyn autoxide_kernel::unstable::ai::TextModel>,
        send_private: bool,
    ) -> (Arc<MediaService>, Arc<MemoryStorage>, Database) {
        build(test, limits, ai, send_private, false).await
    }

    /// Như [`service`], bật bản AVIF (`AUTOXIDE_MEDIA_AVIF=true`, bước 39 B8); chỉ khi build có feature `avif`.
    #[cfg(feature = "avif")]
    pub async fn service_avif(
        test: &TestDatabase,
    ) -> (Arc<MediaService>, Arc<MemoryStorage>, Database) {
        let ai = Arc::new(autoxide_testkit::ai::FakeTextModel::disabled());
        build(test, limits(), ai, false, true).await
    }

    async fn build(
        test: &TestDatabase,
        limits: Limits,
        ai: Arc<dyn autoxide_kernel::unstable::ai::TextModel>,
        send_private: bool,
        avif: bool,
    ) -> (Arc<MediaService>, Arc<MemoryStorage>, Database) {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let database = Database::connect(&config.database).await.unwrap();
        // Bảng của kernel: cây tổ chức (bước 34) mà kiểm quyền theo nút đọc tới.
        autoxide_kernel::unstable::module::Modules::new(Vec::new())
            .unwrap()
            .migrator()
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        Migrator::new(vec![ModuleMigrations::new("media", crate::migration::all())])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let storage = Arc::new(MemoryStorage::default());
        let service = on_storage(storage.clone(), limits, ai, send_private, avif);
        (service, storage, database)
    }

    /// Service với cấu hình test trên nơi lưu chung `storage` (khách có nơi lưu riêng của placement thì dùng nơi
    /// đó, như lúc chạy thật), không đụng database: cho test dựng app (`TestApp`) với nhiều khách.
    pub fn service_on(storage: Arc<MemoryStorage>) -> Arc<MediaService> {
        let ai = Arc::new(autoxide_testkit::ai::FakeTextModel::disabled());
        on_storage(storage, limits(), ai, false, false)
    }

    fn on_storage(
        storage: Arc<MemoryStorage>,
        limits: Limits,
        ai: Arc<dyn autoxide_kernel::unstable::ai::TextModel>,
        send_private: bool,
        avif: bool,
    ) -> Arc<MediaService> {
        let config = MediaConfig {
            limits,
            trash_days: 30,
            image_widths: vec![100, 200],
            ai_send_private: send_private,
            avif,
            alt_locales: vec!["en".to_owned(), "vi".to_owned()],
            direct: crate::config::Direct::default(),
            image_jobs: 2,
        };
        Arc::new(MediaService::new(
            storage,
            Outbox::standalone("media", crate::events::all()),
            autoxide_kernel::job::JobQueue::new("media"),
            ai,
            config,
        ))
    }

    pub fn body(bytes: &[u8]) -> ByteStream {
        futures_util::stream::iter([Ok(Bytes::copy_from_slice(bytes))]).boxed()
    }

    /// Người có các permission `permissions` (`media.` thêm sẵn).
    pub fn user(permissions: &[&str]) -> Principal {
        Principal::new(Uuid::now_v7(), permissions.iter().map(|p| format!("media.{p}")))
    }

    pub fn editor() -> Principal {
        user(&["read", "write", "purge"])
    }
}
