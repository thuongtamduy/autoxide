//! Module `files`: nơi lưu file cho mọi module.
//!
//! Có `AUTOXIDE_FILES_S3_BUCKET` thì lưu trên S3 (hay dịch vụ tương thích S3); không có
//! thì lưu trong thư mục `AUTOXIDE_FILES_DIR`. Module khác dùng `dyn Storage`
//! (`autoxide_kernel::unstable::storage`) mà không cần biết file nằm ở đâu.
//!
//! Người dùng tải file lên, xem, tải xuống và xoá qua `/api/v1/files`; thông
//! tin file nằm trong bảng `files_file`, có giới hạn kích thước và loại.

pub mod api;
mod cleanup;
mod config;
mod doctor;
mod entity;
mod events;
mod http;
mod migration;
mod permissions;
mod processors;
mod scan;
mod service;
mod sessions;
mod store;
mod tools;
mod trash;
mod uploads;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::unstable::http::BodyLimit;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_kernel::unstable::tenancy::{DatabaseRegistry, Relocation};

use crate::config::{Backend, FilesConfig};
use crate::service::FileService;
use crate::store::ObjectStorage;

/// Job dọn thùng rác (cũng là tên lịch, chạy hằng ngày): xoá vĩnh viễn file nằm trong thùng rác quá
/// `AUTOXIDE_TRASH_RETENTION_DAYS` ngày, cả nội dung.
const PURGE_TRASH: &str = "files.purge_trash";

/// Job dọn thùng rác quét file quá hạn của mọi khách trên một database, rồi xoá ở đúng khách của từng file.
const PURGE_TRASH_REASON: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "files.purge_trash",
        "The trash purge (one job per database) finds the files of every tenant kept in the trash past the \
         retention period, then deletes each one for good, with its content, in the tenant it belongs to.",
    );

/// Module `files`, để binary đăng ký trong `crates/app/src/modules.rs` — TRƯỚC các
/// module lưu file.
pub fn module() -> impl Module {
    FilesModule::default()
}

#[derive(Default)]
struct FilesModule {
    /// Có sau `configure`.
    config: Option<FilesConfig>,
}

