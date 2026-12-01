//! Trang công khai của bộ sưu tập: chỉ bộ sưu tập `active` trong khung giờ, có chữ ở ngôn ngữ hỏi;
//! sản phẩm cùng hình dạng thẻ như `GET /public/products`, lọc theo website như danh sách đó.
//!
//! - Quy tắc → bộ lọc của danh sách công khai (cùng index của `catalog_storefront_entries`).
//! - Chọn tay, sắp `manual`: phân trang trên `catalog_collection_items` theo `position` (rồi ID sản
//!   phẩm), chỉ sản phẩm còn hiện trên website (subquery của bộ lọc công khai).
//! - Chọn tay, sắp kiểu khác: bộ lọc công khai cộng điều kiện "thuộc bộ sưu tập".

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::Site;
use uuid::Uuid;

use super::rules::Rules;
use crate::entity::collection::CollectionRow;
use crate::entity::collection_item::CollectionItemRow;
use crate::entity::collection_text::CollectionTextRow;
use crate::entity::storefront_entry::StorefrontEntryRow;
use crate::public::{PublicCard, PublicFilter, PublicSort};
use crate::public_filter::Skip;
use crate::service::CatalogService;

/// Bộ sưu tập công khai và một trang sản phẩm của nó.
#[derive(Debug, Clone)]
pub(crate) struct PublicCollection {
    pub collection: CollectionRow,
    pub text: CollectionTextRow,
    pub products: Page<PublicCard>,
}

/// Kiểu sắp `sort` đi theo thứ tự tăng dần (thứ tự chọn tay, giá tăng); còn lại giảm dần.
pub(crate) fn ascending(sort: &str) -> bool {
    matches!(sort, "manual" | "price_asc")
}

/// Bộ sưu tập có hiện lúc `now` không.
pub(crate) fn shown(row: &CollectionRow, now: Timestamp) -> bool {
    row.status == "active"
        && row.starts_at.is_none_or(|at| at <= now)
        && row.ends_at.is_none_or(|at| at > now)
}

fn public_not_found(slug: &str) -> Error {
    Error::not_found(
        "catalog.collection_not_found",
        "There is no product collection `{id}` on this website.",
    )
    .with_param("id", slug)
}

impl CatalogService {
    /// Bộ sưu tập công khai có slug `slug` ở ngôn ngữ `locale` trên website `site` lúc `now`.
    pub(crate) async fn find_public_collection(
        &self,
        tenant: &TenantContext,
        site: &Site,
        locale: &str,
        slug: &str,
        now: Timestamp,
    ) -> Result<(CollectionRow, CollectionTextRow), Error> {
        let locale = self.locale(tenant, locale).await?;
        let db = tenant.db();
        let read = db.read();
        let text = read
            .find::<CollectionTextRow>()
            .filter(CollectionTextRow::LOCALE.eq(locale.clone()))
            .filter(CollectionTextRow::SLUG.eq(slug.to_owned()))
            .one()
            .await?
            .ok_or_else(|| public_not_found(slug))?;
        let row = read
            .find::<CollectionRow>()
            .filter(CollectionRow::ID.eq(text.collection_id))
            .one()
            .await?
            .filter(|row| shown(row, now))
            // Bộ sưu tập của một nhánh chỉ hiện trên website của nhánh đó và bên dưới.
            .filter(|row| site.lineage_ids().contains(&row.org_id))
            .ok_or_else(|| public_not_found(slug))?;
        Ok((row, text))
    }

    /// Bộ sưu tập công khai kèm trang sản phẩm `page` (thứ tự `order` của `page` do người gọi đặt
    /// theo `sort` của bộ sưu tập — xem [`ascending`]).
    pub(crate) async fn public_collection(
        &self,
        tenant: &TenantContext,
        site: &Site,
        found: (CollectionRow, CollectionTextRow),
        page: &PageRequest,
        now: Timestamp,
    ) -> Result<PublicCollection, Error> {
        let (row, text) = found;
        let products =
            self.collection_products(tenant, site, &text.locale, &row, page, now).await?;
        Ok(PublicCollection { collection: row, text, products })
    }

    async fn collection_products(
        &self,
        tenant: &TenantContext,
        site: &Site,
        locale: &str,
        row: &CollectionRow,
        page: &PageRequest,
        now: Timestamp,
    ) -> Result<Page<PublicCard>, Error> {
        let mut filter = if row.kind == "rule" {
            let rules: Rules = serde_json::from_str(&row.rules).unwrap_or_default();
            rules.filter(locale, now)
        } else {
            PublicFilter {
                locale: locale.to_owned(),
                collection: Some(row.id),
                ..Default::default()
            }
        };
        filter.sort = match row.sort.as_str() {
            "price_asc" => PublicSort::PriceAsc,
            "price_desc" => PublicSort::PriceDesc,
            "best_selling" => PublicSort::BestSelling,
            _ => PublicSort::Newest,
        };
        if row.sort != "manual" {
            return self.public_products(tenant, site, &filter, page).await;
        }
        // Thứ tự chọn tay: trang trên bảng mục, chỉ sản phẩm còn hiện trên website.
        let db = tenant.db();
        let read = db.read();
        let condition =
            self.filter_condition(&read, tenant, site, &filter, Skip::default()).await?;
        let visible = read.sub(StorefrontEntryRow::PRODUCT_ID).filter(condition.clone());
        let Page { data, pagination } = read
            .find::<CollectionItemRow>()
            .filter(CollectionItemRow::COLLECTION_ID.eq(row.id))
            .filter(CollectionItemRow::PRODUCT_ID.in_sub(visible))
            .page_by_keyed(
                CollectionItemRow::POSITION,
                |item| item.position,
                CollectionItemRow::PRODUCT_ID,
                |item| item.product_id,
                page,
            )
            .await?;
        let ids: Vec<Uuid> = data.iter().map(|item| item.product_id).collect();
        let mut entries = read
            .find::<StorefrontEntryRow>()
            .filter(condition)
            .filter(StorefrontEntryRow::PRODUCT_ID.is_in(ids.clone()))
            .all()
            .await?;
        entries.sort_by_key(|entry| ids.iter().position(|id| *id == entry.product_id));
        let data = self.cards(tenant, locale, entries).await?;
        Ok(Page { data, pagination })
    }
}
