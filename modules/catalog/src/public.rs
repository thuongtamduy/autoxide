//! Đọc công khai cho website (không cần đăng nhập): chỉ sản phẩm `active`, thấy được ở website
//! của request, có bản dịch bằng ngôn ngữ hỏi. Giá, ẩn / hiện và cột sắp xếp đọc ở bảng dẫn xuất
//! `catalog_storefront_entries` (xem `storefront.rs`); mọi bộ lọc thành subquery có index, không
//! đổ danh sách ID ra bộ nhớ.

use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeMap, HashMap};

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::unstable::tenancy::Site;
use serde_json::Value;
use uuid::Uuid;

use crate::entity::category::CategoryRow;
use crate::entity::category_path::CategoryPathRow;
use crate::entity::category_translation::CategoryTranslationRow;
use crate::entity::price_list::PriceListRow;
use crate::entity::product::ProductRow;
use crate::entity::product_media::ProductMediaRow;
use crate::entity::store_override::StoreOverrideRow;
use crate::entity::storefront_entry::StorefrontEntryRow;
use crate::entity::translation::TranslationRow;
use crate::errors;
use crate::public_filter::Skip;
use crate::service::CatalogService;

/// Độ dài tối đa của câu tìm (một câu `LIKE` dài là một lần quét đắt, ai gọi cũng được).
pub(crate) const QUERY_MAX: usize = 200;
/// Số bộ lọc thuộc tính tối đa trong một request.
pub(crate) const MAX_ATTRIBUTE_FILTERS: usize = 10;

/// Cách sắp danh sách công khai.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PublicSort {
    #[default]
    Newest,
    PriceAsc,
    PriceDesc,
    BestSelling,
    Rating,
}

/// Sản phẩm của chính website hay của người bán bên dưới nó.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SoldBy {
    /// Của nút website hay nút cấp trên.
    Own,
    /// Của người bán (nút) bên dưới website.
    Marketplace,
}

/// Bộ lọc của `GET /public/products`.
#[derive(Debug, Clone, Default)]
pub(crate) struct PublicFilter {
    pub locale: String,
    pub category: Option<String>,
    /// (mã thuộc tính, các giá trị — khớp một trong số đó).
    pub attributes: Vec<(String, Vec<String>)>,
    pub price_min: Option<i64>,
    pub price_max: Option<i64>,
    pub q: Option<String>,
    pub sort: PublicSort,
    pub on_sale: bool,
    pub seller: Option<Uuid>,
    pub sold_by: Option<SoldBy>,
    /// Điểm đánh giá tối thiểu × 100.
    pub min_rating: Option<i32>,
    /// Bộ sưu tập (bước 55): thuộc một trong các danh mục này (gồm danh mục con).
    pub category_ids: Vec<Uuid>,
    /// Bộ sưu tập: lên kệ từ thời điểm này.
    pub published_after: Option<Timestamp>,
    /// Bộ sưu tập chọn tay: chỉ sản phẩm đã chọn của bộ sưu tập này.
    pub collection: Option<Uuid>,
}

/// Một sản phẩm trên danh sách công khai.
#[derive(Debug, Clone)]
pub(crate) struct PublicCard {
    pub entry: StorefrontEntryRow,
    pub product: ProductRow,
    pub text: TranslationRow,
    pub image: Option<ProductMediaRow>,
}

/// Một sản phẩm đầy đủ cho trang sản phẩm.
#[derive(Debug, Clone)]
pub(crate) struct PublicProduct {
    pub card: PublicCard,
    /// Bản dịch khác (ngôn ngữ → slug), cho thẻ `hreflang`.
    pub translations: Vec<TranslationRow>,
    pub variants: Vec<crate::entity::variant::VariantRow>,
    pub options: Vec<crate::variants::OptionDetail>,
    /// Giá hiện tại theo biến thể (không nhóm khách); biến thể không có giá thì không có mục.
    pub prices: HashMap<Uuid, crate::api::PriceSnapshot>,
    pub media: Vec<ProductMediaRow>,
    pub categories: Vec<(CategoryRow, CategoryTranslationRow)>,
    pub attributes: Vec<PublicAttribute>,
    /// Bản ghi đè `alt` của ảnh, mọi ngôn ngữ (trang lọc theo ngôn ngữ của nó).
    pub media_alts: Vec<crate::entity::media_alt::MediaAltRow>,
}

