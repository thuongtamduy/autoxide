//! Service của `catalog`: MỌI logic nằm ở đây và ở các file con (`products`, `variants`,
//! `categories`, `pricing`, `snapshots`). Handler REST và tool MCP chỉ lấy dữ liệu vào, kiểm
//! permission, gọi service — nên hai đường cho cùng một kết quả (luật kiến trúc 8).
//!
//! Mọi hàm chạm database đi qua handle của khách (`tenant.db()`, lớp `db` của kernel): truy vấn tự lọc theo khách
//! (bước 33). Sản phẩm và bảng giá thuộc một nút của cây tổ chức (bước 34): đọc kiểm `require_at`, ghi
//! kiểm `require_write_at` TRONG transaction ghi; ngoài phạm vi báo như không có (404).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Principal, Scope};
use autoxide_kernel::db::Executor;
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Outbox;
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::unstable::entitlement::{EntitlementsHandle, Feature, Limit};

use crate::config::CatalogConfig;

/// Hạn mức số sản phẩm của một khách (bước 35). Sản phẩm lưu trữ vẫn tính (nó vẫn còn); xoá thì
/// trả lại.
pub(crate) const PRODUCTS_LIMIT: Limit =
    Limit::count("catalog.products", "Products a tenant can keep (archived ones included).");

/// Tính năng theo gói (bước 35).
pub(crate) const VARIANTS_FEATURE: Feature =
    Feature::new("catalog.variants", "Products with more than one variant (colour, size…).");
pub(crate) const PRICE_LISTS_FEATURE: Feature = Feature::new(
    "catalog.price_lists",
    "More than one price list: per store, per customer group, scheduled prices.",
);
pub(crate) const DIGITAL_FEATURE: Feature =
    Feature::new("catalog.digital", "Digital products delivered as download links.");
pub(crate) const BUNDLES_FEATURE: Feature =
    Feature::new("catalog.bundles", "Bundles that take stock from each component.");
pub(crate) const AI_FEATURE: Feature = Feature::new(
    "catalog.ai",
    "AI drafts of product descriptions and SEO texts (always saved as drafts).",
);

pub(crate) fn features() -> Vec<Feature> {
    vec![VARIANTS_FEATURE, PRICE_LISTS_FEATURE, DIGITAL_FEATURE, BUNDLES_FEATURE, AI_FEATURE]
}

/// Mọi việc của module. Không giữ database: database là của khách, đi theo `TenantContext` của
/// từng lời gọi.
pub(crate) struct CatalogService {
    pub(crate) outbox: Outbox,
    pub(crate) entitlements: EntitlementsHandle,
    /// `dyn Media` của module `media` khi đã cài: kiểm ảnh sản phẩm là media công khai.
    pub(crate) media: Option<Arc<dyn autoxide_media::api::Media>>,
    /// `dyn TaxEngine` của module `tax` khi đã cài: luật giá bán cho người tiêu dùng Việt Nam.
    pub(crate) tax: Option<Arc<dyn autoxide_tax::api::TaxEngine>>,
    pub(crate) config: CatalogConfig,
    /// Sổ database: database điều khiển (dữ liệu luật dùng chung) và ngữ cảnh khách cho job.
    pub(crate) databases: autoxide_kernel::unstable::tenancy::DatabaseRegistry,
    /// Bảng dùng chung mọi khách của module (`catalog_restriction_rules`).
    pub(crate) control: autoxide_kernel::db::ControlPlane,
    /// Hàng đợi job: ghi giá suy ra, ghi giá của lần đổi hàng loạt.
    pub(crate) jobs: autoxide_kernel::job::JobQueue,
    /// `dyn OrgDirectory` của `organizations` khi đã cài: đọc cài đặt kế thừa theo nút.
    pub(crate) organizations: Option<Arc<dyn autoxide_organizations::api::OrgDirectory>>,
    /// Nguồn giá sau giảm tự động, do `promotions` (đăng ký SAU `catalog`) công bố: kernel điền sau khi mọi module
    /// khởi động. `Later` giữ `Weak`, nên `promotions` giữ `catalog` mà không thành vòng tham chiếu.
    pub(crate) sale_prices: autoxide_kernel::module::Later<dyn crate::api::SalePriceSource>,
    /// Điều kiện mở bán do `marketplace` cắm vào (bước 46).
    pub(crate) listing_gate: std::sync::OnceLock<Arc<dyn crate::api::ListingGate>>,
    /// `dyn KycGate` của `compliance` khi đã cài (đăng ký trước `catalog`): người bán trên sàn phải định danh
    /// trước khi mở bán (LG-3).
    pub(crate) kyc: Option<Arc<dyn autoxide_compliance::api::KycGate>>,
    /// Sổ nguồn gợi ý tìm của mọi module (kernel), cho `GET /public/search/suggest`.
    pub(crate) suggestions: autoxide_kernel::unstable::suggest::SuggestSources,
    /// `dyn Embedder` của module `ai` khi đã cài: sản phẩm tương tự theo ý nghĩa.
    pub(crate) embedder: Option<Arc<dyn autoxide_kernel::unstable::ai::Embedder>>,
    /// `dyn Storage` của module `files` khi đã cài: file nhập / xuất CSV.
    pub(crate) storage: Option<Arc<dyn autoxide_kernel::unstable::storage::Storage>>,
    /// `dyn TextModel` của module `ai` khi đã cài: bản nháp mô tả và SEO.
    pub(crate) text_model: Option<Arc<dyn autoxide_kernel::unstable::ai::TextModel>>,
    /// `dyn Files` của module `files` khi đã cài: nhận file của hàng số người bán đã tải lên.
    pub(crate) files: Option<Arc<dyn autoxide_files::api::Files>>,
    /// Khoá ký của kernel: ký địa chỉ file của hàng số theo khách.
    pub(crate) secrets: Arc<autoxide_kernel::secret::SecretKey>,
    /// Cấu hình theo khách (`catalog.locales`); `None` khi kernel không công bố.
    pub(crate) settings: Option<Arc<dyn autoxide_kernel::tenancy::TenantSettings>>,
}

