//! Service của `content`: MỌI logic nằm ở đây và trong bốn nhóm theo tính năng — `entries`
//! (soạn bài: nháp, revision, thân bài, slug, xin duyệt), `publishing` (đăng, hẹn giờ, xem
//! trước, đọc công khai, đường dẫn, chuyển hướng), `taxonomy` (danh mục, thẻ, tác giả),
//! `ai` (dịch, tìm theo ý nghĩa, SEO). Handler REST và tool MCP chỉ lấy dữ liệu vào rồi gọi service — cùng
//! kết quả, cùng permission (luật kiến trúc 8). Mỗi lệnh ghi đi cùng event trong CÙNG
//! transaction (luật kiến trúc 3).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::{Principal, PrincipalSnapshot};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Outbox;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::tenancy::{TenantContext, TenantSettings, parsed_setting};
use autoxide_kernel::unstable::access::{Authenticator, PermissionCatalog};
use autoxide_kernel::unstable::ai::{Embedder, TextModel};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_media::api::Media;
use autoxide_organizations::api::OrgDirectory;

use crate::config::{self, ContentConfig, Languages};

// Không giữ `Database`: mọi hàm chạm dữ liệu nhận `&TenantContext` và dùng database của khách
// (bước 33).
pub(crate) struct ContentService {
    /// Sổ database: job định kỳ tra ngữ cảnh từng khách; link xem trước tìm khách ghi trong token.
    pub(crate) databases: DatabaseRegistry,
    pub(crate) outbox: Outbox,
    pub(crate) jobs: JobQueue,
    pub(crate) media: Arc<dyn Media>,
    /// Mô hình AI của module `ai` (bản "đã tắt" khi chưa cấu hình): gợi ý SEO, dịch.
    pub(crate) ai: Arc<dyn TextModel>,
    /// Embedding của module `ai`: tìm theo ý nghĩa.
    pub(crate) embedder: Arc<dyn Embedder>,
    pub(crate) config: ContentConfig,
    /// Cấu hình theo khách của kernel (`content.locales`, `content.default_locale`).
    pub(crate) settings: Arc<dyn TenantSettings>,
    /// Vector và câu tìm giữ trong bộ nhớ của tiến trình (tìm theo ý nghĩa).
    pub(crate) search_cache: crate::ai::semantic::SearchCache,
    /// Bản dịch của chương trình: câu kết quả kiểm SEO theo `Accept-Language`.
    pub(crate) translations: autoxide_kernel::i18n::Translations,
    /// Cây tổ chức (module `organizations`): ngôn ngữ của từng website. `None` khi app
    /// không đăng ký `organizations` (test của riêng module): mọi website dùng ngôn ngữ của khách.
    pub(crate) orgs: Option<Arc<dyn OrgDirectory>>,
    /// Tính năng theo gói (bước 35): gợi ý AI cần `content.ai_suggestions`.
    pub(crate) entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    /// Sổ đối tượng của kernel: tên người sửa (`auth.user`) mà không phụ thuộc module `auth`.
    /// Rỗng (test dựng tay, app không có `auth`): không có tên.
    pub(crate) resources: autoxide_kernel::unstable::resource::ResourceDirectory,
    /// Trường tự định nghĩa của khách (bước 51 P19). Không có loại nào khai: không nhận trường nào.
    pub(crate) custom_fields: autoxide_kernel::unstable::custom_fields::CustomFields,
    /// Bộ dựng mẫu của kernel: điền biến của mẫu trang bắt buộc.
    pub(crate) templates: autoxide_kernel::unstable::template::TemplateEngine,
    /// Hồ sơ pháp lý (module `compliance`) làm biến của mẫu trang bắt buộc; `None` khi app không
    /// đăng ký `compliance` (test của riêng module): người gọi tự gửi mọi biến.
    pub(crate) legal: Option<Arc<dyn autoxide_compliance::api::LegalProfiles>>,
    /// Sổ khối của kernel (bước 67): kiểm thân `layout`, đọc dữ liệu khối khi đọc công khai.
    pub(crate) blocks: autoxide_kernel::unstable::blocks::Blocks,
    /// Khung website đã tính (`GET /public/site`), giữ trong bộ nhớ của tiến trình.
    pub(crate) site_cache: crate::site::SiteCache,
    /// Phần của module khác trong khung website (`api::SiteExtensions`).
    pub(crate) site_extensions: Arc<crate::site::ExtensionRegistry>,
    /// Sổ tool MCP của mọi module (kernel điền sau khi mọi module khởi động): bộ nháp chiến dịch đọc
    /// chương trình khuyến mại và tạo nháp `newsletter` qua tool, với quyền của người yêu cầu.
    pub(crate) tools: autoxide_kernel::unstable::automation::AutomationDirectory,
    /// Bộ xác thực (module `auth`): job AI chạy sau (dựng trang, bộ nháp chiến dịch, dịch) tra lại quyền HIỆN TẠI
    /// của người yêu cầu. `None` (app không có bộ xác thực): không ai đứng sau yêu cầu được xác nhận, job không
    /// chạy thay ai (`content.ai_requester_gone`).
    pub(crate) authenticator: Option<Arc<dyn Authenticator>>,
    /// Danh mục permission của app: giới hạn quyền hiện tại bởi bản chụp lúc yêu cầu.
    pub(crate) permissions: PermissionCatalog,
}