/// Một thuộc tính hiển thị trên trang sản phẩm.
#[derive(Debug, Clone)]
pub(crate) struct PublicAttribute {
    pub code: String,
    pub name: String,
    pub unit: Option<String>,
    /// Giá trị dạng như khi ghi: chữ, số, số thập phân dạng chữ, `true`/`false`, ngày, mã lựa chọn.
    pub value: Value,
    /// Nhãn hiển thị bằng ngôn ngữ hỏi.
    pub label: String,
}

/// Một danh mục công khai.
#[derive(Debug, Clone)]
pub(crate) struct PublicCategory {
    pub category: CategoryRow,
    pub text: CategoryTranslationRow,
}

/// Một dòng của sitemap.
#[derive(Debug, Clone)]
pub(crate) struct SitemapItem {
    pub entry: StorefrontEntryRow,
    pub translations: Vec<TranslationRow>,
    pub modified_at: Timestamp,
}

/// Tên theo ngôn ngữ từ JSON `{locale: tên}`; thiếu thì tên đầu tiên.
pub(crate) fn pick(names: &str, locale: &str) -> String {
    let map: BTreeMap<String, String> = serde_json::from_str(names).unwrap_or_default();
    map.get(locale).or_else(|| map.values().next()).cloned().unwrap_or_default()
}

impl CatalogService {
    /// Nút bán của website `site`: nút gần nhất trong chuỗi có bảng giá đang bật hay tuỳ biến ẩn /
    /// hiện; không có thì gốc.
    pub(crate) async fn storefront_of(
        &self,
        tenant: &TenantContext,
        site: &Site,
    ) -> Result<OrgId, Error> {
        let db = tenant.db();
        let read = db.read();
        let lineage = site.lineage_ids();
        let mut found: Vec<Uuid> = read
            .find::<PriceListRow>()
            .filter(PriceListRow::ACTIVE.eq(true))
            .filter(PriceListRow::ORG_ID.is_in(lineage.clone()))
            .select((PriceListRow::ORG_ID,))
            .group_by(PriceListRow::ORG_ID)
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        let overrides: Vec<(Uuid,)> = read
            .find::<StoreOverrideRow>()
            .filter(StoreOverrideRow::ORG_ID.is_in(lineage))
            .select((StoreOverrideRow::ORG_ID,))
            .group_by(StoreOverrideRow::ORG_ID)
            .all()
            .await?;
        found.extend(overrides.into_iter().map(|(id,)| id));
        Ok(site
            .lineage()
            .iter()
            .find(|org| found.contains(&org.as_uuid()))
            .copied()
            .unwrap_or_else(|| *site.lineage().last().unwrap_or(&site.org())))
    }

    /// Điều kiện "dòng storefront thấy được ở website `site`": của nút bán của nó, đang hiện,
    /// sản phẩm của chuỗi tổ tiên hay của nhánh bên dưới website.
    pub(crate) async fn visible_on(
        &self,
        tenant: &TenantContext,
        site: &Site,
    ) -> Result<Cond<StorefrontEntryRow>, Error> {
        let pricing = self.storefront_of(tenant, site).await?;
        Ok(Cond::all()
            .with(StorefrontEntryRow::ORG_ID.eq(pricing.as_uuid()))
            .with(StorefrontEntryRow::VISIBLE.eq(true))
            .with(
                Cond::any().with(StorefrontEntryRow::OWNER_ORG_ID.is_in(site.lineage_ids())).with(
                    OrgTree::subtree(tenant, &[site.org()], StorefrontEntryRow::OWNER_ORG_ID),
                ),
            ))
    }

