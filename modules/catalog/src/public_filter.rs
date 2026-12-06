//! Điều kiện lọc của đọc công khai (`GET /public/products` và số đếm facet), dùng chung để danh
//! sách và số đếm luôn khớp nhau. Mọi bộ lọc thành subquery có index trên
//! `catalog_storefront_entries`, không đổ danh sách ID ra bộ nhớ.

use autoxide_kernel::db::{Cond, Queries as _, TenantRead};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::search;
use autoxide_kernel::unstable::tenancy::Site;

use crate::attributes::scale_decimal;
use crate::entity::attribute::AttributeRow;
use crate::entity::attribute_option::AttributeOptionRow;
use crate::entity::category_path::CategoryPathRow;
use crate::entity::collection_item::CollectionItemRow;
use crate::entity::product_attribute::ProductAttributeRow;
use crate::entity::product_category::ProductCategoryRow;
use crate::entity::storefront_entry::StorefrontEntryRow;
use crate::entity::translation::TranslationRow;
use crate::public::{PublicFilter, SoldBy};
use crate::service::CatalogService;

/// Bộ lọc bỏ qua khi đếm facet (đếm theo giá trị của một bộ lọc thì không lọc theo chính nó).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Skip<'a> {
    pub attribute: Option<&'a str>,
    pub seller: bool,
}

impl CatalogService {
    /// Kiểm bộ lọc thuộc tính: chỉ thuộc tính `filterable`; giá trị theo kiểu của thuộc tính.
    /// Trả điều kiện trên `StorefrontEntryRow::PRODUCT_ID`.
    pub(crate) async fn attribute_conditions(
        &self,
        read: &TenantRead<'_>,
        filters: &[(String, Vec<String>)],
        problems: &mut Vec<FieldError>,
    ) -> Result<Vec<Cond<StorefrontEntryRow>>, Error> {
        let mut out = Vec::new();
        for (code, values) in filters {
            let field = format!("attr.{code}");
            let Some(found) = read
                .find::<AttributeRow>()
                .filter(AttributeRow::CODE.eq(code.clone()))
                .filter(AttributeRow::FILTERABLE.eq(true))
                .one()
                .await?
            else {
                problems.push(FieldError::new(
                    field,
                    "unknown",
                    "is not a filterable attribute of this catalog",
                ));
                continue;
            };
            let options = read
                .find::<AttributeOptionRow>()
                .filter(AttributeOptionRow::ATTRIBUTE_ID.eq(found.id))
                .all()
                .await?;
            let mut any = Cond::any();
            for raw in values {
                let raw = raw.trim();
                let value = match found.data_type.as_str() {
                    "text" => Some(ProductAttributeRow::VALUE_TEXT.eq(Some(raw.to_owned()))),
                    "integer" => raw
                        .parse::<i64>()
                        .ok()
                        .map(|number| ProductAttributeRow::VALUE_INTEGER.eq(Some(number))),
                    "decimal" => scale_decimal(raw, found.scale)
                        .map(|number| ProductAttributeRow::VALUE_INTEGER.eq(Some(number))),
                    "boolean" => match raw {
                        "true" => Some(ProductAttributeRow::VALUE_BOOLEAN.eq(Some(true))),
                        "false" => Some(ProductAttributeRow::VALUE_BOOLEAN.eq(Some(false))),
                        _ => None,
                    },
                    "date" => Date::parse_from_str(raw, "%Y-%m-%d")
                        .ok()
                        .map(|date| ProductAttributeRow::VALUE_DATE.eq(Some(date))),
                    _ => options
                        .iter()
                        .find(|option| option.code == raw)
                        .map(|option| ProductAttributeRow::OPTION_ID.eq(Some(option.id))),
                };
                match value {
                    Some(condition) => any = any.with(condition),
                    None => problems.push(FieldError::new(
                        field.clone(),
                        "type",
                        "is not a valid value of the attribute",
                    )),
                }
            }
            let matching = read
                .sub(ProductAttributeRow::PRODUCT_ID)
                .filter(ProductAttributeRow::ATTRIBUTE_ID.eq(found.id))
                .filter(any);
            out.push(StorefrontEntryRow::PRODUCT_ID.in_sub(matching));
        }
        Ok(out)
    }

