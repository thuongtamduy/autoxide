//! Sản phẩm: tạo (kèm biến thể đầu tiên), đọc, sửa, xoá / lưu trữ, chuyển trạng thái, nội dung
//! theo ngôn ngữ, danh mục và ảnh của sản phẩm.

use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::search;
use uuid::Uuid;

use crate::api::{ProductKind, ProductStatus};
use crate::entity::changed_fields;
use crate::entity::media_alt::MediaAltRow;
use crate::entity::product::ProductRow;
use crate::entity::product_category::ProductCategoryRow;
use crate::entity::product_media::ProductMediaRow;
use crate::entity::translation::TranslationRow;
use crate::entity::variant::VariantRow;
use crate::errors;
use crate::events;
use crate::permissions::{PRODUCTS_PUBLISH, PRODUCTS_READ, PRODUCTS_WRITE};
use crate::service::{
    CatalogService, PRODUCTS_LIMIT, check_length, default_org, fail_if_any, now, readable, writable,
};
use crate::variants::{NewVariant, VariantChecked};
use autoxide_kernel::event::Change;

/// Số ký tự tối đa của tên sản phẩm, mô tả ngắn, mô tả.
pub(crate) const NAME_MAX: usize = 200;
pub(crate) const SHORT_DESCRIPTION_MAX: usize = 1_000;
pub(crate) const DESCRIPTION_MAX: usize = 50_000;

/// Nội dung theo một ngôn ngữ.
#[derive(Debug, Clone, Default)]
pub(crate) struct TextInput {
    pub name: String,
    /// Trống: sinh từ tên (`autoxide_kernel::unstable::slug`).
    pub slug: Option<String>,
    pub short_description: String,
    /// Chữ thuần, xuống dòng là đoạn; giao diện hiển thị Markdown tối giản (không lưu HTML).
    pub description: String,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    /// Slug sinh từ tên (người dùng không gửi): trùng thì thêm hậu tố `-2`, `-3`… thay vì báo lỗi.
    pub slug_generated: bool,
}

/// Sản phẩm mới, kèm biến thể đầu tiên.
#[derive(Debug, Clone)]
pub(crate) struct NewProduct {
    pub org_id: Option<Uuid>,
    pub kind: ProductKind,
    pub tax_category: String,
    pub locale: String,
    pub text: TextInput,
    pub warranty_months: Option<i32>,
    pub lot_tracked: bool,
    pub serial_tracked: bool,
    pub category_ids: Vec<Uuid>,
    pub variant: NewVariant,
}

/// Thay đổi cho sản phẩm; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProductChanges {
    pub tax_category: Option<String>,
    /// `Some(None)` bỏ bảo hành.
    pub warranty_months: Option<Option<i32>>,
    pub lot_tracked: Option<bool>,
    pub serial_tracked: Option<bool>,
    pub default_locale: Option<String>,
}

/// Bộ lọc danh sách quản trị.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProductFilter {
    pub status: Option<ProductStatus>,
    pub kind: Option<ProductKind>,
    pub org_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    pub readiness: Option<String>,
    /// Tìm trong tên, SKU, mô tả ngắn (có dấu hay không đều được).
    pub q: Option<String>,
}

/// Một sản phẩm đầy đủ.
#[derive(Debug, Clone)]
pub(crate) struct ProductDetail {
    pub product: ProductRow,
    pub translations: Vec<TranslationRow>,
    pub options: Vec<crate::variants::OptionDetail>,
    pub variants: Vec<VariantRow>,
    pub category_ids: Vec<Uuid>,
    pub media: Vec<ProductMediaRow>,
    /// `alt` theo ngôn ngữ của ảnh.
    pub media_alts: Vec<MediaAltRow>,
    /// Đoạn đầu của đường dẫn công khai (`AUTOXIDE_CATALOG_PRODUCT_PATH_PREFIX`).
    pub path_prefix: String,
}

/// Một dòng của danh sách: sản phẩm và nội dung bằng ngôn ngữ mặc định của nó.
#[derive(Debug, Clone)]
pub(crate) struct ProductSummary {
    pub product: ProductRow,
    pub text: Option<TranslationRow>,
    pub variant_count: u64,
}

pub(crate) fn kind_str(kind: ProductKind) -> &'static str {
    match kind {
        ProductKind::Physical => "physical",
        ProductKind::Digital => "digital",
        ProductKind::Service => "service",
        ProductKind::Bundle => "bundle",
    }
}

pub(crate) fn parse_kind(raw: &str) -> ProductKind {
    match raw {
        "digital" => ProductKind::Digital,
        "service" => ProductKind::Service,
        "bundle" => ProductKind::Bundle,
        _ => ProductKind::Physical,
    }
}

pub(crate) fn status_str(status: ProductStatus) -> &'static str {
    match status {
        ProductStatus::Draft => "draft",
        ProductStatus::Active => "active",
        ProductStatus::Inactive => "inactive",
        ProductStatus::Archived => "archived",
    }
}

pub(crate) fn parse_status(raw: &str) -> ProductStatus {
    match raw {
        "active" => ProductStatus::Active,
        "inactive" => ProductStatus::Inactive,
        "archived" => ProductStatus::Archived,
        _ => ProductStatus::Draft,
    }
}