/// Tính năng theo gói (bước 35): gợi ý và bản nháp do AI soạn (SEO, dịch).
pub(crate) const AI_SUGGESTIONS: autoxide_kernel::unstable::entitlement::Feature =
    autoxide_kernel::unstable::entitlement::Feature::new(
        "content.ai_suggestions",
        "AI suggestions and drafts for content: SEO checks and translations.",
    );

/// Những gì service dùng từ module khác.
pub(crate) struct Dependencies {
    pub media: Arc<dyn Media>,
    pub ai: Arc<dyn TextModel>,
    pub embedder: Arc<dyn Embedder>,
    pub settings: Arc<dyn TenantSettings>,
}

/// Cài đặt ngôn ngữ của website, do module `organizations` khai.
const SITE_LANGUAGES: &str = "organizations.languages";

impl ContentService {
    pub(crate) fn new(
        databases: DatabaseRegistry,
        outbox: Outbox,
        jobs: JobQueue,
        dependencies: Dependencies,
        config: ContentConfig,
    ) -> Self {
        let Dependencies { media, ai, embedder, settings } = dependencies;
        let search_cache = crate::ai::semantic::SearchCache::default();
        ContentService {
            databases,
            outbox,
            jobs,
            media,
            ai,
            embedder,
            config,
            settings,
            search_cache,
            translations: Default::default(),
            orgs: None,
            entitlements: Default::default(),
            resources: Default::default(),
            custom_fields: Default::default(),
            templates: Default::default(),
            legal: None,
            blocks: Default::default(),
            site_cache: Default::default(),
            site_extensions: Default::default(),
            tools: Default::default(),
            authenticator: None,
            permissions: Default::default(),
        }
    }

    /// Bộ xác thực và danh mục permission cho job chạy thay người yêu cầu (xem [`acting_principal`](Self::acting_principal)).
    pub(crate) fn with_access(
        mut self,
        authenticator: Option<Arc<dyn Authenticator>>,
        permissions: PermissionCatalog,
    ) -> Self {
        self.authenticator = authenticator;
        self.permissions = permissions;
        self
    }

    /// Quyền để chạy việc người `snapshot` (bản chụp lúc yêu cầu, JSON) đã xin: quyền HIỆN TẠI của họ (lúc chạy,
    /// `Authenticator::acting_principal_of`), giới hạn bởi bản chụp — bị hạ quyền thì job theo quyền mới, quyền
    /// được nới sau đó không tới job. Việc vẫn chạy dưới đúng credential đã yêu cầu (API key, grant OAuth) và
    /// mang dạng "job" như bản chụp khôi phục (không phải phiên đăng nhập: việc cần người duyệt vẫn cần người).
    /// `Ok(None)`: không còn ai đứng sau yêu cầu — tài khoản đã xoá hay khoá, credential đã thu hồi, người vào
    /// khách bằng đường khác (lần cấp hỗ trợ, khách cha) không còn là thành viên lúc chạy, hay app không có bộ
    /// xác thực.
    pub(crate) async fn acting_principal(
        &self,
        tenant: &TenantContext,
        snapshot: &str,
    ) -> Result<Option<Principal>, Error> {
        self.bounded_principal(tenant, snapshot, false).await
    }