impl crate::api::CatalogExtensions for CatalogService {
    fn set_listing_gate(&self, gate: Arc<dyn crate::api::ListingGate>) -> bool {
        self.listing_gate.set(gate).is_ok()
    }
}

impl CatalogService {
    /// Bật tính năng `feature` của gói cho khách, hay lỗi `feature_not_enabled`.
    pub(crate) async fn require_feature(
        &self,
        tenant: &TenantContext,
        feature: &Feature,
    ) -> Result<(), Error> {
        self.entitlements.require_feature(tenant.id(), feature).await
    }

    /// Ngôn ngữ của khách `tenant`: cấu hình `catalog.locales`, thiếu thì `AUTOXIDE_CATALOG_LOCALES`. Đọc qua
    /// cache của kernel (không thêm truy vấn mỗi request).
    pub(crate) async fn locales(&self, tenant: &TenantContext) -> Result<Vec<String>, Error> {
        let own = match &self.settings {
            Some(settings) => {
                autoxide_kernel::tenancy::parsed_setting(
                    settings.as_ref(),
                    tenant,
                    &crate::config::TENANT_LOCALES,
                    crate::config::tenant_locales,
                )
                .await?
            }
            None => None,
        };
        Ok(own.unwrap_or_else(|| self.config.locales.clone()))
    }

    /// Ngôn ngữ đã chuẩn hoá nếu khách `tenant` dùng nó, hay `catalog.unsupported_locale`.
    pub(crate) async fn locale(
        &self,
        tenant: &TenantContext,
        locale: &str,
    ) -> Result<String, Error> {
        let locales = self.locales(tenant).await?;
        crate::config::canonical_locale(locale)
            .filter(|locale| locales.contains(locale))
            .ok_or_else(|| crate::errors::unsupported_locale(locale))
    }
}

/// Bây giờ, cắt tới micro giây: Postgres lưu tới micro giây, SQLite lưu nguyên. Cắt trước để hai
/// database trả về cùng một giá trị và so bằng nhau được.
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Cắt một thời điểm client gửi tới micro giây (như [`now`]).
pub(crate) fn micros(at: Timestamp) -> Timestamp {
    at.truncate_to(autoxide_kernel::time::TimeUnit::Microsecond)
}

/// Nút của bản ghi mới khi người tạo không nêu: gốc nếu họ có `permission` cho cả khách; nút
/// duy nhất nếu mọi grant ở một nút; nhiều nút thì phải chọn (`catalog.org_required`).
pub(crate) fn default_org(
    tenant: &TenantContext,
    principal: &Principal,
    permission: &autoxide_kernel::access::Permission,
) -> Result<OrgId, Error> {
    let grants = principal.grants(permission);
    if grants.is_empty() || grants.iter().any(|grant| grant.scope == Scope::Tenant) {
        return Ok(root_of(tenant.id()));
    }
    let first = grants[0].org;
    if grants.iter().all(|grant| grant.org == first) {
        return Ok(first);
    }
    Err(Error::new(
        ErrorKind::Validation,
        "catalog.org_required",
        "You work in several organization units: give `org_id`.",
    )
    .with_field(FieldError::new(
        "org_id",
        "required",
        "you work in several organization units: choose one",
    )))
}

/// Đích kiểm quyền của bản ghi thuộc nút `org` (không có người sở hữu riêng).
pub(crate) fn at(org: uuid::Uuid) -> OrgTarget {
    OrgTarget::new(OrgId::from_uuid(org), None)
}