/// Ai đổi trạng thái sản phẩm (`write_status`).
#[derive(Clone, Copy)]
enum StatusBy<'a> {
    /// Người (hay API key): `write_status` kiểm `catalog.products.publish` trên nút của sản phẩm (không giả định họ
    /// đã có); chuyển trạng thái theo [`transition_allowed`].
    Person(&'a Principal),
    /// Việc nền của chính `catalog` (dừng hàng của người bán không còn định danh, LG-3b): không kiểm permission,
    /// chỉ đổi hàng đang `active` sang `inactive`; hàng ở trạng thái khác thì bỏ qua (không lỗi), ghi event với
    /// `Actor::system()`.
    System,
}

/// Chuyển trạng thái được phép: nháp → đang bán / lưu trữ; đang bán ↔ ngừng bán; mọi trạng
/// thái → lưu trữ; lưu trữ → nháp (mở lại để sửa rồi bán lại).
fn transition_allowed(from: ProductStatus, to: ProductStatus) -> bool {
    use ProductStatus::{Active, Archived, Draft, Inactive};
    matches!(
        (from, to),
        (Draft, Active)
            | (Draft, Archived)
            | (Active, Inactive)
            | (Active, Archived)
            | (Inactive, Active)
            | (Inactive, Archived)
            | (Archived, Draft)
    )
}

/// Hàng vật lý cần giao và có tồn kho; hàng số, dịch vụ không; combo không tự có tồn (trừ thành
/// phần).
pub(crate) fn tracks_inventory(kind: ProductKind) -> bool {
    kind == ProductKind::Physical
}

/// Mã nhóm thuế dạng `vat.standard`: chữ thường, số, `.`, `_`, 1–64 ký tự.
pub(crate) fn tax_category_valid(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_')
}

fn check_tax_category(problems: &mut Vec<FieldError>, code: &str) {
    if !tax_category_valid(code) {
        problems.push(FieldError::new(
            "tax_category",
            "format",
            "must be a tax category code such as `vat.standard`",
        ));
    }
}

fn check_warranty(problems: &mut Vec<FieldError>, months: Option<i32>) {
    if months.is_some_and(|months| !(1..=600).contains(&months)) {
        problems.push(FieldError::new("warranty_months", "range", "must be 1 to 600 months"));
    }
}

/// Kiểm nội dung theo ngôn ngữ, trả nội dung đã chuẩn hoá (slug sinh khi trống).
pub(crate) fn check_text(
    problems: &mut Vec<FieldError>,
    text: &TextInput,
    product_id: Uuid,
) -> TextInput {
    let name = text.name.trim().to_owned();
    check_length(problems, "name", &name, 1, NAME_MAX);
    check_length(problems, "short_description", &text.short_description, 0, SHORT_DESCRIPTION_MAX);
    check_length(problems, "description", &text.description, 0, DESCRIPTION_MAX);
    if let Some(title) = &text.meta_title {
        check_length(problems, "meta_title", title, 0, 200);
    }
    if let Some(description) = &text.meta_description {
        check_length(problems, "meta_description", description, 0, 500);
    }
    let given = text.slug.as_deref().map(str::trim).filter(|slug| !slug.is_empty());
    let slug = match given {
        Some(slug) => {
            if !autoxide_kernel::unstable::slug::is_valid(slug) {
                problems.push(FieldError::new(
                    "slug",
                    "format",
                    "must be lower-case letters, digits and single `-` between them",
                ));
            }
            slug.to_owned()
        }
        None => autoxide_kernel::unstable::slug::from_title(&name, product_id),
    };
    TextInput {
        name,
        slug: Some(slug),
        short_description: text.short_description.clone(),
        description: text.description.clone(),
        meta_title: text.meta_title.clone().filter(|value| !value.trim().is_empty()),
        meta_description: text.meta_description.clone().filter(|value| !value.trim().is_empty()),
        slug_generated: given.is_none(),
    }
}

/// Slug còn trống trong ngôn ngữ `locale` của khách: `base`, hay `base-2`, `base-3`… (bỏ qua
/// chính sản phẩm `product_id`). Hỏi từng nhóm ứng viên bằng `slug IN (…)` — dùng unique index trên cả hai database
/// (PT-16; `LIKE 'base-%'` quét cả bảng trên Postgres). `connection` phải là transaction ghi (khoá theo tên).
pub(crate) async fn free_slug(
    transaction: &TenantTx,
    tenant: &TenantContext,
    locale: &str,
    base: &str,
    product_id: Uuid,
) -> Result<String, Error> {
    // Hai request cùng sinh slug từ một gốc trong một ngôn ngữ chọn lần lượt (Postgres: khoá theo tên tới hết
    // transaction; SQLite: transaction ghi đã giữ cả database) — không cùng chọn một slug rồi một bên vấp unique index
    // (transaction Postgres hỏng thì không thử lại được trong nó).
    transaction
        .lock_key(&format!("catalog.slug:{}:{locale}:{base}", tenant.id().as_uuid()))
        .await?;
    for window in 0.. {
        let wanted = autoxide_kernel::unstable::slug::candidates(base, window);
        let taken: Vec<String> = transaction
            .find::<TranslationRow>()
            .filter(TranslationRow::LOCALE.eq(locale.to_owned()))
            .filter(TranslationRow::PRODUCT_ID.ne(product_id))
            .filter(TranslationRow::SLUG.is_in(wanted.iter().cloned()))
            .select((TranslationRow::SLUG,))
            .all()
            .await?
            .into_iter()
            .map(|(slug,)| slug)
            .collect();
        if let Some(free) = wanted.into_iter().find(|slug| !taken.contains(slug)) {
            return Ok(free);
        }
    }
    Err(errors::slug_taken(base))
}

