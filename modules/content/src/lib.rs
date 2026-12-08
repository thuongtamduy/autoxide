//! Module `content`: bài viết và trang (có cấp cha con), bản nháp tách khỏi bản công khai,
//! lịch sử phiên bản, hẹn giờ, bản dịch, danh mục, thẻ, tác giả, chuyển hướng, dữ liệu
//! SEO, endpoint công khai cho website.
//!
//! Chỉ API: giao diện quản trị và website là repo riêng. Ảnh là ID của module
//! `media` (đăng ký SAU `media`, kiểm qua `autoxide_media::api::Media`). Hướng dẫn dùng:
//! `docs/CONTENT.md`.
//!
//! Theo khách (bước 33): mọi bảng mang `tenant_id`, mọi truy vấn lọc theo khách; endpoint công
//! khai trả site của khách theo tên miền / header; job định kỳ (dọn revision, lập index bù) chạy
//! một lần mỗi database rồi làm theo từng khách có dữ liệu ở đó.

mod ai;
pub mod api;
mod banners;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod blocks;
mod builder_tools;
mod client_config;
mod config;
mod cross_tenant;
mod entity;
mod entries;
mod events;
mod export;
mod find;
mod health;
mod http;
mod mcp;
mod migration;
mod not_found;
mod page_templates;
mod page_tools;
mod permissions;
mod privacy;
mod publishing;
mod relocation;
mod resource;
mod restriction;
mod sandbox;
mod service;
mod setup;
mod shared;
mod site;
mod suggest;
mod taxonomy;
mod templates;
mod theme;
mod tools;
mod types;
mod usages;
mod work;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::custom_fields::CustomFieldTarget;
use autoxide_kernel::unstable::resource::{ResourceChange, ResourceEvent};
use autoxide_kernel::unstable::texts::OverridableText;
use autoxide_media::api::Media;

use crate::ai::{semantic, translate};
use crate::config::ContentConfig;
use crate::entries::revisions;
use crate::publishing::schedules;
use crate::service::ContentService;

/// Module `content`, để binary đăng ký trong `crates/app/src/modules.rs` — SAU module `media`.
pub fn module() -> impl Module {
    ContentModule::default()
}

#[derive(Default)]
struct ContentModule {
    /// Có sau `configure`.
    config: Option<ContentConfig>,
    /// Có sau `start`: bản sao trang của sandbox (`promotable` trong manifest) cần service.
    service: Option<Arc<ContentService>>,
}