    /// Danh mục hiện được theo slug và ngôn ngữ.
    pub(crate) async fn public_category(
        &self,
        tenant: &TenantContext,
        locale: &str,
        slug: &str,
    ) -> Result<PublicCategory, Error> {
        let db = tenant.db();
        let read = db.read();
        let not_found = || errors::category_slug_not_found(slug);
        let text = read
            .find::<CategoryTranslationRow>()
            .filter(CategoryTranslationRow::LOCALE.eq(locale.to_owned()))
            .filter(CategoryTranslationRow::SLUG.eq(slug.to_owned()))
            .one()
            .await?
            .ok_or_else(not_found)?;
        let category = read
            .find::<CategoryRow>()
            .filter(CategoryRow::ID.eq(text.category_id))
            .one()
            .await?
            .filter(|row| row.visible)
            .ok_or_else(not_found)?;
        // Danh mục cha bị ẩn thì cả nhánh ẩn.
        let hidden_above = read
            .find::<CategoryPathRow>()
            .filter(CategoryPathRow::DESCENDANT_ID.eq(category.id))
            .filter(
                CategoryPathRow::ANCESTOR_ID
                    .in_sub(read.sub(CategoryRow::ID).filter(CategoryRow::VISIBLE.eq(false))),
            )
            .exists()
            .await?;
        if hidden_above {
            return Err(not_found());
        }
        Ok(PublicCategory { category, text })
    }

    /// Cây danh mục hiện được, bằng ngôn ngữ `locale` (danh mục chưa có tên bằng ngôn ngữ đó, hay
    /// nằm dưới danh mục ẩn, thì bỏ). Sắp theo độ sâu rồi thứ tự.
    pub(crate) async fn public_categories(
        &self,
        tenant: &TenantContext,
        locale: &str,
    ) -> Result<Vec<PublicCategory>, Error> {
        let db = tenant.db();
        let read = db.read();
        let rows = read
            .find::<CategoryRow>()
            .order_asc(CategoryRow::DEPTH)
            .order_asc(CategoryRow::POSITION)
            .order_asc(CategoryRow::ID)
            .all()
            .await?;
        let mut texts: HashMap<Uuid, CategoryTranslationRow> = read
            .find::<CategoryTranslationRow>()
            .filter(CategoryTranslationRow::LOCALE.eq(locale.to_owned()))
            .all()
            .await?
            .into_iter()
            .map(|text| (text.category_id, text))
            .collect();
        // Sắp theo độ sâu: cha luôn được xét trước con.
        let mut shown: Vec<Uuid> = Vec::new();
        let mut out = Vec::new();
        for category in rows {
            let parent_shown = category.parent_id.is_none_or(|parent| shown.contains(&parent));
            if !category.visible || !parent_shown {
                continue;
            }
            let Some(text) = texts.remove(&category.id) else { continue };
            shown.push(category.id);
            out.push(PublicCategory { category, text });
        }
        Ok(out)
    }

    /// Một trang sản phẩm công khai của website `site`.
    pub(crate) async fn public_products(
        &self,
        tenant: &TenantContext,
        site: &Site,
        filter: &PublicFilter,
        page: &PageRequest,
    ) -> Result<Page<PublicCard>, Error> {
        let db = tenant.db();
        let read = db.read();
        let condition = self.filter_condition(&read, tenant, site, filter, Skip::default()).await?;
        let select = read.find::<StorefrontEntryRow>().filter(condition);
        let id = StorefrontEntryRow::PRODUCT_ID;
        let id_of = |row: &StorefrontEntryRow| row.product_id;
        let entries = match filter.sort {
            PublicSort::Newest => {
                select
                    .page_by_keyed(
                        StorefrontEntryRow::PUBLISHED_AT,
                        |row| row.published_at,
                        id,
                        id_of,
                        page,
                    )
                    .await?
            }
            PublicSort::PriceAsc | PublicSort::PriceDesc => {
                select
                    .page_by_keyed(
                        StorefrontEntryRow::MIN_PRICE_MINOR,
                        |row| row.min_price_minor,
                        id,
                        id_of,
                        page,
                    )
                    .await?
            }
            PublicSort::BestSelling => {
                select
                    .page_by_keyed(
                        StorefrontEntryRow::BEST_SELLING,
                        |row| row.best_selling,
                        id,
                        id_of,
                        page,
                    )
                    .await?
            }
            PublicSort::Rating => {
                select
                    .page_by_keyed(
                        StorefrontEntryRow::RATING_X100,
                        |row| row.rating_x100,
                        id,
                        id_of,
                        page,
                    )
                    .await?
            }
        };
        let Page { data, pagination } = entries;
        let data = self.cards(tenant, &filter.locale, data).await?;
        Ok(Page { data, pagination })
    }

