//! Bán chạy, điểm đánh giá và "thường mua cùng" (B-c14), dựng từ event của `orders`.
//!
//! - `orders.order_completed` → một dòng `catalog_sold_products` mỗi (đơn, sản phẩm); unique theo
//!   đơn nên nhận lại event không đếm hai lần. Rồi **tính lại từ đầu** cho các sản phẩm của đơn:
//!   số bán trong [`WINDOW_DAYS`] ngày (`catalog_product_stats.units_sold` → cột `best_selling`
//!   của storefront) và top [`MAX_PAIRS`] sản phẩm cùng đơn (`catalog_co_purchases`).
//! - Đánh giá (`orders.review_published` / `review_moderated`): payload mang **tổng** số đánh giá
//!   và tổng số sao của sản phẩm — ghi đè, nên nhận lại hay nhận lệch thứ tự vẫn đúng.
//! - Lịch mỗi ngày [`REFRESH_SALES`]: bỏ dòng bán cũ hơn cửa sổ và tính lại sản phẩm bị ảnh hưởng —
//!   sản phẩm lâu không bán tụt hạng dù không có đơn mới.
//!
//! Mọi câu đếm dùng index bắt đầu bằng `tenant_id`, chạy như nhau trên SQLite và Postgres.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Handle, InTenant, Queries as _, TenantKey, count, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest, page_of};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use uuid::Uuid;

use crate::entity::co_purchase::CoPurchaseRow;
use crate::entity::product_category::ProductCategoryRow;
use crate::entity::product_stat::ProductStatRow;
use crate::entity::sold_product::SoldProductRow;
use crate::entity::storefront_entry::StorefrontEntryRow;
use crate::service::{CatalogService, now};

/// Cửa sổ đếm bán chạy và mua cùng.
pub(crate) const WINDOW_DAYS: i64 = 90;
/// Số sản phẩm "thường mua cùng" giữ cho mỗi sản phẩm.
pub(crate) const MAX_PAIRS: u64 = 20;
/// Số sản phẩm tối đa xét trong một đơn (đơn sỉ rất dài không làm job chạy mãi).
const MAX_ORDER_PRODUCTS: usize = 100;
/// Lịch mỗi ngày: bỏ dòng bán cũ, tính lại.
pub(crate) const REFRESH_SALES: &str = "catalog.refresh_sales";

pub(crate) use crate::api::events::{SoldLine, completed_order, product_rating};

/// Điểm trung bình × 100, làm tròn; 0 khi chưa có đánh giá.
fn rating_x100(count: i64, sum: i64) -> i32 {
    if count <= 0 {
        return 0;
    }
    let value = (sum.saturating_mul(200) + count) / (count * 2);
    i32::try_from(value).unwrap_or(500)
}