impl Module for ContentModule {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::unstable::module::navigation::{
            MobilePlacement, NavGroup, NavItem, Navigation,
        };
        let navigation = Navigation::default()
            .group(NavGroup::new("content", "Content", "file", 50))
            .item(
                NavItem::new("content.entries", "content", "Posts and pages", 10)
                    .permissions(&[crate::permissions::CONTENT_READ.permission()])
                    .counter("content.review")
                    .mobile(MobilePlacement::Primary, 30),
            )
            .item(
                NavItem::new("content.structure", "content", "Categories and redirects", 20)
                    .permissions(&[crate::permissions::CONTENT_READ.permission()]),
            );
        let day = std::time::Duration::from_secs(24 * 3600);
        // Trang trong sandbox (bước 38): bản sao cần service, nên chỉ khai sau `start`. Dựa vào việc kernel gọi
        // lại `manifest()` sau khi mọi module đã khởi động (`registry/sandbox.rs` đọc `promotable` lúc đó); trước
        // `start` danh sách rỗng.
        let promotable = self.service.clone().map_or_else(Vec::new, sandbox::promotable);
        Manifest::new(
            "content",
            "Posts and pages of a website in several languages: drafts, revisions, scheduling, \
             categories, tags, authors and redirects.",
        )
        // Module buộc phải có (`context.require::<…>()?` trong `start`); bật module này thì chúng được bật kèm
        // (bước 70 P1). Thứ dùng "nếu có" (`.ok()`) không khai ở đây.
        .depends_on(["ai", "media"])
        .navigation(navigation)
        // Tách / gộp khách (bước 38): chính sách ở `relocation.rs`.
        .relocation(relocation::relocation())
        .migrations(migration::all)
        // Các bảng đọc qua lớp `db` cho tìm chữ công khai (PT-15).
        .records([
            RecordInfo::of::<publishing::words::PublishedHit>(),
            RecordInfo::of::<publishing::words::IndexedWord>(),
            RecordInfo::of::<publishing::words::EntryTermLink>(),
            RecordInfo::of::<publishing::words::EntryAuthorLink>(),
            // Bảng đã chuyển sang lớp `db` (bước 71 G2).
            RecordInfo::of::<entity::entry::EntryRow>(),
            RecordInfo::of::<entity::published::PublishedRow>(),
            RecordInfo::of::<entity::revision::RevisionRow>(),
            RecordInfo::of::<entity::schedule::ScheduleRow>(),
            RecordInfo::of::<entity::term::TermRow>(),
            RecordInfo::of::<entity::term_translation::TermTranslationRow>(),
            RecordInfo::of::<entity::author::AuthorRow>(),
            RecordInfo::of::<entity::entry_term::EntryTermRow>(),
            RecordInfo::of::<entity::entry_author::EntryAuthorRow>(),
            RecordInfo::of::<entity::redirect::RedirectRow>(),
            RecordInfo::of::<entity::content_type::ContentTypeRow>(),
            RecordInfo::of::<entity::edit_lock::EditLockRow>(),
            RecordInfo::of::<entity::tree_lock::TreeLockRow>(),
            RecordInfo::of::<entity::translation_request::TranslationRequestRow>(),
            RecordInfo::of::<entity::banner::BannerRow>(),
            RecordInfo::of::<entity::placement::PlacementRow>(),
            RecordInfo::of::<entity::theme::ThemeRow>(),
            RecordInfo::of::<entity::theme_variant::ThemeVariantRow>(),
            RecordInfo::of::<entity::site_region::SiteRegionRow>(),
            RecordInfo::of::<entity::shared_section::SharedSectionRow>(),
            RecordInfo::of::<entity::page_template::PageTemplateRow>(),
            RecordInfo::of::<entity::not_found_path::NotFoundPathRow>(),
            RecordInfo::of::<entity::site_health::SiteHealthRow>(),
            RecordInfo::of::<entity::ai_turn::AiTurnRow>(),
            RecordInfo::of::<entity::campaign_draft::CampaignDraftRow>(),
            RecordInfo::of::<entity::embedding::EmbeddingRow>(),
            RecordInfo::of::<entity::embedding_state::EmbeddingStateRow>(),
        ])
        .tenant_settings([
            config::TENANT_LOCALES,
            config::TENANT_DEFAULT_LOCALE,
            config::TENANT_EMBED_HOSTS,
        ])
        .features([service::AI_SUGGESTIONS, types::CUSTOM_TYPES])
        .limits([types::CUSTOM_TYPES_LIMIT, crate::ai::campaign::AI_PAGE_GENERATIONS])
        .permissions(permissions::all())
        // Mọi lần chạm khách khác (lịch quét mọi khách, link xem trước, lệnh sinh dữ liệu đo): `cross_tenant.rs`.
        .cross_tenant(cross_tenant::all())
        .events(events::with_activity())
        // Bài lưu trữ: thôi nhận bình luận mới, bình luận cũ vẫn hiện. Bài xoá: ẩn luôn.
        .resource_events([
            ResourceEvent::new("content.entry_archived", resource::ENTRY, ResourceChange::Closed),
            ResourceEvent::new("content.entry_deleted", resource::ENTRY, ResourceChange::Removed),
        ])
        .schedules([
            Schedule::new(revisions::PRUNE, revisions::PRUNE, day),
            // Kiểm sức khoẻ mọi website mỗi ngày, xoá dòng đếm 404 cũ (bước 67).
            Schedule::new(not_found::SITE_HEALTH_DAILY, not_found::SITE_HEALTH_DAILY, day),
            // Lập index tìm kiếm cho mục còn thiếu (vừa bật embedding, đổi mô hình): mỗi giờ.
            Schedule::new(
                semantic::CATCH_UP,
                semantic::CATCH_UP,
                std::time::Duration::from_secs(3600),
            ),
        ])
        // Thuật ngữ khách đổi được (bước 51 P21): giao diện và website hiện tên loại mục theo khách.
        .overridable_texts([
            OverridableText::new("content.term.post", "Post"),
            OverridableText::new("content.term.page", "Page"),
        ])
        .translation("vi", include_str!("../locales/vi.json"))
        .unstable(|unstable| {
            unstable
                // Trường tự định nghĩa của khách trên bài viết / trang (bước 51 P19): nội bộ, hay công khai
                // (chép vào bản công khai lúc đăng, đọc công khai trả trường mức `public`).
                .custom_field_targets([
                    CustomFieldTarget::new(
                        resource::ENTRY,
                        permissions::CONTENT_READ.permission(),
                        permissions::CONTENT_WRITE.permission(),
                    )
                    .visibilities(&["internal", "public"]),
                    // Loại nội dung tự định nghĩa (bước 67): mỗi loại một bộ trường `content.type.<key>`.
                    CustomFieldTarget::new(
                        types::TARGET,
                        permissions::CONTENT_READ.permission(),
                        permissions::CONTENT_WRITE.permission(),
                    )
                    .visibilities(&["internal", "public"])
                    .with_subtypes(),
                ])
                .blocks(blocks::all())
                .promotable(promotable)
        })
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(ContentConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        use autoxide_kernel::setup::SetupStep;
        use autoxide_kernel::unstable::bulk::BulkAction;
        use autoxide_kernel::unstable::find::FinderSource;
        use autoxide_kernel::unstable::list_exports::ExportSource;
        use autoxide_kernel::unstable::resolve::CodeResolver;
        use autoxide_kernel::unstable::suggest::SuggestSource;
        use autoxide_kernel::unstable::summary::SummaryMetric;
        use autoxide_kernel::unstable::usages::ReferenceSource;
        use autoxide_kernel::unstable::work::WorkSource;

        let config = self
            .config
            .clone()
            .ok_or_else(|| Error::internal("module `content` started before it was configured"))?;
        let dependencies = crate::service::Dependencies {
            media: context.require::<dyn Media>()?,
            ai: context.require::<dyn autoxide_kernel::unstable::ai::TextModel>()?,
            embedder: context.require::<dyn autoxide_kernel::unstable::ai::Embedder>()?,
            settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?,
        };
        // Luật chéo lúc lưu: ngôn ngữ mặc định đã đặt phải thuộc danh sách ngôn ngữ.
        let server_locales = config.locales.clone();
        context.require::<autoxide_kernel::unstable::tenancy::SettingSystem>()?.rule(
            autoxide_kernel::unstable::tenancy::SettingRule::new(
                &[config::TENANT_LOCALES.name(), config::TENANT_DEFAULT_LOCALE.name()],
                move |view| config::locales_fit(view, &server_locales),
            ),
        )?;
        let client_section = client_config::section(&config)?;
        let authenticator =
            context.require::<dyn autoxide_kernel::unstable::access::Authenticator>().ok();
        if authenticator.is_none() {
            // Không im lặng: mọi việc AI sẽ thất bại `content.ai_requester_gone`.
            tracing::warn!(
                "module `content` started without an authenticator (register `auth` before it): AI jobs will not run"
            );
        }
        let service = Arc::new(
            ContentService::new(
                context.kernel()?,
                context.kernel()?,
                context.kernel()?,
                dependencies,
                config,
            )
            .with_translations(context.translations().clone())
            // Tuỳ chọn: app đăng ký `organizations` trước `content`; test riêng của module thì không.
            .with_orgs(context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok())
            .with_entitlements(context.kernel()?)
            .with_resources(context.kernel()?)
            .with_custom_fields(context.kernel()?)
            .with_blocks(context.kernel()?)
            .with_tools(context.kernel()?)
            // Job AI chạy theo quyền hiện tại của người yêu cầu (module `auth` đăng ký trước `content`). Không có bộ
            // xác thực thì job không chạy thay ai.
            .with_access(authenticator, context.permissions().clone())
            // Mẫu trang bắt buộc: biến từ hồ sơ pháp lý của `compliance` khi app có module đó.
            .with_templates(
                (*context.require::<autoxide_kernel::unstable::template::TemplateEngine>()?)
                    .clone(),
                context.require::<dyn autoxide_compliance::api::LegalProfiles>().ok(),
            ),
        );
        // Ngôn ngữ là cấu hình theo khách: request xác định được khách thì lấy của khách.
        if let Some(section) = client_section {
            context.client_config(
                section.per_tenant(Arc::new(client_config::TenantLanguages(service.clone()))),
            )?;
        }
        context.contribute::<dyn autoxide_kernel::privacy::PersonalData>(service.clone())?;
        context.contribute::<dyn WorkSource>(Arc::new(work::Review))?;
        context.contribute::<dyn SummaryMetric>(Arc::new(work::Review))?;
        // Kiểm tra sức khoẻ website (bước 67): phát hiện của lần kiểm gần nhất.
        context.contribute::<dyn WorkSource>(Arc::new(health::Health))?;
        context.contribute::<dyn FinderSource>(Arc::new(find::Entries))?;
        // Gợi ý tìm của website: bài viết và trang đang công khai.
        context.contribute::<dyn SuggestSource>(Arc::new(suggest::Entries(service.clone())))?;
        context.contribute::<dyn CodeResolver>(Arc::new(find::BySlug))?;
        context.contribute::<dyn SetupStep>(Arc::new(setup::FirstPage))?;
        // Nhãn nội bộ (bước 51 P20): gắn / gỡ cần quyền sửa bài.
        context.taggable(resource::ENTRY, permissions::CONTENT_WRITE.permission())?;
        context.contribute::<dyn ExportSource>(Arc::new(export::Entries(service.clone())))?;
        context.contribute::<dyn BulkAction>(Arc::new(export::Archive(service.clone())))?;
        context.resource_type(resource::ENTRY, Arc::new(resource::EntryResolver))?;
        context.contribute::<dyn ReferenceSource>(Arc::new(usages::Entries))?;
        context.resource_type(resource::TERM, Arc::new(resource::TermResolver(service.clone())))?;
        // Bộ vị trí banner chuẩn cho khách mới (bước 55).
        context.contribute::<dyn autoxide_kernel::tenancy::TenantSeed>(banners::presets::seed())?;
        // Trang trong sandbox (bước 38): sao từ khách thật, đẩy về thành bản nháp.
        context.contribute::<dyn autoxide_kernel::unstable::tenancy::sandbox::SandboxCopy>(
            Arc::new(sandbox::Pages { service: service.clone() }),
        )?;
        // Ảnh chụp bản đã đăng cho module khác (bước 37 C1).
        context.provide::<dyn api::PublishedEntries>(service.clone())?;
        // Dữ liệu khối vùng banner của trang dựng từ khối (bước 67).
        context.block_data(
            blocks::PLACEMENT.name,
            Arc::new(blocks::data::ContentBlocks(service.clone())),
        )?;
        // Danh sách mục của loại nội dung tự định nghĩa.
        context.block_data(
            blocks::TYPE_LIST.name,
            Arc::new(blocks::data::ContentBlocks(service.clone())),
        )?;
        context.usage_counter(&types::CUSTOM_TYPES_LIMIT, Arc::new(types::TypeCounter))?;
        // Phần của module khác trong khung website (`GET /public/site`, bước 67).
        context.provide::<dyn api::SiteExtensions>(service.site_extensions.clone())?;

        // Bài bị hạ khuyến mãi gỡ banner; tài khoản bị xoá: gỡ hồ sơ tác giả, bỏ liên kết, huỷ lịch (`privacy.rs`).
        for subscription in banners::promotions::subscriptions(&service) {
            context.subscribe(subscription)?;
        }
        context.subscribe(Subscription::new(
            autoxide_kernel::privacy::USER_DELETED,
            service.clone(),
        ))?;
        // Vụ việc của `compliance` ẩn / hiện lại mục (`restriction.rs`).
        context.subscribe(Subscription::new(
            autoxide_kernel::unstable::moderation::TARGET_RESTRICTED,
            Arc::new(restriction::Listener),
        ))?;
        context.subscribe(Subscription::new(
            autoxide_kernel::unstable::moderation::TARGET_RESTORED,
            Arc::new(restriction::Listener),
        ))?;

        let jobs = [
            JobRegistration::new(schedules::RUN, Arc::new(schedules::Runner(service.clone()))),
            JobRegistration::new(revisions::PRUNE, Arc::new(revisions::Prune(service.clone()))),
            JobRegistration::new(
                translate::TRANSLATE,
                Arc::new(translate::Translator(service.clone())),
            )
            .timeout(privacy::AI_JOB_LIMIT),
            JobRegistration::new(
                crate::ai::pages::AI_PAGE,
                Arc::new(crate::ai::pages::AiPages(service.clone())),
            )
            .timeout(privacy::AI_JOB_LIMIT),
            JobRegistration::new(
                crate::ai::campaign::CAMPAIGN_DRAFTS,
                Arc::new(crate::ai::campaign::CampaignDrafts(service.clone())),
            )
            .timeout(privacy::AI_JOB_LIMIT),
            JobRegistration::new(
                not_found::SITE_HEALTH_DAILY,
                Arc::new(not_found::DailyHealth(service.clone())),
            ),
            JobRegistration::new(semantic::INDEX, Arc::new(semantic::Indexer(service.clone()))),
            JobRegistration::new(semantic::CATCH_UP, Arc::new(semantic::CatchUp(service.clone()))),
            // Lượt xoá lần hai sau khi xoá tài khoản (`privacy.rs`).
            JobRegistration::new(
                privacy::FORGET_AGAIN,
                Arc::new(privacy::ForgetAgainRunner(service.clone())),
            ),
        ];
        for job in jobs {
            context.job(job)?;
        }
        // Lệnh sinh dữ liệu đo (bước 39 B1): chỉ có khi bật cargo feature `bench-seed`.
        #[cfg(feature = "bench-seed")]
        context.task(bench_seed::task(service.clone()))?;
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        for resource in mcp::resources() {
            context.mcp_resource(resource)?;
        }
        for prompt in mcp::prompts() {
            context.prompt(prompt)?;
        }
        self.service = Some(service);
        Ok(())
    }