/// Dòng nội dung theo ngôn ngữ, kèm khoá tìm (`search_key`, `name_key`).
pub(crate) fn translation_row(
    tenant: &TenantContext,
    product_id: Uuid,
    locale: &str,
    text: &TextInput,
    skus: &[String],
) -> TranslationRow {
    let haystack = format!("{} {} {}", text.name, skus.join(" "), text.short_description);
    TranslationRow {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        product_id,
        locale: locale.to_owned(),
        name: text.name.clone(),
        slug: text.slug.clone().unwrap_or_default(),
        short_description: text.short_description.clone(),
        description: text.description.clone(),
        meta_title: text.meta_title.clone(),
        meta_description: text.meta_description.clone(),
        search_key: search::fold(&haystack),
        name_key: search::exact_key(&text.name).chars().take(NAME_MAX).collect(),
        updated_at: now(),
    }
}

pub(crate) fn slug_conflict(error: Error, slug: &str) -> Error {
    if autoxide_kernel::db::is_unique_violation(&error) { errors::slug_taken(slug) } else { error }
}

/// Những gì audit cần biết về một sản phẩm.
pub(crate) fn snapshot(product: &ProductRow) -> events::ProductSnapshot {
    events::ProductSnapshot {
        id: product.id,
        org_id: product.org_id,
        kind: product.kind.clone(),
        status: product.status.clone(),
        tax_category: product.tax_category.clone(),
        warranty_months: product.warranty_months,
        readiness: product.readiness.clone(),
        default_locale: product.default_locale.clone(),
        updated_at: product.updated_at,
    }
}

fn reference(id: Uuid) -> String {
    format!("catalog.product:{id}")
}