    /// Như [`acting_principal`](Self::acting_principal) cho việc người dùng đã HẸN GIỜ (lịch đăng): quyền thường trực
    /// của họ (`Authenticator::principal_of`), không xét khung giờ của membership lúc chạy — giờ chạy do chính họ chọn,
    /// khung giờ đã xét lúc đặt lịch. Vẫn giới hạn bởi bản chụp, vẫn đòi credential chưa thu hồi.
    pub(crate) async fn scheduled_principal(
        &self,
        tenant: &TenantContext,
        snapshot: &str,
    ) -> Result<Option<Principal>, Error> {
        self.bounded_principal(tenant, snapshot, true).await
    }

    // Phần chung của hai hàm trên; `standing`: quyền thường trực thay vì quyền lúc chạy.
    async fn bounded_principal(
        &self,
        tenant: &TenantContext,
        snapshot: &str,
        standing: bool,
    ) -> Result<Option<Principal>, Error> {
        let limit = serde_json::from_str::<PrincipalSnapshot>(snapshot)
            .map_err(|error| Error::internal(format!("stored principal: {error}")))?
            .restore();
        let Some(current) =
            self.requester(tenant, limit.user_id(), limit.credential_id(), standing).await?
        else {
            return Ok(None);
        };
        // `bounded_by` giữ cả rào nút và rào bản ghi của bản chụp.
        let mut bounded = current.bounded_by(tenant, &limit, &self.permissions).await?;
        if let Some(oauth) = limit.oauth() {
            bounded = bounded.with_oauth(autoxide_kernel::unstable::access::OAuthAccess::new(
                oauth.grant_id(),
                oauth.client_id().to_owned(),
                String::new(),
            ));
        } else if let Some(key) = limit.credential_id() {
            bounded = bounded.via_api_key(key);
        }
        // Việc do một lần chạy luật tự động xin: giữ dấu lần chạy đó (event của job mang nó, `automations` chặn luật tự
        // kích lại mình và đếm độ sâu chuỗi). Đường vào khác (hỗ trợ, uỷ quyền) không giữ: người lúc chạy là thành viên.
        if let autoxide_kernel::access::AccessPath::Automation(_) = limit.access() {
            bounded = bounded.with_access(limit.access());
        }
        // Chụp rồi khôi phục: thành người gọi "job" (không phiên, không địa chỉ, không xác nhận lại) như trước.
        Ok(Some(bounded.with_actor_kind(limit.actor_kind()).snapshot().restore()))
    }

    /// Quyền HIỆN TẠI của người dùng `user` của khách, khi họ còn đứng sau một yêu cầu gửi qua `credential`
    /// (API key / grant OAuth; `None`: phiên đăng nhập): credential chưa bị thu hồi và họ còn là người dùng
    /// hoạt động của khách lúc này. `None` khi không, hay khi app không có bộ xác thực. `standing`: quyền thường trực
    /// (`principal_of`, không xét khung giờ lúc chạy) thay vì quyền lúc chạy (`acting_principal_of`).
    pub(crate) async fn requester(
        &self,
        tenant: &TenantContext,
        user: uuid::Uuid,
        credential: Option<uuid::Uuid>,
        standing: bool,
    ) -> Result<Option<Principal>, Error> {
        let Some(authenticator) = &self.authenticator else { return Ok(None) };
        if let Some(credential) = credential
            && !authenticator.credential_active(tenant, credential).await?
        {
            return Ok(None);
        }
        let current = if standing {
            authenticator.principal_of(tenant, user).await?
        } else {
            authenticator.acting_principal_of(tenant, user).await?
        };
        // Bộ xác thực chỉ trả người của đúng khách này; kiểm lại cho chắc (không bao giờ chạy bằng quyền khách khác).
        Ok(current
            .filter(|current| current.user_id() == user && current.tenant_id() == tenant.id()))
    }

    pub(crate) fn with_tools(
        mut self,
        tools: autoxide_kernel::unstable::automation::AutomationDirectory,
    ) -> Self {
        self.tools = tools;
        self
    }