    // Chế độ nghỉ (bước 70 P9): module tắt vẫn xuất hồ sơ tác giả / mục của người dùng và gỡ liên kết
    // khi tài khoản bị xoá — cùng hàm với lúc bật, không cần service (xem `privacy.rs`).
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.personal_data(Arc::new(privacy::DormantPrivacy))?;
        context.on_user_deleted(Arc::new(privacy::DormantPrivacy))
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! Đồ dùng chung cho test trong crate này.

    use autoxide_kernel::unstable::tenancy::TenantDirectory;

    use std::sync::Arc;

    use autoxide_kernel::access::Principal;
    use autoxide_kernel::config::ConfigReader;
    use autoxide_kernel::database::Database;
    use autoxide_kernel::unstable::config::{Config, ConfigSource};

    use autoxide_kernel::event::Outbox;
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;

    use autoxide_testkit::TestDatabase;
    use uuid::Uuid;

    use crate::config::ContentConfig;
    use crate::service::ContentService;

    /// Thư viện media giả dùng chung; dựng bằng `FakeMedia::new().tagging_locale()` (`alt` theo
    /// ngôn ngữ là `[<ngôn ngữ>]`).
    pub use autoxide_media::api::testing::FakeMedia;

    /// Manifest thật của module: sổ khách và ngữ cảnh job của test chỉ nhận lý do xuyên khách nó khai.
    pub fn manifest() -> autoxide_kernel::module::Manifest {
        use autoxide_kernel::module::Module as _;
        super::ContentModule::default().manifest()
    }