impl CatalogService {
    /// Tạo sản phẩm (trạng thái nháp) kèm biến thể đầu tiên. Giữ chỗ hạn mức `catalog.products`
    /// trước transaction, xác nhận khi xong, trả lại khi lỗi.
    pub(crate) async fn create_product(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewProduct,
    ) -> Result<ProductDetail, Error> {
        let id = Uuid::now_v7();
        let locale = self.locale(tenant, &input.locale).await?;
        let mut problems = Vec::new();
        check_tax_category(&mut problems, &input.tax_category);
        check_warranty(&mut problems, input.warranty_months);
        let text = check_text(&mut problems, &input.text, id);
        let variant = crate::variants::check_variant(&mut problems, &input.variant, input.kind);
        fail_if_any(problems)?;
        let org = match input.org_id {
            Some(org) => OrgId::from_uuid(org),
            None => default_org(tenant, principal, &PRODUCTS_WRITE)?,
        };
        // Kiểm quyền ở nút trước: người không có quyền nhận `permission_denied`, không dò được hồ sơ thuế của nút.
        principal
            .require_at(&tenant.db().read(), &PRODUCTS_WRITE, crate::service::at(org.as_uuid()))
            .await?;
        // Mã nhóm thuế phải có trong engine thuế ngay lúc tạo, không đợi tới lúc mở bán.
        self.check_tax_category_known(tenant, org, &input.tax_category).await?;
        let key = reference(id);
        self.entitlements.reserve(tenant.id(), &PRODUCTS_LIMIT, 1, &key).await?;
        let created =
            self.insert_product(tenant, principal, id, org, &locale, &input, &text, variant).await;
        match &created {
            Ok(_) => self.entitlements.confirm(tenant.id(), &PRODUCTS_LIMIT, &key).await?,
            Err(_) => self.entitlements.release(tenant.id(), &PRODUCTS_LIMIT, &key).await?,
        }
        created
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_product(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        org: OrgId,
        locale: &str,
        input: &NewProduct,
        text: &TextInput,
        variant: VariantChecked,
    ) -> Result<ProductDetail, Error> {
        let actor = Actor::from(principal);
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(&transaction, &PRODUCTS_WRITE, crate::service::at(org.as_uuid()))
            .await?;
        let categories = self.existing_categories(&transaction, &input.category_ids).await?;
        let row = ProductRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org.as_uuid(),
            kind: kind_str(input.kind).to_owned(),
            status: "draft".to_owned(),
            tax_category: input.tax_category.clone(),
            primary_category_id: categories.first().copied(),
            track_inventory: tracks_inventory(input.kind),
            allow_backorder: variant.sale_mode == "backorder",
            lot_tracked: input.lot_tracked,
            serial_tracked: input.serial_tracked,
            warranty_months: input.warranty_months,
            readiness: "ready".to_owned(),
            default_locale: locale.to_owned(),
            ai_assisted: false,
            created_by: actor.user_id,
            created_at: now,
            updated_at: now,
            activated_at: None,
            ever_active: false,
        };
        transaction.insert(row.clone()).exec().await?;
        let mut text = text.clone();
        if text.slug_generated {
            let base = text.slug.clone().unwrap_or_default();
            text.slug = Some(free_slug(&transaction, tenant, locale, &base, id).await?);
        }
        let slug = text.slug.clone().unwrap_or_default();
        let text_row =
            translation_row(tenant, id, locale, &text, std::slice::from_ref(&variant.sku));
        transaction.insert(text_row).exec().await.map_err(|error| slug_conflict(error, &slug))?;
        let first = crate::variants::insert_variant(&transaction, tenant, id, &variant, 0).await?;
        for category in &categories {
            let link = ProductCategoryRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                product_id: id,
                category_id: *category,
            };
            transaction.insert(link).exec().await?;
        }
        self.refresh_readiness(&transaction, tenant, &[id]).await?;
        let event = events::ProductCreated(Change::created(snapshot(&row)));
        self.outbox
            .record(&transaction, tenant, actor, events::product_subject(id), &event)
            .await?;
        let event =
            events::VariantCreated(Change::created(crate::variants::snapshot(&first, row.org_id)));
        self.outbox
            .record(&transaction, tenant, actor, events::product_subject(id), &event)
            .await?;
        self.queue_products(&transaction, tenant, vec![id]).await?;
        transaction.commit().await?;
        tracing::info!(product_id = %id, "catalog product created");
        self.get_row(tenant, id).await
    }

    /// Một trang sản phẩm trong phạm vi `catalog.products.read`, mới tạo trước (mặc định).
    pub(crate) async fn list_products(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &ProductFilter,
        page: &PageRequest,
    ) -> Result<Page<ProductSummary>, Error> {
        let db = tenant.db();
        let read = db.read();
        let mut condition =
            principal.scope(&PRODUCTS_READ, ProductRow::ORG_ID, None::<Col<ProductRow, Uuid>>)?;
        if let Some(status) = filter.status {
            condition = condition.with(ProductRow::STATUS.eq(status_str(status).to_owned()));
        }
        if let Some(kind) = filter.kind {
            condition = condition.with(ProductRow::KIND.eq(kind_str(kind).to_owned()));
        }
        if let Some(org) = filter.org_id {
            condition = condition.with(ProductRow::ORG_ID.eq(org));
        }
        if let Some(readiness) = &filter.readiness {
            condition = condition.with(ProductRow::READINESS.eq(readiness.clone()));
        }
        if let Some(category) = filter.category_id {
            // Danh mục và mọi danh mục con của nó.
            let below = self.descendants(&read, category).await?;
            let linked = read
                .sub(ProductCategoryRow::PRODUCT_ID)
                .filter(ProductCategoryRow::CATEGORY_ID.is_in(below));
            condition = condition.with(ProductRow::ID.in_sub(linked));
        }
        if let Some(q) = filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            let matching = read
                .sub(TranslationRow::PRODUCT_ID)
                .filter(TranslationRow::SEARCH_KEY.contains(&search::fold(q)));
            condition = condition.with(ProductRow::ID.in_sub(matching));
        }
        let page = read.find::<ProductRow>().filter(condition).page(ProductRow::ID, page).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|row| row.id).collect();
        let texts = read
            .find::<TranslationRow>()
            .filter(TranslationRow::PRODUCT_ID.is_in(ids.clone()))
            .all()
            .await?;
        let variants =
            read.find::<VariantRow>().filter(VariantRow::PRODUCT_ID.is_in(ids)).all().await?;
        let mut counts: HashMap<Uuid, u64> = HashMap::new();
        for row in &variants {
            *counts.entry(row.product_id).or_default() += 1;
        }
        Ok(page.map(|product| {
            let text = texts
                .iter()
                .find(|text| text.product_id == product.id && text.locale == product.default_locale)
                .or_else(|| texts.iter().find(|text| text.product_id == product.id))
                .cloned();
            let variant_count = counts.get(&product.id).copied().unwrap_or_default();
            ProductSummary { product, text, variant_count }
        }))
    }

    /// Sản phẩm `id` đầy đủ. Ngoài phạm vi đọc báo như không có.
    pub(crate) async fn get_product(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ProductDetail, Error> {
        let db = tenant.db();
        let read = db.read();
        let row = read
            .find::<ProductRow>()
            .filter(ProductRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::product_not_found(id))?;
        readable(principal, &read, &PRODUCTS_READ, row.org_id, || errors::product_not_found(id))
            .await?;
        self.detail(tenant, row).await
    }

    /// Sản phẩm `id` đầy đủ, không kiểm quyền (dùng ngay sau khi chính service đã ghi).
    pub(crate) async fn get_row(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<ProductDetail, Error> {
        // `read_latest`: thấy ngay thứ chính service vừa ghi (không qua bản sao đọc), không lấy quyền ghi.
        let row = tenant
            .db()
            .read_latest()
            .find::<ProductRow>()
            .filter(ProductRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::product_not_found(id))?;
        self.detail_latest(tenant, row).await
    }

    /// Đọc đủ phần của sản phẩm `row` (nội dung, tuỳ chọn, biến thể, danh mục, ảnh) bằng `read()`: dùng cho
    /// đường chỉ đọc (bản sao đọc trễ một chút thì chấp nhận được). Gọi ngay sau lệnh ghi thì dùng
    /// [`detail_latest`](Self::detail_latest).
    pub(crate) async fn detail(
        &self,
        tenant: &TenantContext,
        row: ProductRow,
    ) -> Result<ProductDetail, Error> {
        self.detail_on(&tenant.db().read(), row).await
    }

    /// Như [`detail`](Self::detail) nhưng đọc bản commit mới nhất (`read_latest()`): gọi ngay sau lệnh ghi, bản
    /// sao đọc có thể chưa thấy bản dịch, biến thể, danh mục hay ảnh vừa ghi. Không chiếm khoá ghi.
    pub(crate) async fn detail_latest(
        &self,
        tenant: &TenantContext,
        row: ProductRow,
    ) -> Result<ProductDetail, Error> {
        self.detail_on(&tenant.db().read_latest(), row).await
    }

    async fn detail_on(
        &self,
        read: &impl autoxide_kernel::db::Handle<Access = autoxide_kernel::db::InTenant>,
        row: ProductRow,
    ) -> Result<ProductDetail, Error> {
        let id = row.id;
        let translations = read
            .find::<TranslationRow>()
            .filter(TranslationRow::PRODUCT_ID.eq(id))
            .order_asc(TranslationRow::LOCALE)
            .all()
            .await?;
        let variants = read
            .find::<VariantRow>()
            .filter(VariantRow::PRODUCT_ID.eq(id))
            .order_asc(VariantRow::POSITION)
            .order_asc(VariantRow::ID)
            .all()
            .await?;
        let category_ids = read
            .find::<ProductCategoryRow>()
            .filter(ProductCategoryRow::PRODUCT_ID.eq(id))
            .order_asc(ProductCategoryRow::ID)
            .select((ProductCategoryRow::CATEGORY_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        let media = read
            .find::<ProductMediaRow>()
            .filter(ProductMediaRow::PRODUCT_ID.eq(id))
            .order_asc(ProductMediaRow::POSITION)
            .all()
            .await?;
        let options = crate::variants::options_of(read, id).await?;
        let media_alts = read
            .find::<MediaAltRow>()
            .filter(MediaAltRow::PRODUCT_ID.eq(id))
            .order_asc(MediaAltRow::MEDIA_ID)
            .order_asc(MediaAltRow::LOCALE)
            .all()
            .await?;
        Ok(ProductDetail {
            product: row,
            translations,
            options,
            variants,
            category_ids,
            media,
            media_alts,
            path_prefix: self.config.product_path_prefix.clone(),
        })
    }

    /// Đọc sản phẩm `id` trong transaction ghi và kiểm quyền ghi `permission` của người gọi.
    pub(crate) async fn product_for_write(
        &self,
        transaction: &TenantTx,
        principal: &Principal,
        id: Uuid,
        permission: &autoxide_kernel::access::Permission,
    ) -> Result<ProductRow, Error> {
        // Khoá dòng sản phẩm tới hết transaction ghi: mọi lệnh sửa sản phẩm, biến thể, giấy
        // tờ đi qua đây nên nối đuôi nhau trên Postgres — mở bán (kiểm giấy tờ bắt buộc) không chen
        // giữa lúc giấy tờ đang bị xoá, hai lần sửa không cùng xuất phát từ bản cũ rồi phát event
        // trùng.
        let row = lock_product(transaction, id).await?;
        writable(principal, transaction, &PRODUCTS_READ, permission, row.org_id, || {
            errors::product_not_found(id)
        })
        .await?;
        Ok(row)
    }

    /// Ghi `updated_at` mới (phiên bản) của sản phẩm và event `catalog.product_updated`.
    pub(crate) async fn touch(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        before: &ProductRow,
        expected: Option<Timestamp>,
    ) -> Result<ProductRow, Error> {
        self.save_product(transaction, tenant, actor, before, before.clone(), expected).await
    }

    /// Ghi `after` (sản phẩm `before` đã đổi; dòng đã khoá bằng [`product_for_write`](Self::product_for_write)) với
    /// `updated_at` mới, kèm event và job dựng lại storefront. `expected`: phiên bản người gọi đã đọc — khác thì 412.
    pub(crate) async fn save_product(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        before: &ProductRow,
        mut after: ProductRow,
        expected: Option<Timestamp>,
    ) -> Result<ProductRow, Error> {
        after.updated_at = now();
        // `readiness` là cột dẫn xuất: `refresh_readiness` có thể vừa ghi giá trị mới trong cùng transaction (sau khi
        // người gọi đọc `before`), và dừng bán hàng không còn đạt. Lấy giá trị đang có để event và dòng trả về mang
        // đúng nó; trạng thái chỉ lấy khi người gọi không tự đổi trạng thái.
        let current = transaction
            .find::<ProductRow>()
            .filter(ProductRow::ID.eq(after.id))
            .select((ProductRow::READINESS, ProductRow::STATUS))
            .all()
            .await?;
        if let Some((readiness, status)) = current.into_iter().next() {
            after.readiness = readiness;
            if after.status == before.status {
                after.status = status;
            }
        }
        write_product(transaction, before, &after, expected).await?;
        let event = events::ProductUpdated(Change::updated(snapshot(before), snapshot(&after)));
        self.outbox
            .record(transaction, tenant, actor, events::product_subject(after.id), &event)
            .await?;
        self.queue_products(transaction, tenant, vec![after.id]).await?;
        Ok(after)
    }

    /// Sửa thông tin chung của sản phẩm.
    pub(crate) async fn update_product(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: ProductChanges,
        expected: Option<Timestamp>,
    ) -> Result<ProductDetail, Error> {
        let mut problems = Vec::new();
        if let Some(code) = &changes.tax_category {
            check_tax_category(&mut problems, code);
        }
        if let Some(months) = changes.warranty_months {
            check_warranty(&mut problems, months);
        }
        let default_locale = match &changes.default_locale {
            Some(locale) => Some(self.locale(tenant, locale).await?),
            None => None,
        };
        fail_if_any(problems)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let before = self.product_for_write(&transaction, principal, id, &PRODUCTS_WRITE).await?;
        let mut row = before.clone();
        if let Some(code) = changes.tax_category {
            self.check_tax_category_known(tenant, OrgId::from_uuid(before.org_id), &code).await?;
            row.tax_category = code;
        }
        if let Some(months) = changes.warranty_months {
            row.warranty_months = months;
        }
        if let Some(value) = changes.lot_tracked {
            row.lot_tracked = value;
        }
        if let Some(value) = changes.serial_tracked {
            row.serial_tracked = value;
        }
        if let Some(locale) = default_locale {
            // Ngôn ngữ mặc định phải đã có nội dung.
            let has = transaction
                .find::<TranslationRow>()
                .filter(TranslationRow::PRODUCT_ID.eq(id))
                .filter(TranslationRow::LOCALE.eq(locale.clone()))
                .exists()
                .await?;
            if !has {
                return Err(Error::validation(vec![FieldError::new(
                    "default_locale",
                    "missing_translation",
                    "add the texts in this language first",
                )]));
            }
            row.default_locale = locale;
        }
        let after = self.save_product(&transaction, tenant, actor, &before, row, expected).await?;
        transaction.commit().await?;
        self.detail_latest(tenant, after).await
    }

    /// Xoá sản phẩm chưa từng bán (kèm mọi phần của nó); đã từng bán thì
    /// `catalog.product_not_deletable` — hãy lưu trữ. Trả lại hạn mức.
    pub(crate) async fn delete_product(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let row = self.product_for_write(&transaction, principal, id, &PRODUCTS_WRITE).await?;
        if row.ever_active {
            return Err(errors::product_not_deletable());
        }
        crate::variants::delete_product_parts(&transaction, id).await?;
        let deleted =
            transaction.delete::<ProductRow>().filter(ProductRow::ID.eq(id)).exec().await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Err(errors::product_not_found(id));
        }
        let event = events::ProductDeleted(Change::deleted(snapshot(&row)));
        self.outbox
            .record(&transaction, tenant, actor, events::product_subject(id), &event)
            .await?;
        self.queue_products(&transaction, tenant, vec![id]).await?;
        transaction.commit().await?;
        self.entitlements.release(tenant.id(), &PRODUCTS_LIMIT, &reference(id)).await?;
        Ok(())
    }

    /// Chuyển trạng thái bán của sản phẩm. Mở bán kiểm: có nhóm thuế, có nội dung, có biến thể
    /// đang bật, `readiness = ready`.
    /// Hỏi điều kiện mở bán đã cắm (nếu có); từ chối → 422 với mã của module cắm vào. Trên sàn, hỏi thêm
    /// định danh người bán ([`Self::check_seller_identity`]).
    async fn check_listing_gate(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        // Mô hình kinh doanh đọc trước (cài đặt có bộ nhớ đệm): khách không phải sàn và không có điều kiện
        // mở bán cắm vào thì không đọc sản phẩm.
        let marketplace = self.is_marketplace(tenant).await?;
        let gate = self.listing_gate.get()?;
        if !marketplace && gate.is_none() {
            return Ok(());
        }
        let detail = self.get_product(tenant, principal, id).await?;
        let owner = OrgId::from_uuid(detail.product.org_id);
        if marketplace {
            self.check_seller_identity(tenant, owner).await?;
        }
        let Some(gate) = gate else { return Ok(()) };
        let candidate = crate::api::ListingCandidate::new(
            id,
            owner,
            detail.category_ids.clone(),
            parse_kind(&detail.product.kind),
        );
        match gate.can_publish(tenant, &candidate).await? {
            crate::api::ListingDecision::Allow => Ok(()),
            crate::api::ListingDecision::Deny { code, message } => {
                Err(errors::listing_denied(&code, &message))
            }
        }
    }

    /// Khách là sàn (`kernel.business_model = marketplace`)?
    pub(crate) async fn is_marketplace(&self, tenant: &TenantContext) -> Result<bool, Error> {
        let Some(settings) = &self.settings else { return Ok(false) };
        let model =
            settings.get(tenant, &autoxide_kernel::unstable::tenancy::BUSINESS_MODEL).await?;
        Ok(model.is_some_and(|value| value.as_str().trim() == "marketplace"))
    }

    /// Sàn: sản phẩm của người bán (nút không phải gốc của khách) chỉ mở bán khi người bán đã định danh —
    /// Luật TMĐT 122/2025/QH15, NĐ 248/2026/NĐ-CP Điều 18 (chủ nền tảng trung gian xác thực danh tính người
    /// bán; áp dụng 01/01/2027, cần đối chiếu văn bản gốc). Có cần hay không do quy tắc
    /// `kyc.required_activities` của `compliance` (dữ liệu có ngày hiệu lực) quyết; thiếu thì
    /// `compliance.kyc_required` (403).
    ///
    /// Người bán là nút sở hữu hay một nút tổ tiên của nó dưới gốc (sàn → người bán → kho / cửa
    /// hàng): một nút trong chuỗi đã định danh là đủ. Không có `KycGate` (module `compliance` bị tắt, vd
    /// `AUTOXIDE_MODULES=official,-compliance`): không kiểm được nên từ chối
    /// (`catalog.seller_verification_unavailable`) — hướng an toàn theo luật số hai.
    pub(crate) async fn check_seller_identity(
        &self,
        tenant: &TenantContext,
        org: OrgId,
    ) -> Result<(), Error> {
        let root = autoxide_kernel::tenancy::root_of(tenant.id());
        if org == root {
            return Ok(());
        }
        let Some(kyc) = &self.kyc else {
            return Err(errors::seller_verification_unavailable());
        };
        // Chuỗi nút của kernel (nút, rồi các nút trên nó, gốc cuối) đọc qua `Site` — lớp có lọc theo khách. Lỗi
        // (database, nút không có trong cây) trả ra cho người gọi: không đọc được chuỗi thì không biết người bán
        // nào đã định danh, không được đoán.
        let chain =
            autoxide_kernel::unstable::tenancy::Site::of(tenant, org).await?.lineage().to_vec();
        let mut refused = None;
        for node in chain.into_iter().filter(|node| *node != root) {
            let seller = autoxide_compliance::api::Subject::Org(node);
            let sell = autoxide_compliance::api::Activity::Sell;
            match kyc.require_verified(tenant.id(), seller, sell).await {
                Ok(()) => return Ok(()),
                // Lỗi của nút gần nhất (chính nút sở hữu) là lỗi báo cho người gọi.
                Err(error) if error.code() == "compliance.kyc_required" => {
                    refused.get_or_insert(error);
                }
                Err(error) => return Err(error),
            }
        }
        refused.map_or(Ok(()), Err)
    }

    pub(crate) async fn set_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        to: ProductStatus,
        expected: Option<Timestamp>,
    ) -> Result<ProductDetail, Error> {
        if to == ProductStatus::Active {
            // Điều kiện mở bán của module khác (bước 46) — có thể đọc database của nó, nên hỏi
            // TRƯỚC transaction ghi. Đọc qua kiểm quyền đọc để người ngoài phạm vi không biết lý do.
            self.check_listing_gate(tenant, principal, id).await?;
        }
        let (row, _) =
            self.write_status(tenant, StatusBy::Person(principal), id, to, expected).await?;
        self.detail_latest(tenant, row).await
    }

    /// Hệ thống dừng bán sản phẩm `id` (người bán trên sàn không còn định danh, LG-3b): chỉ khi nó còn `active`;
    /// `true` khi đã đổi. Gọi lại vô hại.
    pub(crate) async fn pause_as_system(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<bool, Error> {
        let (_, changed) =
            self.write_status(tenant, StatusBy::System, id, ProductStatus::Inactive, None).await?;
        Ok(changed)
    }

    /// Đổi trạng thái trong một transaction ghi, kèm event; trả (dòng sau, có đổi không).
    async fn write_status(
        &self,
        tenant: &TenantContext,
        by: StatusBy<'_>,
        id: Uuid,
        to: ProductStatus,
        expected: Option<Timestamp>,
    ) -> Result<(ProductRow, bool), Error> {
        let actor = match by {
            StatusBy::Person(principal) => Actor::from(principal),
            StatusBy::System => Actor::system(),
        };
        let transaction = tenant.db().begin_write().await?;
        let before = match by {
            StatusBy::Person(principal) => {
                self.product_for_write(&transaction, principal, id, &PRODUCTS_PUBLISH).await?
            }
            StatusBy::System => lock_product(&transaction, id).await?,
        };
        let from = parse_status(&before.status);
        // Hệ thống chỉ dừng hàng đang bán; người khác vừa đổi (hay event đến lại) thì thôi.
        let system_skips = matches!(by, StatusBy::System) && from != ProductStatus::Active;
        if from == to || system_skips {
            transaction.rollback().await?;
            return Ok((before, false));
        }
        if !transition_allowed(from, to) {
            return Err(errors::invalid_status_transition(status_str(from), status_str(to)));
        }
        if to == ProductStatus::Active {
            self.check_sellable(&transaction, tenant, &before).await?;
        }
        let mut after = before.clone();
        after.status = status_str(to).to_owned();
        if to == ProductStatus::Active {
            after.ever_active = true;
            if before.activated_at.is_none() {
                after.activated_at = Some(now());
            }
        }
        after.updated_at = now();
        write_product(&transaction, &before, &after, expected).await?;
        let change = || Change::updated(snapshot(&before), snapshot(&after));
        let subject = events::product_subject(id);
        let event = events::ProductStatusChanged(change());
        self.outbox.record(&transaction, tenant, actor, subject.clone(), &event).await?;
        if to == ProductStatus::Archived {
            let event = events::ProductArchived(change());
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        }
        self.queue_products(&transaction, tenant, vec![id]).await?;
        transaction.commit().await?;
        tracing::info!(product_id = %id, status = status_str(to), "catalog product status changed");
        Ok((after, true))
    }

    /// Điều kiện mở bán; lỗi đầu tiên gặp được trả về.
    async fn check_sellable(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        product: &ProductRow,
    ) -> Result<(), Error> {
        let mut problems = Vec::new();
        if product.tax_category.is_empty() {
            problems.push(FieldError::new("tax_category", "required", "set a tax category"));
        }
        let texts = connection
            .find::<TranslationRow>()
            .filter(TranslationRow::PRODUCT_ID.eq(product.id))
            .exists()
            .await?;
        if !texts {
            problems.push(FieldError::new("translations", "required", "add a name"));
        }
        let active = connection
            .find::<VariantRow>()
            .filter(VariantRow::PRODUCT_ID.eq(product.id))
            .filter(VariantRow::ACTIVE.eq(true))
            .exists()
            .await?;
        if !active {
            problems.push(FieldError::new("variants", "required", "turn on at least one variant"));
        }
        fail_if_any(problems)?;
        if parse_kind(&product.kind) == ProductKind::Digital {
            crate::digital::require_assets(connection, product.id).await?;
        }
        self.check_tax_category_known(
            tenant,
            OrgId::from_uuid(product.org_id),
            &product.tax_category,
        )
        .await?;
        // Tính lại tại chỗ (không tin cột dẫn xuất): báo đúng thuộc tính / giấy tờ còn thiếu.
        self.readiness_of(connection, product).await?.require()
    }

    /// Nhóm thuế của sản phẩm phải có trong engine thuế (bước 36) ở vùng thuế của nút bán. Chưa
    /// cài `tax` hay nút chưa có hồ sơ thuế thì không kiểm được — bỏ qua.
    async fn check_tax_category_known(
        &self,
        tenant: &TenantContext,
        org: OrgId,
        category: &str,
    ) -> Result<(), Error> {
        use autoxide_tax::api::{PriceMode, TaxQuoteRequest, TaxableLine};
        let Some(tax) = &self.tax else { return Ok(()) };
        let Some(profile) = tax.profile(tenant, org).await? else { return Ok(()) };
        let currency = autoxide_kernel::money::Currency::VND;
        let line = TaxableLine::new(
            "catalog-check",
            category,
            autoxide_kernel::money::Money::zero(currency),
        );
        let request = TaxQuoteRequest::new(
            profile.jurisdiction,
            Timestamp::now().date_utc(),
            org,
            PriceMode::Inclusive,
            currency,
            vec![line],
        );
        match tax.quote(tenant, request).await {
            Err(error) if error.code() == "tax.category_unknown" => Err(Error::new(
                autoxide_kernel::error::ErrorKind::Validation,
                "catalog.tax_category_unknown",
                "The tax category `{code}` is not in the tax engine.",
            )
            .with_param("code", category)),
            // Thiếu thuế suất hay lỗi khác của engine không chặn việc mở bán ở đây: chứng từ sẽ
            // báo khi tính thuế thật.
            _ => Ok(()),
        }
    }
}

/// Dòng sản phẩm `id`, khoá tới hết transaction ghi (Postgres `FOR UPDATE`; SQLite đã giữ quyền ghi cả database).
pub(crate) async fn lock_product(transaction: &TenantTx, id: Uuid) -> Result<ProductRow, Error> {
    transaction
        .find::<ProductRow>()
        .filter(ProductRow::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| errors::product_not_found(id))
}

/// Ghi các cột của `after` khác `before` cùng `updated_at` (dòng đã khoá trong `transaction`); `expected`: chỉ ghi khi
/// `updated_at` còn là giá trị đó. Không dòng nào đổi → 412 `precondition_failed`.
async fn write_product(
    transaction: &TenantTx,
    before: &ProductRow,
    after: &ProductRow,
    expected: Option<Timestamp>,
) -> Result<(), Error> {
    // `updated_at` luôn ghi (kể cả khi trùng giá trị cũ): câu `UPDATE` luôn có ít nhất một cột.
    let stamped = transaction.update::<ProductRow>().set(ProductRow::UPDATED_AT, after.updated_at);
    let mut update = changed_fields!(stamped, before, after, ProductRow {
        org_id => ORG_ID,
        kind => KIND,
        status => STATUS,
        tax_category => TAX_CATEGORY,
        primary_category_id => PRIMARY_CATEGORY_ID,
        track_inventory => TRACK_INVENTORY,
        allow_backorder => ALLOW_BACKORDER,
        lot_tracked => LOT_TRACKED,
        serial_tracked => SERIAL_TRACKED,
        warranty_months => WARRANTY_MONTHS,
        readiness => READINESS,
        default_locale => DEFAULT_LOCALE,
        ai_assisted => AI_ASSISTED,
        activated_at => ACTIVATED_AT,
        ever_active => EVER_ACTIVE,
    })
    .filter(ProductRow::ID.eq(after.id));
    if let Some(expected) = expected {
        // Kiểm phiên bản ngay trong câu `UPDATE`: người khác vừa sửa thì 0 dòng.
        update = update.filter(ProductRow::UPDATED_AT.eq(expected));
    }
    if update.exec().await? == 0 {
        return Err(autoxide_kernel::version::changed());
    }
    Ok(())
}