    /// Ghép sản phẩm, bản dịch và ảnh đầu cho các dòng storefront (giữ thứ tự).
    pub(crate) async fn cards(
        &self,
        tenant: &TenantContext,
        locale: &str,
        entries: Vec<StorefrontEntryRow>,
    ) -> Result<Vec<PublicCard>, Error> {
        let db = tenant.db();
        let read = db.read();
        let ids: Vec<Uuid> = entries.iter().map(|row| row.product_id).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut products: HashMap<Uuid, ProductRow> = read
            .find::<ProductRow>()
            .filter(ProductRow::ID.is_in(ids.clone()))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, row))
            .collect();
        let mut texts: HashMap<Uuid, TranslationRow> = read
            .find::<TranslationRow>()
            .filter(TranslationRow::PRODUCT_ID.is_in(ids.clone()))
            .filter(TranslationRow::LOCALE.eq(locale.to_owned()))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.product_id, row))
            .collect();
        let mut images: HashMap<Uuid, ProductMediaRow> = HashMap::new();
        let media = read
            .find::<ProductMediaRow>()
            .filter(ProductMediaRow::PRODUCT_ID.is_in(ids))
            .order_desc(ProductMediaRow::POSITION)
            .all()
            .await?;
        // Thứ tự giảm: ảnh vị trí nhỏ nhất ghi sau cùng, thành ảnh đại diện.
        for row in media {
            images.insert(row.product_id, row);
        }
        Ok(entries
            .into_iter()
            .filter_map(|entry| {
                let product = products.remove(&entry.product_id)?;
                let text = texts.remove(&entry.product_id)?;
                let image = images.remove(&entry.product_id);
                Some(PublicCard { entry, product, text, image })
            })
            .collect())
    }

    /// Sản phẩm công khai theo slug ở ngôn ngữ `locale`, trên website `site`.
    pub(crate) async fn public_product(
        &self,
        tenant: &TenantContext,
        site: &Site,
        locale: &str,
        slug: &str,
    ) -> Result<PublicProduct, Error> {
        let db = tenant.db();
        let read = db.read();
        let not_found = || errors::product_slug_not_found(slug);
        let text = read
            .find::<TranslationRow>()
            .filter(TranslationRow::LOCALE.eq(locale.to_owned()))
            .filter(TranslationRow::SLUG.eq(slug.to_owned()))
            .one()
            .await?
            .ok_or_else(not_found)?;
        let entry = read
            .find::<StorefrontEntryRow>()
            .filter(self.visible_on(tenant, site).await?)
            .filter(StorefrontEntryRow::PRODUCT_ID.eq(text.product_id))
            .one()
            .await?
            .ok_or_else(not_found)?;
        let mut cards = self.cards(tenant, locale, vec![entry]).await?;
        let card = cards.pop().ok_or_else(not_found)?;
        let detail = self.detail(tenant, card.product.clone()).await?;
        let variants: Vec<crate::entity::variant::VariantRow> =
            detail.variants.into_iter().filter(|row| row.active).collect();
        let currency = autoxide_kernel::money::Currency::parse(&card.entry.currency)
            .map_err(|_| Error::internal("storefront currency is not a currency code"))?;
        let query = crate::api::PriceQuery::new(
            OrgId::from_uuid(card.entry.org_id),
            currency,
            Timestamp::now(),
            variants.iter().map(|row| row.id).collect(),
        );
        let prices = self
            .resolve_prices(tenant, &query, false)
            .await?
            .into_iter()
            .map(|price| (price.variant_id, price))
            .collect();
        let category_rows = read
            .find::<CategoryRow>()
            .filter(CategoryRow::ID.is_in(detail.category_ids.clone()))
            .filter(CategoryRow::VISIBLE.eq(true))
            .all()
            .await?;
        let category_texts = read
            .find::<CategoryTranslationRow>()
            .filter(CategoryTranslationRow::CATEGORY_ID.is_in(detail.category_ids.clone()))
            .filter(CategoryTranslationRow::LOCALE.eq(locale.to_owned()))
            .all()
            .await?;
        let mut categories = Vec::new();
        for id in &detail.category_ids {
            let row = category_rows.iter().find(|row| row.id == *id);
            let text = category_texts.iter().find(|text| text.category_id == *id);
            if let (Some(row), Some(text)) = (row, text) {
                categories.push((row.clone(), text.clone()));
            }
        }
        let attributes = self.public_attributes(tenant, card.product.id, locale).await?;
        Ok(PublicProduct {
            translations: detail.translations,
            variants,
            options: detail.options,
            prices,
            media: detail.media,
            categories,
            attributes,
            media_alts: detail.media_alts,
            card,
        })
    }

    /// Giá trị thuộc tính của sản phẩm, kèm tên và nhãn bằng ngôn ngữ `locale`.
    async fn public_attributes(
        &self,
        tenant: &TenantContext,
        product_id: Uuid,
        locale: &str,
    ) -> Result<Vec<PublicAttribute>, Error> {
        let db = tenant.db();
        let read = db.read();
        let rows = self.product_attributes(&read, product_id).await?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.attribute_id).collect();
        let details = self.attribute_details(&read, &ids).await?;
        Ok(present_attributes(rows, &details, locale))
    }

    /// Một trang sitemap: mọi sản phẩm thấy được ở website, kèm mọi bản dịch (hay một ngôn ngữ).
    pub(crate) async fn public_sitemap(
        &self,
        tenant: &TenantContext,
        site: &Site,
        locale: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<SitemapItem>, Error> {
        let db = tenant.db();
        let read = db.read();
        let mut condition = self.visible_on(tenant, site).await?;
        if let Some(locale) = locale {
            let texts = read
                .sub(TranslationRow::PRODUCT_ID)
                .filter(TranslationRow::LOCALE.eq(locale.to_owned()));
            condition = condition.with(StorefrontEntryRow::PRODUCT_ID.in_sub(texts));
        }
        let Page { data, pagination } = read
            .find::<StorefrontEntryRow>()
            .filter(condition)
            .page_by_keyed(
                StorefrontEntryRow::PUBLISHED_AT,
                |row| row.published_at,
                StorefrontEntryRow::PRODUCT_ID,
                |row| row.product_id,
                page,
            )
            .await?;
        let ids: Vec<Uuid> = data.iter().map(|row| row.product_id).collect();
        let mut select =
            read.find::<TranslationRow>().filter(TranslationRow::PRODUCT_ID.is_in(ids.clone()));
        if let Some(locale) = locale {
            select = select.filter(TranslationRow::LOCALE.eq(locale.to_owned()));
        }
        let texts = select.order_asc(TranslationRow::LOCALE).all().await?;
        let products: HashMap<Uuid, Timestamp> = read
            .find::<ProductRow>()
            .filter(ProductRow::ID.is_in(ids))
            .select((ProductRow::ID, ProductRow::UPDATED_AT))
            .all()
            .await?
            .into_iter()
            .collect();
        let data = data
            .into_iter()
            .map(|entry| {
                let translations: Vec<TranslationRow> = texts
                    .iter()
                    .filter(|text| text.product_id == entry.product_id)
                    .cloned()
                    .collect();
                let text_at = translations.iter().map(|text| text.updated_at).max();
                let product_at = products.get(&entry.product_id).copied();
                let modified_at = [Some(entry.refreshed_at), text_at, product_at]
                    .into_iter()
                    .flatten()
                    .max()
                    .unwrap_or(entry.refreshed_at);
                SitemapItem { entry, translations, modified_at }
            })
            .collect();
        Ok(Page { data, pagination })
    }
}

