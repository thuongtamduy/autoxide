//! Số đếm theo từng giá trị lọc (facet, D-201) cho website: "Màu: Đỏ (12), Xanh (5)", "Nơi bán:
//! Cửa hàng A (8)". Số đếm của một bộ lọc tính trên tập đã lọc bởi mọi bộ lọc khác (không lọc theo
//! chính nó), để chọn thêm một giá trị không làm các giá trị còn lại về 0. Mỗi câu đếm là một
//! `GROUP BY` trên index bắt đầu bằng `tenant_id`, chạy như nhau trên SQLite và Postgres.

use std::collections::HashMap;

use autoxide_kernel::db::{Queries as _, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::Site;
use uuid::Uuid;

use crate::entity::attribute::AttributeRow;
use crate::entity::attribute_option::AttributeOptionRow;
use crate::entity::product_attribute::ProductAttributeRow;
use crate::entity::storefront_entry::StorefrontEntryRow;
use crate::public::{PublicFilter, pick};
use crate::public_filter::Skip;
use crate::service::CatalogService;

/// Số giá trị tối đa trả cho mỗi bộ lọc (nhiều nhất trước).
pub(crate) const MAX_VALUES: u64 = 50;
/// Số thuộc tính tối đa có số đếm (thứ tự mã thuộc tính).
const MAX_ATTRIBUTES: u64 = 20;

/// Một giá trị lọc và số sản phẩm khớp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FacetValue {
    /// Giá trị gửi lại trong bộ lọc: mã lựa chọn, `true` / `false`, ID nút người bán.
    pub value: String,
    pub label: String,
    pub count: u64,
}

/// Số đếm của một thuộc tính lọc được.
#[derive(Debug, Clone)]
pub(crate) struct AttributeFacet {
    pub code: String,
    pub name: String,
    pub values: Vec<FacetValue>,
}

/// Mọi số đếm của một tập lọc.
#[derive(Debug, Clone)]
pub(crate) struct Facets {
    /// Số sản phẩm khớp mọi bộ lọc.
    pub total: u64,
    pub attributes: Vec<AttributeFacet>,
    pub sellers: Vec<FacetValue>,
}

impl CatalogService {
    /// Số đếm theo giá trị lọc cho `filter` ở website `site`. Thuộc tính có số đếm: thuộc tính
    /// lọc được kiểu lựa chọn (`option`, `options`) và đúng / sai (`boolean`).
    pub(crate) async fn public_facets(
        &self,
        tenant: &TenantContext,
        site: &Site,
        filter: &PublicFilter,
    ) -> Result<Facets, Error> {
        let db = tenant.db();
        let read = db.read();
        // Kiểm mọi bộ lọc một lần (lỗi 422 gom một lần) và đếm tổng.
        let all = self.filter_condition(&read, tenant, site, filter, Skip::default()).await?;
        let total = count_of(read.find::<StorefrontEntryRow>().filter(all).count().await?);
        let attributes = read
            .find::<AttributeRow>()
            .filter(AttributeRow::FILTERABLE.eq(true))
            .filter(
                AttributeRow::DATA_TYPE.is_in(["option", "options", "boolean"].map(str::to_owned)),
            )
            .order_asc(AttributeRow::CODE)
            .limit(MAX_ATTRIBUTES)
            .all()
            .await?;
        let mut out = Vec::new();
        for found in attributes {
            let skip = Skip { attribute: Some(found.code.as_str()), seller: false };
            let condition = self.filter_condition(&read, tenant, site, filter, skip).await?;
            // Sản phẩm của các dòng storefront khớp `condition` (câu con, không đổ ID ra bộ nhớ).
            let products = || read.sub(StorefrontEntryRow::PRODUCT_ID).filter(condition.clone());
            let counted = read
                .find::<ProductAttributeRow>()
                .filter(ProductAttributeRow::ATTRIBUTE_ID.eq(found.id))
                .filter(ProductAttributeRow::PRODUCT_ID.in_sub(products()));
            let values = if found.data_type == "boolean" {
                let rows: Vec<(Option<bool>, i64)> = counted
                    .select((ProductAttributeRow::VALUE_BOOLEAN, count::<ProductAttributeRow>()))
                    .group_by(ProductAttributeRow::VALUE_BOOLEAN)
                    .order_by_agg_desc(count::<ProductAttributeRow>())
                    .limit(MAX_VALUES)
                    .all()
                    .await?;
                rows.into_iter()
                    .filter_map(|(value, count)| {
                        let value = value?.to_string();
                        Some(FacetValue { label: value.clone(), value, count: count_of(count) })
                    })
                    .collect()
            } else {
                let rows: Vec<(Option<Uuid>, i64)> = counted
                    .select((ProductAttributeRow::OPTION_ID, count::<ProductAttributeRow>()))
                    .group_by(ProductAttributeRow::OPTION_ID)
                    .order_by_agg_desc(count::<ProductAttributeRow>())
                    .limit(MAX_VALUES)
                    .all()
                    .await?;
                let options: HashMap<Uuid, AttributeOptionRow> = read
                    .find::<AttributeOptionRow>()
                    .filter(AttributeOptionRow::ATTRIBUTE_ID.eq(found.id))
                    .all()
                    .await?
                    .into_iter()
                    .map(|option| (option.id, option))
                    .collect();
                rows.into_iter()
                    .filter_map(|(id, count)| {
                        let option = options.get(&id?)?;
                        Some(FacetValue {
                            value: option.code.clone(),
                            label: pick(&option.labels, &filter.locale),
                            count: count_of(count),
                        })
                    })
                    .collect()
            };
            out.push(AttributeFacet {
                name: pick(&found.names, &filter.locale),
                code: found.code,
                values,
            });
        }
        let skip = Skip { attribute: None, seller: true };
        let condition = self.filter_condition(&read, tenant, site, filter, skip).await?;
        let rows: Vec<(Uuid, i64)> = read
            .find::<StorefrontEntryRow>()
            .filter(condition)
            .select((StorefrontEntryRow::OWNER_ORG_ID, count::<StorefrontEntryRow>()))
            .group_by(StorefrontEntryRow::OWNER_ORG_ID)
            .order_by_agg_desc(count::<StorefrontEntryRow>())
            .limit(MAX_VALUES)
            .all()
            .await?;
        let owners: Vec<Uuid> = rows.iter().map(|(owner, _)| *owner).collect();
        let names = self.seller_names(tenant, &owners).await?;
        let sellers = rows
            .into_iter()
            .map(|(owner, count)| FacetValue {
                value: owner.to_string(),
                label: names.get(&owner).cloned().unwrap_or_default(),
                count: count_of(count),
            })
            .collect();
        Ok(Facets { total, attributes: out, sellers })
    }
}

fn count_of(count: i64) -> u64 {
    u64::try_from(count).unwrap_or(0)
}