    pub(crate) fn with_templates(
        mut self,
        templates: autoxide_kernel::unstable::template::TemplateEngine,
        legal: Option<Arc<dyn autoxide_compliance::api::LegalProfiles>>,
    ) -> Self {
        self.templates = templates;
        self.legal = legal;
        self
    }

    pub(crate) fn with_blocks(mut self, blocks: autoxide_kernel::unstable::blocks::Blocks) -> Self {
        self.blocks = blocks;
        self
    }

    pub(crate) fn with_custom_fields(
        mut self,
        custom_fields: autoxide_kernel::unstable::custom_fields::CustomFields,
    ) -> Self {
        self.custom_fields = custom_fields;
        self
    }

    pub(crate) fn with_resources(
        mut self,
        resources: autoxide_kernel::unstable::resource::ResourceDirectory,
    ) -> Self {
        self.resources = resources;
        self
    }

    /// Tên hiển thị của người dùng `ids`, tra theo lô qua sổ đối tượng. Người đã bị xoá, hay
    /// chương trình không có module tài khoản: vắng trong kết quả.
    pub(crate) async fn user_names(
        &self,
        tenant: &TenantContext,
        ids: &[uuid::Uuid],
    ) -> Result<std::collections::HashMap<uuid::Uuid, String>, Error> {
        const USER_KIND: &str = "auth.user";
        if ids.is_empty() || !self.resources.knows(USER_KIND) {
            return Ok(Default::default());
        }
        let keys: Vec<String> = ids.iter().map(ToString::to_string).collect();
        let found = self.resources.resolve_many(tenant, USER_KIND, &keys, None).await?;
        Ok(found
            .into_iter()
            .filter_map(|(id, resource)| Some((id.parse().ok()?, resource.title)))
            .collect())
    }

    /// Dịch câu kết quả kiểm SEO bằng `translations`.
    /// Tính năng theo gói (bước 35).
    pub(crate) fn with_entitlements(
        mut self,
        entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    ) -> Self {
        self.entitlements = entitlements;
        self
    }

    pub(crate) fn with_orgs(mut self, orgs: Option<Arc<dyn OrgDirectory>>) -> Self {
        self.orgs = orgs;
        self
    }

    /// Ngôn ngữ website `site` đưa ra: cài đặt `organizations.languages` của nút website
    /// (kế thừa theo cây), chỉ giữ ngôn ngữ khách viết được, ngôn ngữ đầu là mặc định. Không đặt,
    /// hay website của cả khách: ngôn ngữ của khách.
    pub(crate) async fn site_languages(
        &self,
        tenant: &TenantContext,
        site: &autoxide_kernel::unstable::tenancy::Site,
    ) -> Result<Languages, Error> {
        let languages = self.languages(tenant).await?;
        let Some(orgs) = self.orgs.as_ref() else { return Ok(languages) };
        let setting = orgs.setting(tenant, site.org(), SITE_LANGUAGES).await?;
        let wanted: Vec<String> = setting
            .and_then(|setting| setting.value)
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let locales: Vec<String> =
            wanted.into_iter().filter(|locale| languages.locales.contains(locale)).collect();
        Ok(match locales.first().cloned() {
            Some(default) => Languages { locales, default },
            None => languages,
        })
    }

    pub(crate) fn with_translations(
        mut self,
        translations: autoxide_kernel::i18n::Translations,
    ) -> Self {
        self.translations = translations;
        self
    }

    /// Ngôn ngữ của khách `tenant`: cấu hình `content.locales` / `content.default_locale` của
    /// khách, thiếu thì `AUTOXIDE_CONTENT_LOCALES` / `AUTOXIDE_CONTENT_DEFAULT_LOCALE`. Đọc qua cache
    /// của kernel (không thêm truy vấn mỗi request).
    pub(crate) async fn languages(&self, tenant: &TenantContext) -> Result<Languages, Error> {
        let settings = self.settings.as_ref();
        let locales =
            parsed_setting(settings, tenant, &config::TENANT_LOCALES, config::tenant_locales)
                .await?;
        let default = parsed_setting(
            settings,
            tenant,
            &config::TENANT_DEFAULT_LOCALE,
            config::tenant_default_locale,
        )
        .await?;
        Ok(Languages::resolve(&self.config, locales, default))
    }