impl CatalogService {
    /// Ảnh công khai theo ID (bỏ ảnh không còn hay không còn công khai). Chưa cài `media`: rỗng.
    pub(crate) async fn public_media(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, autoxide_media::api::MediaRef>, Error> {
        let Some(media) = &self.media else { return Ok(HashMap::new()) };
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        Ok(media
            .find_many(tenant, ids)
            .await?
            .into_iter()
            .filter(|item| item.visibility == autoxide_media::api::MediaVisibility::Public)
            .map(|item| (item.id, item))
            .collect())
    }

    /// Như [`public_media`](Self::public_media), với `alt` của media bằng ngôn ngữ `locale`.
    pub(crate) async fn public_media_in(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        locale: &str,
    ) -> Result<HashMap<Uuid, autoxide_media::api::MediaRef>, Error> {
        let Some(media) = &self.media else { return Ok(HashMap::new()) };
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        Ok(media
            .find_many_in(tenant, ids, locale)
            .await?
            .into_iter()
            .filter(|item| item.visibility == autoxide_media::api::MediaVisibility::Public)
            .map(|item| (item.id, item))
            .collect())
    }

    /// Tên của các nút bán (người bán). Chưa cài `organizations`: rỗng.
    pub(crate) async fn seller_names(
        &self,
        tenant: &TenantContext,
        owners: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, Error> {
        let Some(directory) = &self.organizations else { return Ok(HashMap::new()) };
        // Một lần tra cho cả trang (D-20261120-step39-hot-paths; trước: một câu mỗi người bán).
        let mut wanted: Vec<OrgId> = owners.iter().map(|owner| OrgId::from_uuid(*owner)).collect();
        wanted.sort_unstable_by_key(|id| id.as_uuid());
        wanted.dedup();
        let mut names = HashMap::new();
        for unit in directory.units(tenant, &wanted).await? {
            names.insert(unit.id.as_uuid(), unit.name);
        }
        Ok(names)
    }
}

/// 1250 với `scale` 2 → `"12.5"` (không qua số thực).
fn unscale(number: i64, scale: i32) -> String {
    let Ok(scale) = u32::try_from(scale) else { return number.to_string() };
    if scale == 0 {
        return number.to_string();
    }
    let factor = 10_i64.pow(scale);
    let sign = if number < 0 { "-" } else { "" };
    let whole = (number / factor).abs();
    let fraction = (number % factor).abs();
    let fraction = format!("{fraction:0width$}", width = scale as usize);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() { format!("{sign}{whole}") } else { format!("{sign}{whole}.{fraction}") }
}

/// Thuộc tính hiển thị từ các dòng giá trị (của sản phẩm hay của biến thể), ở ngôn ngữ `locale`.
pub(crate) fn present_attributes(
    rows: Vec<crate::entity::product_attribute::ProductAttributeRow>,
    details: &HashMap<Uuid, crate::attributes::AttributeDetail>,
    locale: &str,
) -> Vec<PublicAttribute> {
    let mut out: Vec<PublicAttribute> = Vec::new();
    for row in rows {
        let Some(detail) = details.get(&row.attribute_id) else { continue };
        let attribute = &detail.attribute;
        let option =
            row.option_id.and_then(|id| detail.options.iter().find(|option| option.id == id));
        let (value, label) = if let Some(option) = option {
            (Value::String(option.code.clone()), pick(&option.labels, locale))
        } else if let Some(text) = &row.value_text {
            (Value::String(text.clone()), text.clone())
        } else if let Some(number) = row.value_integer {
            let shown = if attribute.data_type == "decimal" {
                unscale(number, attribute.scale)
            } else {
                number.to_string()
            };
            let value = if attribute.data_type == "decimal" {
                Value::String(shown.clone())
            } else {
                Value::from(number)
            };
            (value, shown)
        } else if let Some(flag) = row.value_boolean {
            (Value::Bool(flag), flag.to_string())
        } else if let Some(date) = row.value_date {
            (Value::String(date.to_string()), date.to_string())
        } else {
            continue;
        };
        // `options`: nhiều dòng cùng thuộc tính gộp thành một mục, giá trị là danh sách.
        if attribute.data_type == "options" {
            if let Some(existing) = out.iter_mut().find(|item| item.code == attribute.code) {
                if let Value::Array(items) = &mut existing.value {
                    items.push(value);
                }
                existing.label = format!("{}, {label}", existing.label);
                continue;
            }
            out.push(PublicAttribute {
                code: attribute.code.clone(),
                name: pick(&attribute.names, locale),
                unit: attribute.unit.clone(),
                value: Value::Array(vec![value]),
                label,
            });
            continue;
        }
        out.push(PublicAttribute {
            code: attribute.code.clone(),
            name: pick(&attribute.names, locale),
            unit: attribute.unit.clone(),
            value,
            label,
        });
    }
    out
}

#[cfg(test)]
mod unit {
    use super::unscale;

    #[test]
    fn doi_so_thap_phan_khong_qua_so_thuc() {
        assert_eq!(unscale(1250, 2), "12.5");
        assert_eq!(unscale(1200, 2), "12");
        assert_eq!(unscale(-5, 2), "-0.05");
        assert_eq!(unscale(7, 0), "7");
    }
}
