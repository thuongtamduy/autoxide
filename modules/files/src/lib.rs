//! Module `files`: nơi lưu file cho mọi module.
//!
//! Có `AUTOXIDE_FILES_S3_BUCKET` thì lưu trên S3 (hay dịch vụ tương thích S3); không có
//! thì lưu trong thư mục `AUTOXIDE_FILES_DIR`. Module khác dùng `dyn Storage`
//! (`autoxide_kernel::unstable::storage`) mà không cần biết file nằm ở đâu.
//!
//! Người dùng tải file lên (một đường chung: `POST /api/v1/files/uploads` cấp đích, client tự gửi nội dung, rồi hoàn
//! tất — `uploads.rs`), xem, tải xuống và xoá qua `/api/v1/files`; thông tin file nằm trong bảng `files_file`, có
//! giới hạn kích thước và loại (loại thật đọc từ nội dung, `sniff.rs`).

pub mod api;
mod attachments;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod cleanup;
mod config;
mod content;
mod doctor;
mod downloads;
mod entity;
mod events;
mod evidence;
mod figures;
mod filter;
mod find;
mod http;
mod import_source;
mod keep;
mod migration;
mod permissions;
mod processors;
mod public;
mod range;
mod relocation;
mod retention;
mod scan;
mod service;
mod share;
mod sniff;
mod store;
mod stored;
mod takedown;
mod tenant_limits;
mod tools;
mod trash;
mod uploads;
mod variants;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_kernel::unstable::tenancy::RelocationCheck;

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

/// Job dọn lượt tải lên (mỗi giờ, mỗi database một lần) quét lượt bỏ dở / kẹt, file chờ quét quá lâu, file quá hạn tự xoá và chứng cứ quá ngày
/// giữ của mọi khách trên database đó, rồi xử lý từng lượt ở đúng khách của nó (`uploads/cleanup.rs`). Khai ở đây cùng các lý do
/// khác của module.
pub(crate) const SWEEP_UPLOADS_REASON: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "files.sweep_uploads",
        "The upload sweep (one job per database, every hour) finds the abandoned or stuck uploads, the files \
         waiting too long for a virus scan, and the files and evidence whose date has passed of every tenant, then ends \
         each one in the tenant it belongs to.",
    );

/// Job dọn nội dung mồ côi (mỗi ngày) liệt kê khoá ở mọi nơi lưu, rồi đối chiếu từng khoá với database của đúng khách
/// mang nó (`cleanup.rs`).
pub(crate) const CLEAN_ORPHANS_REASON: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "files.clean_orphans",
        "The orphan cleanup (every day) lists the stored content of every file store, then checks each key against \
         the records of the tenant it belongs to and removes content no record points to.",
    );

/// Lệnh người vận hành gieo dữ liệu đo vào khách nêu theo tên (chỉ có khi bật feature `bench-seed`; khai luôn để
/// danh sách lý do xuyên khách của module không đổi theo feature).
pub(crate) const BENCH_SEED: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "files.bench_seed",
        "The operator's benchmark seed command fills the tenant it names by short name with made-up file records and share links.",
    );