    /// Host được nhúng của khách `tenant`: cấu hình `content.embed_hosts`, thiếu thì
    /// `AUTOXIDE_CONTENT_EMBED_HOSTS`. Đọc qua cache của kernel.
    pub(crate) async fn embed_hosts(&self, tenant: &TenantContext) -> Result<Vec<String>, Error> {
        let own = parsed_setting(
            self.settings.as_ref(),
            tenant,
            &config::TENANT_EMBED_HOSTS,
            config::tenant_embed_hosts,
        )
        .await?;
        Ok(own.unwrap_or_else(|| self.config.embed_hosts.clone()))
    }

    /// `locale` đã chuẩn hoá nếu nằm trong `languages`; không thì thêm lỗi `field` (và trả ngôn
    /// ngữ mặc định để kiểm tiếp các ô khác). Không gửi: ngôn ngữ mặc định.
    pub(crate) fn check_locale(
        &self,
        languages: &Languages,
        raw: Option<&str>,
        field: &str,
        problems: &mut Vec<FieldError>,
    ) -> String {
        let Some(raw) = raw else {
            return languages.default.clone();
        };
        match crate::config::canonical_locale(raw.trim())
            .filter(|locale| languages.locales.contains(locale))
        {
            Some(locale) => locale,
            None => {
                problems.push(
                    FieldError::new(field, "locale_not_supported", "must be one of: {allowed}")
                        .with_param("allowed", languages.locales.join(", ")),
                );
                languages.default.clone()
            }
        }
    }
}

/// Lỗi kiểm dữ liệu với mã phù hợp: chỉ lỗi thân bài → `content.invalid_body`; chỉ ảnh
/// không có → `content.media_not_found`; chỉ ảnh không công khai → `content.media_not_public`;
/// lẫn nhiều loại → `validation_failed`. Mọi lỗi luôn nằm trong `errors`.
pub(crate) fn invalid(problems: Vec<FieldError>) -> Error {
    let all = |test: &dyn Fn(&FieldError) -> bool| problems.iter().all(test);
    // `ErrorKind` đứng ngay trước mã để `cargo xtask check` nhận ra đây là chỗ tạo lỗi.
    let (kind, code, message) = if all(&|p| p.code == "media_not_found") {
        (
            ErrorKind::Validation,
            "content.media_not_found",
            "A media item used by the entry does not exist (or is in the trash); see `errors`.",
        )
    } else if all(&|p| p.code == "media_not_public") {
        (
            ErrorKind::Validation,
            "content.media_not_public",
            "A media item used by the entry is not public, so readers could not see it. Make it public first; see `errors`.",
        )
    } else if all(&|p| p.field == "body" || p.field.starts_with("body.")) {
        (
            ErrorKind::Validation,
            "content.invalid_body",
            "The body is not valid; every problem is listed in `errors` with its place in the JSON.",
        )
    } else {
        return Error::validation(problems);
    };
    problems.into_iter().fold(Error::new(kind, code, message), Error::with_field)
}

/// Bây giờ, cắt tới micro giây để hai database trả cùng giá trị.
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

pub(crate) fn entry_not_found(id: uuid::Uuid) -> Error {
    Error::not_found("content.not_found", "No post or page has the id `{id}`.").with_param("id", id)
}

/// Kiểm độ dài chữ (sau khi bỏ khoảng trắng hai đầu); thêm lỗi `field` nếu dài quá.
pub(crate) fn check_length(
    field: &str,
    value: Option<&str>,
    max: usize,
    problems: &mut Vec<FieldError>,
) {
    if value.is_some_and(|value| value.trim().chars().count() > max) {
        problems.push(
            FieldError::new(field, "length", "must be at most {max} characters long")
                .with_param("max", max),
        );
    }
}

/// Kiểm một địa chỉ `http(s)` (rỗng thì được); thêm lỗi `field` nếu sai.
pub(crate) fn check_url(field: &str, value: Option<&str>, problems: &mut Vec<FieldError>) {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else { return };
    let lower = value.to_ascii_lowercase();
    let valid = (lower.starts_with("https://") || lower.starts_with("http://"))
        && value.len() <= 2048
        && !value.chars().any(|c| c.is_whitespace() || c.is_control());
    if !valid {
        problems.push(FieldError::new(
            field,
            "invalid",
            "must be an `https://` or `http://` address",
        ));
    }
}