// Hợp đồng module: khai tĩnh trong `manifest`, đăng ký thứ cần service trong `start`.
impl Module for FilesModule {
    fn manifest(&self) -> Manifest {
        // Tải lên nhận tới giới hạn file, thay cho giới hạn chung của request (manifest được đọc lại sau
        // `configure`, nên giới hạn lấy được từ cấu hình).
        let max = self.config.as_ref().map_or(0, |config| config.limits.max_bytes);
        let bytes = usize::try_from(max).unwrap_or(usize::MAX);
        // Một phần của upload session nhận tới cỡ phần lớn nhất của cấu hình.
        let part = self.config.as_ref().map_or(0, |config| config.sessions.part_max_bytes);
        let part = usize::try_from(part).unwrap_or(usize::MAX);
        let day = std::time::Duration::from_secs(24 * 3600);
        let hour = std::time::Duration::from_secs(3600);
        Manifest::new(
            "files",
            "File storage for every module, on disk or on S3-compatible storage.",
        )
        // Module nền: không gói nào tắt được.
        .always_enabled()
        .limits([service::STORAGE_LIMIT])
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::FileRow>(),
            RecordInfo::of::<entity::SessionRow>(),
            RecordInfo::of::<entity::PartRow>(),
        ])
        // Tách / gộp khách: file không gắn nút, ở lại khách nguồn
        // khi tách; file của thứ đi theo (media…) được kernel chép theo khoá `tenants/<khách>/<module>/<id>/…`.
        .relocation(Relocation::new().stay(&["files_file"]).ephemeral(&[
            "files_uploads",
            "files_upload_sessions",
            "files_upload_parts",
        ]))
        .permissions(permissions::all())
        .events(events::all())
        .body_limits([BodyLimit::post("/", bytes), BodyLimit::put(sessions::http::PART_PATH, part)])
        .translation("vi", include_str!("../locales/vi.json"))
        .schedules([
            // Một lần mỗi ngày cho cả bản cài (database điều khiển): job quét mọi nơi lưu file và đối
            // chiếu từng khoá với database của đúng khách — chạy trên mọi database chỉ lặp lại việc đó.
            Schedule::new(cleanup::CLEAN_ORPHANS, cleanup::CLEAN_ORPHANS, day).on_control_only(),
            // Lượt tải thẳng bỏ dở: bảng `files_uploads` nằm ở database của từng khách,
            // nên chạy trên mọi database.
            Schedule::new(uploads::PURGE_UPLOADS, uploads::PURGE_UPLOADS, hour),
            // Upload session bỏ dở: bảng ở database của từng khách, nên chạy trên mọi database.
            Schedule::new(sessions::PURGE_SESSIONS, sessions::PURGE_SESSIONS, hour),
            // Thùng rác: xoá vĩnh viễn file quá hạn giữ (job của kernel, mỗi database một lần mỗi ngày).
            autoxide_kernel::db::trash::Trash::schedule(PURGE_TRASH),
        ])
        .cross_tenant([PURGE_TRASH_REASON])
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(FilesConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `files` started before it was configured"))?;
        let location = match &config.backend {
            Backend::Local { dir } => {
                tracing::info!(directory = %dir.display(), "files are stored on local disk");
                format!("local disk at {}", dir.display())
            }
            Backend::S3(s3) => {
                tracing::info!(bucket = %s3.bucket, "files are stored in S3");
                format!("S3 bucket `{}`", s3.bucket)
            }
        };
        let storage: Arc<dyn Storage> = Arc::new(ObjectStorage::open(&config.backend)?);
        context.contribute::<dyn autoxide_kernel::privacy::DataProcessors>(Arc::new(
            processors::FileProcessors::new(storage.clone()),
        ))?;
        context.check(autoxide_kernel::unstable::doctor::Check::new(
            "storage",
            "Files can be written, read back and deleted where they are stored.",
            Arc::new(doctor::StorageProbe { storage: storage.clone(), location }),
        ))?;
        // Sổ database, cho job dọn mồ côi (đối chiếu khoá với database của đúng khách).
        let databases: DatabaseRegistry = context.kernel()?;
        let mut service = FileService::new(storage.clone(), context.kernel()?, config.limits);
        service.entitlements = context.kernel()?;
        service.direct = config.direct;
        service.sessions = config.sessions;
        service.jobs = context.kernel()?;
        service.trash = context.kernel()?;
        if let Some(scan) = &config.scan {
            tracing::info!(address = %scan.address, "uploaded files are scanned for viruses with clamd");
            let scanner: Arc<dyn scan::Scanner> =
                Arc::new(scan::Clamd { address: scan.address.clone() });
            context.check(autoxide_kernel::unstable::doctor::Check::new(
                "virus_scanner",
                "The virus scanner (clamd) answers.",
                Arc::new(scan::ScannerProbe { scanner: scanner.clone() }),
            ))?;
            service.scanning = Some(scan::Scanning { scanner, timeout: scan.timeout });
        }
        // Một lần quét chạy tới hạn cấu hình (gửi cả file); cho job thêm một phút để ghi kết quả.
        let scan_limit =
            config.scan.as_ref().map_or(std::time::Duration::from_secs(300), |scan| scan.timeout)
                + std::time::Duration::from_secs(60);
        let trash = service.trash.clone();
        context.usage_counter(&service::STORAGE_LIMIT, Arc::new(service::StorageCounter))?;
        let service = Arc::new(service);
        context.contribute::<dyn PersonalData>(service.clone())?;
        // Tài khoản bị xoá: xoá file của người đó.
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        context.job(JobRegistration::new(
            cleanup::CLEAN_ORPHANS,
            Arc::new(cleanup::CleanOrphans {
                service: service.clone(),
                databases: databases.clone(),
            }),
        ))?;
        context.job(JobRegistration::new(
            uploads::PURGE_UPLOADS,
            Arc::new(uploads::PurgeUploads {
                service: service.clone(),
                databases: databases.clone(),
            }),
        ))?;
        context.job(JobRegistration::new(
            sessions::PURGE_SESSIONS,
            Arc::new(sessions::PurgeSessions { service: service.clone(), databases }),
        ))?;
        // Nối hàng GiB có thể lâu: job được chạy tới 6 giờ (worker tự gia hạn giữ job, không ai chạy trùng).
        context.job(
            JobRegistration::new(
                sessions::COMPLETE_SESSION,
                Arc::new(sessions::CompleteSession { service: service.clone() }),
            )
            .timeout(std::time::Duration::from_secs(6 * 3600)),
        )?;
        // Job quét luôn đăng ký: job đã đẩy khi máy quét còn bật vẫn có người chạy (xem `scan.rs`).
        context.job(
            JobRegistration::new(
                scan::SCAN_FILE,
                Arc::new(scan::ScanFile { service: service.clone() }),
            )
            .timeout(scan_limit),
        )?;
        context.job(JobRegistration::new(
            sessions::REMOVE_PARTS,
            Arc::new(sessions::RemoveParts { service: service.clone() }),
        ))?;
        // Job dọn thùng rác của kernel: tìm file quá hạn rồi gọi `Purge` của service ở khách của từng file.
        context.job(trash.purge_job::<entity::FileRow>(
            PURGE_TRASH,
            PURGE_TRASH_REASON,
            service.clone(),
        ))?;
        // `Arc<FileService>` tự đổi thành `Arc<dyn Files>`: module khác chỉ thấy trait.
        context.provide::<dyn api::Files>(service)?;
        // Nơi lưu riêng của placement mở bằng cùng cài đặt.
        context.provide::<dyn autoxide_kernel::unstable::storage::StorageOpener>(Arc::new(
            store::Opener,
        ))?;
        context.provide::<dyn Storage>(storage)
    }

    // Chế độ nghỉ: module tắt vẫn xuất thông tin file của người dùng và xoá file — cả nội dung
    // trong kho — khi tài khoản bị xoá. Kho mở từ cấu hình của chính module (module tắt vẫn đọc cấu hình), và
    // chia cho kernel / module tắt khác. Không mở được kho thì bên nghe báo lỗi để event được thử lại, không
    // xoá dở (xem `service::DormantPrivacy`).
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        let storage: Option<Arc<dyn Storage>> = match &self.config {
            Some(config) => match ObjectStorage::open(&config.backend) {
                Ok(storage) => Some(Arc::new(storage)),
                Err(error) => {
                    tracing::warn!(error = %error, "turned-off module `files` cannot open its storage");
                    None
                }
            },
            None => None,
        };
        if let Some(storage) = &storage {
            context.share_storage(storage.clone(), Some(Arc::new(store::Opener)));
        }
        context.personal_data(Arc::new(service::DormantPrivacy { storage: storage.clone() }))?;
        context.on_user_deleted(Arc::new(service::DormantPrivacy { storage }))
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod testing {
    //! Đồ dùng chung cho test trong crate này.

    use std::sync::Arc;

    use autoxide_kernel::config::ConfigReader;
    use autoxide_kernel::database::Database;
    use autoxide_kernel::event::Outbox;
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::config::{Config, ConfigSource};
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestDatabase;

    use crate::config::{Backend, Limits};
    use crate::service::FileService;
    use crate::store::ObjectStorage;

    /// Service trên database (đã migrate) của test, lưu file trong một thư mục tạm.
    pub async fn service(test: &TestDatabase, limits: Limits) -> (Arc<FileService>, Database) {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", uuid::Uuid::now_v7()));
        let storage = Arc::new(ObjectStorage::open(&Backend::Local { dir }).unwrap());
        service_on(test, limits, storage).await
    }

    /// Như [`service`], lưu file ở `storage`.
    pub async fn service_on(
        test: &TestDatabase,
        limits: Limits,
        storage: Arc<dyn autoxide_kernel::unstable::storage::Storage>,
    ) -> (Arc<FileService>, Database) {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let database = Database::connect(&config.database).await.unwrap();
        Migrator::new(vec![ModuleMigrations::new("files", crate::migration::all())])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let outbox = Outbox::standalone("files", crate::events::all());
        (Arc::new(FileService::new(storage, outbox, limits)), database)
    }

    pub fn no_limits() -> Limits {
        Limits { max_bytes: 1024 * 1024, allowed_types: None }
    }
}