/// The `files` module, to register before every module that stores files (the binary does it in
/// `crates/app/src/modules.rs`).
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
        let day = std::time::Duration::from_secs(24 * 3600);
        let hour = std::time::Duration::from_secs(3600);
        Manifest::new(
            "files",
            "File storage for every module, on disk or on S3-compatible storage.",
        )
        // Module nền: không gói nào tắt được.
        .always_enabled()
        // Máy quét virus do module khác cắm vào (`api::Scanner`): có thì dùng, không có thì như cũ.
        .optional::<dyn api::Scanner>()
        .limits([service::STORAGE_LIMIT])
        .migrations(migration::all)
        .records([
            RecordInfo::of::<entity::FileRow>(),
            RecordInfo::of::<entity::UploadRow>(),
            RecordInfo::of::<entity::PartRow>(),
            RecordInfo::of::<entity::ShareLinkRow>(),
            RecordInfo::of::<entity::VariantRow>(),
            RecordInfo::of::<entity::AttachmentRow>(),
            RecordInfo::of::<entity::EvidenceRow>(),
        ])
        // Tách / gộp khách: file đi theo bản ghi giữ nó; nội dung được kernel chép theo khoá
        // `tenants/<khách>/<thư mục>/<ID file>/…` (`relocation.rs`).
        .relocation(relocation::relocation())
        .permissions(permissions::all())
        .tenant_settings([tenant_limits::ALLOWED_TYPES, tenant_limits::MAX_BYTES])
        .retention(retention::policies(self.config.as_ref()))
        .events(events::all())
        .translation("vi", include_str!("../locales/vi.json"))
        .unstable(|unstable| {
            unstable.content(content::KINDS.iter().copied(), content::FIELDS.iter().copied())
        })
        .schedules([
            // Một lần mỗi ngày cho cả bản cài (database điều khiển): job quét mọi nơi lưu file và đối
            // chiếu từng khoá với database của đúng khách — chạy trên mọi database chỉ lặp lại việc đó.
            Schedule::new(cleanup::CLEAN_ORPHANS, cleanup::CLEAN_ORPHANS, day).on_control_only(),
            // Lượt tải lên bỏ dở / kẹt và file chờ quét quá lâu: bảng nằm ở database của từng khách, nên chạy trên
            // mọi database.
            Schedule::new(uploads::SWEEP, uploads::SWEEP, hour),
            // Thùng rác: xoá vĩnh viễn file quá hạn giữ (job của kernel, mỗi database một lần mỗi ngày).
            autoxide_kernel::db::trash::Trash::schedule(PURGE_TRASH),
        ])
        .cross_tenant([
            PURGE_TRASH_REASON,
            SWEEP_UPLOADS_REASON,
            CLEAN_ORPHANS_REASON,
            uploads::LINK_REASON,
            downloads::DOWNLOAD_LINK_REASON,
            share::SHARE_LINK_REASON,
            public::PUBLIC_FILE_REASON,
            BENCH_SEED,
        ])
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
        // Cửa sang khách khác (lý do khai ở `Manifest::cross_tenant`): job dọn mồ côi đối chiếu khoá với database của
        // đúng khách, job dọn lượt tải lên xử lý từng lượt ở khách của nó.
        let tenants: TenantDirectory = context.kernel()?;
        let mut service = FileService::new(storage.clone(), context.kernel()?, config.limits);
        service.entitlements = context.kernel()?;
        service.uploads = config.uploads;
        service.links = uploads::Links {
            secrets: Some(context.require::<autoxide_kernel::secret::SecretKey>()?),
            public_url: (*context.require::<autoxide_kernel::public_url::PublicUrl>()?).clone(),
        };
        service.jobs = context.kernel()?;
        service.link_limits = config.links;
        service.thumbnails = config.thumbnails.clone();
        service.trash = context.kernel()?;
        service.settings = Some(context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?);
        service.accounts = Some(context.later());
        if let Some(scanner) =
            scan::choose_scanner(context.optional::<dyn api::Scanner>()?, &config.scan)?
        {
            tracing::info!(scanner = %scanner.describe(), "uploaded files are scanned for viruses");
            context.check(autoxide_kernel::unstable::doctor::Check::new(
                "virus_scanner",
                "The virus scanner answers.",
                Arc::new(scan::ScannerProbe { scanner: scanner.clone() }),
            ))?;
            service.scanning = Some(scan::Scanning { scanner, timeout: config.scan.timeout });
        }
        // Một lần quét chạy tới hạn cấu hình (gửi cả file); cho job thêm một phút để ghi kết quả.
        let scan_limit = config.scan.timeout + std::time::Duration::from_secs(60);
        let trash = service.trash.clone();
        context.contribute::<dyn RelocationCheck>(Arc::new(relocation::FilesFollowRecords))?;
        context.usage_counter(&service::STORAGE_LIMIT, Arc::new(service::StorageCounter))?;
        // Ô tìm chung (`GET /api/v1/kernel/find`) và trang tổng quan (`GET /api/v1/kernel/figures`).
        context.contribute::<dyn autoxide_kernel::find::FinderSource>(Arc::new(find::Files))?;
        context.contribute::<dyn autoxide_kernel::unstable::content::ContentSource>(Arc::new(
            content::FileContent,
        ))?;
        context.contribute::<dyn autoxide_kernel::figures::FigureSource>(Arc::new(
            figures::FilesBlockedByScan,
        ))?;
        let service = Arc::new(service);
        context.contribute::<dyn PersonalData>(service.clone())?;
        // Tài khoản bị xoá: xoá file của người đó.
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        // Bản ghi của module khác bị xoá (event vòng đời `Removed` module chủ khai): gỡ file gắn vào nó.
        let removals = attachments::RecordRemoved::removals(context.resource_events());
        let removed = Arc::new(attachments::RecordRemoved {
            service: service.clone(),
            events: removals.clone(),
        });
        let mut subscribed: Vec<&'static str> = Vec::new();
        for removal in removals {
            // Một event có thể báo `Removed` cho nhiều loại: đăng ký một lần, bên nghe tự xét từng loại.
            if !subscribed.contains(&removal.event) {
                subscribed.push(removal.event);
                // Cả khi gói của khách chỉ đọc: bản ghi đã xoá rồi (việc luật bắt buộc vẫn xoá được), event bị bỏ qua thì
                // không giao lại và file của nó công khai mãi.
                context.subscribe(
                    Subscription::new(removal.event, removed.clone()).allowed_while_read_only(),
                )?;
            }
        }
        context.routes(http::routes(service.clone(), tenants.clone()))?;
        context.tools(tools::all(&service))?;
        // Lệnh sinh dữ liệu đo, chỉ có khi bật feature `bench-seed` (bản phát hành không có).
        #[cfg(feature = "bench-seed")]
        context.task(bench_seed::task(context.kernel()?))?;
        context.job(JobRegistration::new(
            cleanup::CLEAN_ORPHANS,
            Arc::new(cleanup::CleanOrphans { service: service.clone(), tenants: tenants.clone() }),
        ))?;
        context.job(JobRegistration::new(
            uploads::SWEEP,
            Arc::new(uploads::Sweep { service: service.clone(), tenants }),
        ))?;
        // Ghép và chép hàng GiB có thể lâu: job được chạy tới 6 giờ (worker tự gia hạn giữ job, không ai chạy trùng).
        context.job(
            JobRegistration::new(
                uploads::COMPLETE_UPLOAD,
                Arc::new(uploads::CompleteUpload { service: service.clone() }),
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
        // Quét lại hàng loạt: mỗi job đổi một lô file rồi xếp lô kế.
        context.job(JobRegistration::new(
            scan::bulk::RESCAN_FILES,
            Arc::new(scan::bulk::RescanFiles { service: service.clone() }),
        ))?;
        // Giải mã ảnh có timeout riêng (`variants.rs`); job thêm thời gian đọc nội dung và ghi kết quả.
        context.job(
            JobRegistration::new(
                variants::MAKE_VARIANTS,
                Arc::new(variants::MakeVariants { service: service.clone() }),
            )
            .timeout(std::time::Duration::from_secs(600)),
        )?;
        context.job(JobRegistration::new(
            uploads::REMOVE_CONTENT,
            Arc::new(uploads::RemoveContent { service: service.clone() }),
        ))?;
        // Job dọn thùng rác của kernel: tìm file quá hạn rồi gọi `Purge` của service ở khách của từng file.
        context.job(trash.purge_job::<entity::FileRow>(
            PURGE_TRASH,
            PURGE_TRASH_REASON,
            service.clone(),
        ))?;
        // `Arc<FileService>` tự đổi thành `Arc<dyn Files>`: module khác chỉ thấy trait.
        context.provide::<dyn autoxide_kernel::unstable::imports::UploadedFiles>(Arc::new(
            import_source::ImportSource(service.clone()),
        ))?;
        // Cho `api::RecordFiles` module khác dựng từ context của nó (kiểu riêng tư, chỉ crate này gọi tên được).
        context.provide::<api::RunningFiles>(Arc::new(api::RunningFiles {
            outbox: service.outbox.clone(),
            evidence: service.clone(),
            module_files: service.clone(),
        }))?;
        context.provide::<dyn api::Attachments>(service.clone())?;
        context.provide::<dyn api::Files>(service)?;
        // Nơi lưu riêng của placement mở bằng cùng cài đặt.
        context.provide::<dyn autoxide_kernel::unstable::storage::StorageOpener>(Arc::new(
            store::Opener { ambient: config.s3_ambient.clone() },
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
        if let (Some(storage), Some(config)) = (&storage, &self.config) {
            let opener = store::Opener { ambient: config.s3_ambient.clone() };
            context.share_storage(storage.clone(), Some(Arc::new(opener)));
        }
        // Bảng của module tắt vẫn đi theo lượt tách / gộp: trạng thái ẩn, công khai vẫn phải đúng.
        context.relocation_check(Arc::new(relocation::FilesFollowRecords));
        context.personal_data(Arc::new(service::DormantPrivacy { storage: storage.clone() }))?;
        context.on_user_deleted(Arc::new(service::DormantPrivacy { storage }))
    }
}

#[cfg(test)]
mod agent_tests;

#[cfg(test)]
mod list_tests;

#[cfg(test)]
mod migration_tests;

#[cfg(test)]
mod quota_tests;

#[cfg(test)]
mod retention_tests;

#[cfg(test)]
mod step_up_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod testing {
    //! Đồ dùng chung cho test trong crate này.

    use std::sync::Arc;

    use autoxide_kernel::access::Principal;
    use autoxide_kernel::config::ConfigReader;
    use autoxide_kernel::database::Database;
    use autoxide_kernel::event::Outbox;
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::pagination::PageRequest;
    use autoxide_kernel::tenancy::TenantContext;
    use autoxide_kernel::unstable::config::{Config, ConfigSource};
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestDatabase;
    use uuid::Uuid;

    use crate::config::{Backend, Limits};
    use crate::service::FileService;
    use crate::store::ObjectStorage;

    /// Cửa sang khách khác của module trên database của test (một khách), chỉ nhận lý do module khai.
    pub fn tenants(database: &Database) -> autoxide_kernel::tenancy::TenantDirectory {
        use autoxide_kernel::module::Module as _;
        autoxide_testkit::tenant_directory(database, &crate::FilesModule::default().manifest())
    }

    /// Cửa sang khách khác của module trong app test (sổ nhiều khách của app).
    pub fn app_tenants(
        app: &autoxide_testkit::TestApp,
    ) -> autoxide_kernel::tenancy::TenantDirectory {
        use autoxide_kernel::module::Module as _;
        app.tenant_directory(&crate::FilesModule::default().manifest())
    }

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
        // Bảng của kernel (`kernel_secrets`: khoá gốc cũ để kiểm link cấp trước khi đổi khoá gốc).
        autoxide_kernel::unstable::module::Modules::new(Vec::new())
            .unwrap()
            .migrator()
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        Migrator::new(vec![ModuleMigrations::new("files", crate::migration::all())])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let outbox = Outbox::standalone("files", crate::events::all());
        let mut service = FileService::new(storage, outbox, limits);
        service.links.secrets = Some(Arc::new(autoxide_kernel::secret::SecretKey::new(
            database.clone(),
            Some(vec![7; 32]),
        )));
        (Arc::new(service), database)
    }

    /// Khách thứ hai trên cùng database (dòng của hai khách nằm chung bảng).
    pub fn other_tenant(database: &Database) -> TenantContext {
        TenantContext::new(
            autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            autoxide_kernel::unstable::tenancy::TenantStatus::Active,
            autoxide_kernel::unstable::tenancy::MAIN_PLACEMENT,
            database.clone(),
        )
    }

    pub fn no_limits() -> Limits {
        Limits { max_bytes: 1024 * 1024, allowed_types: None }
    }

    /// Phần `raw` của token trong link tải về máy chủ `url` (khách mặc định: không tiền tố).
    pub fn link_raw(url: &str) -> String {
        let token = url.split_once("?token=").map(|(_, token)| token).unwrap_or_default();
        autoxide_kernel::tenancy::split_link_token(token)
            .map(|(_, raw)| raw.to_owned())
            .unwrap_or_default()
    }

    /// Gửi một phần bằng link như endpoint: kiểm token, rồi nhận nội dung.
    pub async fn send_part(
        files: &FileService,
        tenant: &TenantContext,
        id: Uuid,
        number: u64,
        raw: &str,
        content: autoxide_kernel::stream::ByteStream,
    ) -> Result<crate::entity::PartRow, autoxide_kernel::error::Error> {
        let upload = files.linked_upload(tenant, id, number, raw).await?;
        files.receive_part(tenant, upload, number, content).await
    }

    /// Gửi `content` cho mọi phần của lượt `id` (đích lấy như client: `part_targets`): link về máy chủ thì gọi
    /// [`send_part`], link giả của `MemoryStorage` thì `put_presigned` (nơi lưu `memory`).
    pub async fn send_parts(
        files: &FileService,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        content: &[u8],
        memory: Option<&autoxide_testkit::MemoryStorage>,
    ) {
        let page = PageRequest::first(200, autoxide_kernel::pagination::Order::Asc);
        let parts = files.part_targets(tenant, principal, id, &page).await.unwrap();
        let mut start = 0usize;
        for part in parts.data {
            let size = usize::try_from(part.size).unwrap();
            let bytes = &content[start..start + size];
            start += size;
            match memory {
                Some(memory) => memory.put_presigned(&part.target.url, bytes.to_vec()),
                None => {
                    let raw = link_raw(&part.target.url);
                    let stream =
                        futures_util::stream::iter([Ok(bytes::Bytes::from(bytes.to_vec()))]);
                    send_part(files, tenant, id, part.number, &raw, Box::pin(stream))
                        .await
                        .unwrap();
                }
            }
        }
    }

    /// Tạo một file qua luồng chung (bắt đầu → gửi nội dung → hoàn tất) trên nơi lưu không cấp link (ổ đĩa).
    pub async fn upload(
        files: &FileService,
        tenant: &TenantContext,
        principal: &Principal,
        name: &str,
        content_type: &str,
        content: &[u8],
    ) -> crate::service::FileRecord {
        let input = crate::uploads::StartUpload {
            name: name.to_owned(),
            content_type: content_type.to_owned(),
            size: content.len() as u64,
            sha256: None,
        };
        let started = files.start_upload(tenant, principal, input).await.unwrap();
        let id = started.upload.id;
        send_parts(files, tenant, principal, id, content, None).await;
        let mut state = files.complete_upload(tenant, principal, id).await.unwrap();
        // Nhiều phần: việc hoàn tất là của job — test chạy nó ngay.
        if state.file.is_none() {
            files.finish(tenant, id, false).await.unwrap();
            state = files.upload_state(tenant, principal, id).await.unwrap();
        }
        state.file.unwrap()
    }

    /// Như [`upload`] qua REST của `app`: bắt đầu, PUT tới đích (link tương đối về chính app), hoàn tất. Trả trạng
    /// thái và thân JSON của lần hoàn tất, hay của bước đầu tiên hỏng.
    pub async fn upload_http(
        app: &autoxide_testkit::TestApp,
        token: &str,
        name: &str,
        content_type: &str,
        content: &[u8],
    ) -> (autoxide_testkit::http::StatusCode, serde_json::Value) {
        use autoxide_testkit::http::StatusCode;
        let start =
            serde_json::json!({"name": name, "content_type": content_type, "size": content.len()});
        let answer =
            app.post("/api/v1/files/uploads").token(token).json(start).send().await.unwrap();
        if answer.status_code() != StatusCode::CREATED {
            return (answer.status_code(), answer.json());
        }
        let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        let parts = app
            .get(&format!("/api/v1/files/uploads/{id}/parts?limit=200"))
            .token(token)
            .send()
            .await
            .unwrap();
        let mut start = 0usize;
        for part in parts.json()["data"].as_array().unwrap() {
            let size = usize::try_from(part["size"].as_u64().unwrap()).unwrap();
            let url = part["target"]["url"].as_str().unwrap();
            // Không token đăng nhập: link tự mang quyền.
            let sent =
                app.put(url).bytes(content[start..start + size].to_vec()).send().await.unwrap();
            start += size;
            if sent.status_code() != StatusCode::OK {
                return (sent.status_code(), sent.json());
            }
        }
        let path = format!("/api/v1/files/uploads/{id}/complete");
        let answer = app.post(&path).token(token).send().await.unwrap();
        (answer.status_code(), answer.json())
    }
}