    /// Điều kiện trên `catalog_storefront_entries` cho bộ lọc `filter` ở website `site`; lỗi bộ
    /// lọc gom một lần (422). `read`: handle đọc của khách, dùng cho cả câu đọc sau đó (câu con mang khách của nó).
    pub(crate) async fn filter_condition(
        &self,
        read: &TenantRead<'_>,
        tenant: &TenantContext,
        site: &Site,
        filter: &PublicFilter,
        skip: Skip<'_>,
    ) -> Result<Cond<StorefrontEntryRow>, Error> {
        let mut problems = Vec::new();
        let mut condition = self.visible_on(tenant, site).await?;
        // Chỉ sản phẩm có bản dịch bằng ngôn ngữ hỏi (không lấy ngôn ngữ khác thế vào, như
        // `content`); `q` tìm trong bản dịch đó.
        let mut texts = read
            .sub(TranslationRow::PRODUCT_ID)
            .filter(TranslationRow::LOCALE.eq(filter.locale.clone()));
        if let Some(q) = filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            // Câu tìm và các cách nói khác theo từ đồng nghĩa của khách. `search_key` lưu dạng đã gấp
            // (`search::fold`): gấp câu tìm như vậy rồi so nguyên văn.
            let mut any = Cond::any();
            for variant in self.expand_query(tenant, q).await? {
                any =
                    any.with(TranslationRow::SEARCH_KEY.contains_verbatim(&search::fold(&variant)));
            }
            texts = texts.filter(any);
        }
        condition = condition.with(StorefrontEntryRow::PRODUCT_ID.in_sub(texts));
        // Facet của một thuộc tính đếm trên tập lọc bởi mọi bộ lọc TRỪ chính thuộc tính đó.
        let attributes: Vec<(String, Vec<String>)> = filter
            .attributes
            .iter()
            .filter(|(code, _)| skip.attribute != Some(code.as_str()))
            .cloned()
            .collect();
        for attribute in self.attribute_conditions(read, &attributes, &mut problems).await? {
            condition = condition.with(attribute);
        }
        if let Some(slug) = &filter.category {
            match self.public_category(tenant, &filter.locale, slug).await {
                Ok(found) => {
                    // Danh mục và mọi danh mục con của nó.
                    let below = read
                        .sub(CategoryPathRow::DESCENDANT_ID)
                        .filter(CategoryPathRow::ANCESTOR_ID.eq(found.category.id));
                    let products = read
                        .sub(ProductCategoryRow::PRODUCT_ID)
                        .filter(ProductCategoryRow::CATEGORY_ID.in_sub(below));
                    condition = condition.with(StorefrontEntryRow::PRODUCT_ID.in_sub(products));
                }
                Err(_) => problems.push(FieldError::new(
                    "category",
                    "unknown",
                    "is not the slug of a visible category in this language",
                )),
            }
        }
        if !filter.category_ids.is_empty() {
            let below = read
                .sub(CategoryPathRow::DESCENDANT_ID)
                .filter(CategoryPathRow::ANCESTOR_ID.is_in(filter.category_ids.clone()));
            let products = read
                .sub(ProductCategoryRow::PRODUCT_ID)
                .filter(ProductCategoryRow::CATEGORY_ID.in_sub(below));
            condition = condition.with(StorefrontEntryRow::PRODUCT_ID.in_sub(products));
        }
        if let Some(after) = filter.published_after {
            condition = condition.with(StorefrontEntryRow::PUBLISHED_AT.gte(after));
        }
        if let Some(collection) = filter.collection {
            let chosen = read
                .sub(CollectionItemRow::PRODUCT_ID)
                .filter(CollectionItemRow::COLLECTION_ID.eq(collection));
            condition = condition.with(StorefrontEntryRow::PRODUCT_ID.in_sub(chosen));
        }
        if let Some(min) = filter.price_min {
            condition = condition.with(StorefrontEntryRow::MIN_PRICE_MINOR.gte(min));
        }
        if let Some(max) = filter.price_max {
            condition = condition.with(StorefrontEntryRow::MIN_PRICE_MINOR.lte(max));
        }
        if filter.on_sale {
            condition = condition.with(StorefrontEntryRow::SALE_PRICE_MINOR.is_not_null()).with(
                Cond::any()
                    .with(StorefrontEntryRow::SALE_ENDS_AT.is_null())
                    .with(StorefrontEntryRow::SALE_ENDS_AT.gt(Some(Timestamp::now()))),
            );
        }
        if let Some(seller) = filter.seller.filter(|_| !skip.seller) {
            condition = condition.with(OrgTree::subtree(
                tenant,
                &[OrgId::from_uuid(seller)],
                StorefrontEntryRow::OWNER_ORG_ID,
            ));
        }
        match filter.sold_by.filter(|_| !skip.seller) {
            Some(SoldBy::Own) => {
                condition =
                    condition.with(StorefrontEntryRow::OWNER_ORG_ID.is_in(site.lineage_ids()));
            }
            Some(SoldBy::Marketplace) => {
                condition =
                    condition.with(!StorefrontEntryRow::OWNER_ORG_ID.is_in(site.lineage_ids()));
            }
            None => {}
        }
        if let Some(rating) = filter.min_rating {
            condition = condition.with(StorefrontEntryRow::RATING_X100.gte(rating));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        Ok(condition)
    }
}