    pub fn config(pairs: &[(&str, &str)]) -> ContentConfig {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let config = ContentConfig::read(&mut reader);
        reader.finish(config).unwrap().0
    }

    /// Service trên database (đã migrate) của test; AI và embedding tắt.
    pub async fn service(
        test: &TestDatabase,
        config: ContentConfig,
    ) -> (Arc<ContentService>, Arc<FakeMedia>, Database) {
        let ai = Arc::new(autoxide_testkit::ai::FakeTextModel::disabled());
        let embedder = Arc::new(autoxide_testkit::ai::FakeEmbedder::disabled());
        service_with(test, config, ai, embedder).await
    }

    /// Như [`service`], với mô hình AI và embedding cho trước.
    pub async fn service_with(
        test: &TestDatabase,
        config: ContentConfig,
        ai: Arc<dyn autoxide_kernel::unstable::ai::TextModel>,
        embedder: Arc<dyn autoxide_kernel::unstable::ai::Embedder>,
    ) -> (Arc<ContentService>, Arc<FakeMedia>, Database) {
        build(test, config, ai, embedder, None).await
    }

    /// Như [`service_with`], tra khách qua sổ và đọc cấu hình theo khách của `app` (một `TestApp`
    /// nhiều khách): cấu hình đặt qua REST của `app` có hiệu lực ở service này.
    pub async fn service_in(
        test: &TestDatabase,
        config: ContentConfig,
        ai: Arc<dyn autoxide_kernel::unstable::ai::TextModel>,
        embedder: Arc<dyn autoxide_kernel::unstable::ai::Embedder>,
        app: &autoxide_testkit::TestApp,
    ) -> (Arc<ContentService>, Arc<FakeMedia>, Database) {
        let settings = app.api::<dyn autoxide_kernel::tenancy::TenantSettings>().unwrap();
        build(test, config, ai, embedder, Some((app.tenant_directory(&manifest()), settings))).await
    }