impl CatalogService {
    /// Ghi các sản phẩm của đơn `order_id` hoàn tất lúc `at`, rồi tính lại số bán và mua cùng.
    pub(crate) async fn record_completed_order(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        lines: &[SoldLine],
        at: Timestamp,
    ) -> Result<(), Error> {
        let mut quantities: BTreeMap<Uuid, i64> = BTreeMap::new();
        for line in lines {
            let total = quantities.entry(line.product_id).or_default();
            *total = total.saturating_add(line.quantity);
        }
        let products: Vec<Uuid> = quantities.keys().copied().take(MAX_ORDER_PRODUCTS).collect();
        if products.is_empty() {
            return Ok(());
        }
        let transaction = tenant.db().begin_write().await?;
        for product in &products {
            let row = SoldProductRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                order_id,
                product_id: *product,
                quantity: quantities[product],
                completed_at: at,
            };
            // Nhận lại event: dòng đã có, bỏ qua (không đếm hai lần).
            transaction
                .insert(row)
                .on_conflict_do_nothing([
                    SoldProductRow::TENANT_ID.key(),
                    SoldProductRow::ORDER_ID.key(),
                    SoldProductRow::PRODUCT_ID.key(),
                ])
                .exec()
                .await?;
        }
        transaction.commit().await?;
        self.refresh_sales(tenant, &products).await
    }

    /// Tính lại số bán trong cửa sổ và "thường mua cùng" của `products`, từ đầu (chạy lại được).
    pub(crate) async fn refresh_sales(
        &self,
        tenant: &TenantContext,
        products: &[Uuid],
    ) -> Result<(), Error> {
        let since = now() - Duration::from_hours(24 * WINDOW_DAYS);
        for product in products {
            let units = self.units_sold(tenant, *product, since).await?;
            let pairs = self.co_purchased(tenant, *product, since).await?;
            let at = now();
            let transaction = tenant.db().begin_write().await?;
            let stat = ProductStatRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                product_id: *product,
                units_sold: units,
                rating_count: 0,
                rating_sum: 0,
                updated_at: at,
            };
            transaction
                .insert(stat)
                .on_conflict_update(
                    [ProductStatRow::TENANT_ID.key(), ProductStatRow::PRODUCT_ID.key()],
                    [ProductStatRow::UNITS_SOLD.updated(), ProductStatRow::UPDATED_AT.updated()],
                )
                .exec()
                .await?;
            transaction
                .update::<StorefrontEntryRow>()
                .set(StorefrontEntryRow::BEST_SELLING, units)
                .filter(StorefrontEntryRow::PRODUCT_ID.eq(*product))
                .exec()
                .await?;
            transaction
                .delete::<CoPurchaseRow>()
                .filter(CoPurchaseRow::PRODUCT_ID.eq(*product))
                .exec()
                .await?;
            let rows: Vec<CoPurchaseRow> = pairs
                .iter()
                .map(|(other, count)| CoPurchaseRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    product_id: *product,
                    other_product_id: *other,
                    orders_count: *count,
                    updated_at: at,
                })
                .collect();
            transaction.insert_many(rows).exec().await?;
            transaction.commit().await?;
        }
        Ok(())
    }

    async fn units_sold(
        &self,
        tenant: &TenantContext,
        product: Uuid,
        since: Timestamp,
    ) -> Result<i64, Error> {
        let rows: Vec<(i64,)> = tenant
            .db()
            .read()
            .find::<SoldProductRow>()
            .filter(SoldProductRow::PRODUCT_ID.eq(product))
            .filter(SoldProductRow::COMPLETED_AT.gte(since))
            .select((sum(SoldProductRow::QUANTITY),))
            .all()
            .await?;
        Ok(rows.first().map_or(0, |(units,)| *units))
    }

    /// Top [`MAX_PAIRS`] sản phẩm cùng đơn với `product` trong cửa sổ: (sản phẩm, số đơn). Một dòng mỗi (đơn, sản
    /// phẩm) (unique), nên số dòng của sản phẩm khác trong các đơn có `product` là số đơn mua cùng; các đơn đó đọc
    /// bằng câu con trên cùng bảng (thay cho tự nối bảng).
    async fn co_purchased(
        &self,
        tenant: &TenantContext,
        product: Uuid,
        since: Timestamp,
    ) -> Result<Vec<(Uuid, i64)>, Error> {
        let db = tenant.db();
        let read = db.read();
        let orders = read
            .sub(SoldProductRow::ORDER_ID)
            .filter(SoldProductRow::PRODUCT_ID.eq(product))
            .filter(SoldProductRow::COMPLETED_AT.gte(since));
        read.find::<SoldProductRow>()
            .filter(SoldProductRow::ORDER_ID.in_sub(orders))
            .filter(SoldProductRow::PRODUCT_ID.ne(product))
            .select((SoldProductRow::PRODUCT_ID, count::<SoldProductRow>()))
            .group_by(SoldProductRow::PRODUCT_ID)
            .order_by_agg_desc(count::<SoldProductRow>())
            .order_asc(SoldProductRow::PRODUCT_ID)
            .limit(MAX_PAIRS)
            .all()
            .await
    }

    /// Ghi tổng đánh giá của `product` (ghi đè) và điểm trên storefront.
    pub(crate) async fn record_rating(
        &self,
        tenant: &TenantContext,
        product: Uuid,
        count: i64,
        sum: i64,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let stat = ProductStatRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            product_id: product,
            units_sold: 0,
            rating_count: count,
            rating_sum: sum,
            updated_at: now(),
        };
        transaction
            .insert(stat)
            .on_conflict_update(
                [ProductStatRow::TENANT_ID.key(), ProductStatRow::PRODUCT_ID.key()],
                [
                    ProductStatRow::RATING_COUNT.updated(),
                    ProductStatRow::RATING_SUM.updated(),
                    ProductStatRow::UPDATED_AT.updated(),
                ],
            )
            .exec()
            .await?;
        transaction
            .update::<StorefrontEntryRow>()
            .set(StorefrontEntryRow::RATING_X100, rating_x100(count, sum))
            .set(StorefrontEntryRow::RATING_COUNT, count)
            .filter(StorefrontEntryRow::PRODUCT_ID.eq(product))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Số bán và điểm của `products`, để dòng storefront mới dựng có ngay (không chờ đơn sau).
    pub(crate) async fn product_stats(
        &self,
        connection: &impl Handle<Access = InTenant>,
        products: &[Uuid],
    ) -> Result<BTreeMap<Uuid, (i64, i32, i64)>, Error> {
        let rows = connection
            .find::<ProductStatRow>()
            .filter(ProductStatRow::PRODUCT_ID.is_in(products.iter().copied()))
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let score = rating_x100(row.rating_count, row.rating_sum);
                (row.product_id, (row.units_sold, score, row.rating_count))
            })
            .collect())
    }

    /// Sản phẩm "thường mua cùng" `product`, nhiều đơn nhất trước.
    pub(crate) async fn bought_together(
        &self,
        tenant: &TenantContext,
        product: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        Ok(tenant
            .db()
            .read()
            .find::<CoPurchaseRow>()
            .filter(CoPurchaseRow::PRODUCT_ID.eq(product))
            .order_desc(CoPurchaseRow::ORDERS_COUNT)
            .order_asc(CoPurchaseRow::OTHER_PRODUCT_ID)
            .limit(MAX_PAIRS)
            .select((CoPurchaseRow::OTHER_PRODUCT_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect())
    }
}

/// Lịch mỗi ngày: bỏ dòng bán cũ hơn cửa sổ (theo từng khách trên database này), tính lại sản phẩm
/// có dòng vừa bỏ.
pub(crate) struct RefreshSales(pub(crate) Arc<CatalogService>);

#[autoxide_kernel::async_trait]
impl JobHandler for RefreshSales {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let since = now() - Duration::from_hours(24 * WINDOW_DAYS);
        // Job hệ thống quét cả database (handle mọi khách) tìm dòng bán cũ hơn cửa sổ; `GROUP BY` thay cho
        // `DISTINCT`. Mỗi khách sau đó xoá và tính lại trên handle của chính khách đó. Danh sách dẫn tới lần ghi: đọc
        // bản vừa commit.
        let rows: Vec<(TenantKey, Uuid)> = job
            .sweep_all_tenants(&crate::cross_tenant::REFRESH_SALES)?
            .read_latest()
            .find::<SoldProductRow>()
            .filter(SoldProductRow::COMPLETED_AT.lt(since))
            .select((SoldProductRow::TENANT_ID, SoldProductRow::PRODUCT_ID))
            .group_by(SoldProductRow::TENANT_ID)
            .group_by(SoldProductRow::PRODUCT_ID)
            .all()
            .await?;
        let mut by_tenant: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for (tenant, product) in rows {
            by_tenant.entry(tenant.as_uuid()).or_default().insert(product);
        }
        for (tenant, products) in by_tenant {
            let tenant = self
                .0
                .tenants
                .open_other_tenant(TenantId::from_uuid(tenant), &crate::cross_tenant::REFRESH_SALES)
                .await?;
            let write = tenant.db().begin_write().await?;
            write
                .delete::<SoldProductRow>()
                .filter(SoldProductRow::COMPLETED_AT.lt(since))
                .exec()
                .await?;
            write.commit().await?;
            let products: Vec<Uuid> = products.into_iter().collect();
            self.0.refresh_sales(&tenant, &products).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn diem_trung_binh_lam_tron() {
        assert_eq!(rating_x100(0, 0), 0);
        assert_eq!(rating_x100(3, 14), 467);
        assert_eq!(rating_x100(2, 9), 450);
        assert_eq!(rating_x100(1, 5), 500);
    }

    #[test]
    fn doc_payload_cua_orders() {
        let order = Uuid::now_v7();
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        let payload = json!({"after": {"order_id": order, "lines": [
            {"product_id": a, "quantity": 2},
            {"product_id": b, "quantity": 0},
            {"quantity": 1},
        ]}});
        let (found, lines) = completed_order(&payload).unwrap();
        assert_eq!(found, order);
        assert_eq!(lines, vec![SoldLine { product_id: a, quantity: 2 }]);
        assert!(completed_order(&json!({"after": {}})).is_none());

        let rating = json!({"after": {"product_id": a, "product_rating": {"count": 2, "sum": 9}}});
        assert_eq!(product_rating(&rating), Some((a, 2, 9)));
        let impossible =
            json!({"after": {"product_id": a, "product_rating": {"count": 1, "sum": 6}}});
        assert_eq!(product_rating(&impossible), None);
    }
}

/// Loại gợi ý trên trang sản phẩm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recommendation {
    /// Sản phẩm tương tự theo ý nghĩa; chưa có thì cùng danh mục, bán chạy trước.
    Similar,
    /// Thường mua cùng (từ đơn hoàn tất trong 90 ngày).
    BoughtTogether,
}

impl CatalogService {
    /// Gợi ý cho trang của `product` trên website `site`, một trang. `product` phải đang
    /// hiện ở website đó (không thì 404); gợi ý chỉ gồm sản phẩm đang hiện ở website đó.
    pub(crate) async fn recommendations(
        &self,
        tenant: &TenantContext,
        site: &autoxide_kernel::unstable::tenancy::Site,
        product: Uuid,
        locale: &str,
        kind: Recommendation,
        page: &PageRequest,
    ) -> Result<Page<crate::public::PublicCard>, Error> {
        let db = tenant.db();
        let read = db.read();
        let visible = self.visible_on(tenant, site).await?;
        let shown = read
            .find::<StorefrontEntryRow>()
            .filter(visible.clone())
            .filter(StorefrontEntryRow::PRODUCT_ID.eq(product))
            .exists()
            .await?;
        if !shown {
            return Err(crate::errors::product_not_found(product));
        }
        let ids = match kind {
            Recommendation::BoughtTogether => self.bought_together(tenant, product).await?,
            Recommendation::Similar => {
                let found = self.similar_products(tenant, product, locale).await?;
                if found.is_empty() {
                    let cards = self.same_category(tenant, visible, product, locale).await?;
                    return ranked_page(cards, page);
                }
                found
            }
        };
        let mut entries: HashMap<Uuid, StorefrontEntryRow> = read
            .find::<StorefrontEntryRow>()
            .filter(visible)
            .filter(StorefrontEntryRow::PRODUCT_ID.is_in(ids.clone()))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.product_id, row))
            .collect();
        let ordered: Vec<StorefrontEntryRow> =
            ids.iter().filter_map(|id| entries.remove(id)).collect();
        ranked_page(self.cards(tenant, locale, ordered).await?, page)
    }

    /// Sản phẩm cùng danh mục với `product` (bán chạy trước): khi chưa có danh sách tương tự.
    async fn same_category(
        &self,
        tenant: &TenantContext,
        visible: Cond<StorefrontEntryRow>,
        product: Uuid,
        locale: &str,
    ) -> Result<Vec<crate::public::PublicCard>, Error> {
        let db = tenant.db();
        let read = db.read();
        let categories: Vec<Uuid> = read
            .find::<ProductCategoryRow>()
            .filter(ProductCategoryRow::PRODUCT_ID.eq(product))
            .select((ProductCategoryRow::CATEGORY_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        if categories.is_empty() {
            return Ok(Vec::new());
        }
        let members = read
            .sub(ProductCategoryRow::PRODUCT_ID)
            .filter(ProductCategoryRow::CATEGORY_ID.is_in(categories));
        let entries = read
            .find::<StorefrontEntryRow>()
            .filter(visible)
            .filter(StorefrontEntryRow::PRODUCT_ID.in_sub(members))
            .filter(StorefrontEntryRow::PRODUCT_ID.ne(product))
            .order_desc(StorefrontEntryRow::BEST_SELLING)
            .order_asc(StorefrontEntryRow::PRODUCT_ID)
            // Gợi ý thay cho danh sách tương tự: cùng trần `TOP` như danh sách đó.
            .limit(crate::similar::TOP as u64)
            .all()
            .await?;
        self.cards(tenant, locale, entries).await
    }
}

/// Một trang (`page_of`) của danh sách gợi ý đã xếp hạng: tập bị chặn theo cấu trúc — thường mua cùng tối đa
/// [`MAX_PAIRS`] cặp lưu sẵn, tương tự (hay bán chạy cùng danh mục khi chưa có) tối đa `similar::TOP` — là top-N theo
/// thiết kế, không phải danh sách lớn dần. Khoá là thứ hạng (đệm 0) nên giữ thứ tự xếp hạng.
fn ranked_page(
    cards: Vec<crate::public::PublicCard>,
    page: &PageRequest,
) -> Result<Page<crate::public::PublicCard>, Error> {
    let ranked =
        page_of(cards.into_iter().enumerate().collect(), |(rank, _)| format!("{rank:04}"), page)?;
    Ok(ranked.map(|(_, card)| card))
}