/// Đọc bản ghi thuộc nút `org`: cần `permission` phủ nút; không phủ thì báo như không có.
pub(crate) async fn readable<D: Executor>(
    principal: &Principal,
    connection: &D,
    permission: &autoxide_kernel::access::Permission,
    org: uuid::Uuid,
    not_found: impl FnOnce() -> Error,
) -> Result<(), Error> {
    match principal.require_at(connection, permission, at(org)).await {
        Err(error) if error.code() == "org_out_of_scope" => Err(not_found()),
        other => other,
    }
}

/// Ghi bản ghi thuộc nút `org` trong transaction: không đọc được thì 404 (không lộ bản ghi tồn
/// tại), đọc được mà không ghi được thì 403; nút đang khoá → `org_frozen`.
pub(crate) async fn writable<D: Executor>(
    principal: &Principal,
    transaction: &D,
    read: &autoxide_kernel::access::Permission,
    write: &autoxide_kernel::access::Permission,
    org: uuid::Uuid,
    not_found: impl FnOnce() -> Error,
) -> Result<(), Error> {
    let target = at(org);
    if principal.require_at(transaction, read, target).await.is_err()
        && principal.require_at(transaction, write, target).await.is_err()
    {
        return Err(not_found());
    }
    principal.require_write_at(transaction, write, target).await
}

/// Lỗi vi phạm unique của lớp `db` (`db.unique_violation`): thông báo gốc của database (SQLite nêu tên cột, Postgres
/// nêu tên index) đọc từ `source` của lỗi; `None` khi là lỗi khác.
pub(crate) fn unique_message(error: &Error) -> Option<String> {
    autoxide_kernel::db::is_unique_violation(error)
        .then(|| std::error::Error::source(error).map(ToString::to_string).unwrap_or_default())
}

/// Gom lỗi trường: rỗng thì `Ok`.
pub(crate) fn fail_if_any(problems: Vec<FieldError>) -> Result<(), Error> {
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

/// Kiểm độ dài chuỗi theo ký tự (sau khi bỏ khoảng trắng hai đầu khi `trim`).
pub(crate) fn check_length(
    problems: &mut Vec<FieldError>,
    field: &str,
    value: &str,
    min: usize,
    max: usize,
) {
    let count = value.chars().count();
    if count < min || count > max {
        problems.push(
            FieldError::new(field, "length", "must be {min} to {max} characters long")
                .with_param("min", min)
                .with_param("max", max),
        );
    }
}

/// Ô JSON `{locale: chữ}` lưu trong cột `text`.
pub(crate) fn texts_json(texts: &std::collections::BTreeMap<String, String>) -> String {
    serde_json::to_string(texts).unwrap_or_else(|_| "{}".to_owned())
}

/// Đọc ô JSON `{locale: chữ}`; hỏng thì rỗng.
pub(crate) fn texts_of(raw: &str) -> std::collections::BTreeMap<String, String> {
    serde_json::from_str(raw).unwrap_or_default()
}

/// Chữ theo `locale`, không có thì theo `fallback`, không có nữa thì chữ đầu tiên.
pub(crate) fn pick_text(
    texts: &std::collections::BTreeMap<String, String>,
    locale: Option<&str>,
    fallback: &str,
) -> String {
    locale
        .and_then(|locale| texts.get(locale))
        .or_else(|| texts.get(fallback))
        .or_else(|| texts.values().next())
        .cloned()
        .unwrap_or_default()
}

/// Bộ đếm thật cho job đối soát hạn mức: số sản phẩm của khách (kể cả đã lưu trữ).
pub(crate) struct ProductCounter;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::UsageCounter for ProductCounter {
    async fn count(&self, tenant: &TenantContext) -> Result<i64, Error> {
        use autoxide_kernel::db::Queries as _;
        tenant.db().read().find::<crate::entity::product::ProductRow>().count().await
    }
}

/// Chạy `work` (mở transaction ghi của mình rồi commit) như `reference::submit_once` của kernel, trên handle `db` của
/// khách: chạy lại khi database báo xung đột tạm (như `write_with_retry`), và chạy lại MỘT lần khi bên kia vừa ghi
/// cùng `reference` (vi phạm unique, Postgres) để lần này thấy bản ghi của bên kia. `work` phải chịu được chạy lại.
pub(crate) async fn submit_once<T, F, Work>(
    db: &autoxide_kernel::db::TenantDb<'_>,
    mut work: F,
) -> Result<autoxide_kernel::unstable::reference::Submitted<T>, Error>
where
    F: FnMut() -> Work,
    Work: std::future::Future<
            Output = Result<autoxide_kernel::unstable::reference::Submitted<T>, Error>,
        >,
{
    let mut raced = false;
    loop {
        match db.write_with_retry(&mut work).await {
            Err(error) if !raced && autoxide_kernel::db::is_unique_violation(&error) => {
                raced = true
            }
            outcome => return outcome,
        }
    }
}