    async fn build(
        test: &TestDatabase,
        config: ContentConfig,
        ai: Arc<dyn autoxide_kernel::unstable::ai::TextModel>,
        embedder: Arc<dyn autoxide_kernel::unstable::ai::Embedder>,
        tenancy: Option<(TenantDirectory, Arc<dyn autoxide_kernel::tenancy::TenantSettings>)>,
    ) -> (Arc<ContentService>, Arc<FakeMedia>, Database) {
        let (tenants, settings) = tenancy.unzip();
        let settings =
            settings.unwrap_or_else(|| Arc::new(autoxide_testkit::FakeTenantSettings::default()));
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
        Migrator::new(vec![ModuleMigrations::new("content", crate::migration::all())])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        let media = Arc::new(FakeMedia::new().tagging_locale());
        let dependencies =
            crate::service::Dependencies { media: media.clone(), ai, embedder, settings };
        let service = ContentService::new(
            tenants.unwrap_or_else(|| autoxide_testkit::tenant_directory(&database, &manifest())),
            Outbox::standalone("content", crate::events::all()),
            autoxide_kernel::job::JobQueue::new("content"),
            dependencies,
            config,
        )
        .with_access(Some(directory().authenticator()), Default::default());
        (Arc::new(service), media, database)
    }

    /// Danh bạ người dùng giả của test mức service: job chạy thay người yêu cầu tra họ ở đây. Người dựng bằng
    /// [`user`] / [`editor`] có sẵn (ID ngẫu nhiên nên các test chạy song song không đụng nhau); test xoá, hạ quyền
    /// hay thu hồi key qua đây (khoá là ID người dùng).
    pub fn directory() -> &'static autoxide_testkit::FakeUsers {
        static USERS: std::sync::LazyLock<autoxide_testkit::FakeUsers> =
            std::sync::LazyLock::new(Default::default);
        &USERS
    }

    /// Người có các permission `permissions` (`content.` thêm sẵn), đã có trong [`directory`].
    pub fn user(permissions: &[&str]) -> Principal {
        let principal =
            Principal::new(Uuid::now_v7(), permissions.iter().map(|p| format!("content.{p}")));
        directory().set(&principal.user_id().to_string(), principal.clone());
        principal
    }

    pub fn editor() -> Principal {
        user(&["read", "write", "publish", "delete", "manage"])
    }
}
