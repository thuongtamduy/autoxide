//! Báo cáo bán hàng (đặc tả 45 mục "Báo cáo bán hàng") và nguồn xuất đơn qua xuất chung của
//! bước 51 (P16) — không có endpoint xuất riêng.
//!
//! - Đơn được tính: đã đặt trong khoảng `[from, to)`, không còn chờ thanh toán, không bị huỷ; tiền
//!   theo một loại tiền (`currency`, mặc định VND). Phạm vi theo quyền `orders.reports.read` ở nút
//!   bán (nhân viên cửa hàng A không thấy số của B; vùng thấy cả nhánh).
//! - `org` / `channel`: `GROUP BY` trong SQL (tổng bằng `CAST(SUM(…) AS BIGINT)` — Postgres trả
//!   `numeric` cho tổng `bigint`); `product`: tổng các dòng của đơn được tính; `day` / `month`: gom
//!   theo ngày UTC trong Rust (hàm ngày tháng khác nhau giữa hai database), khoảng tối đa 366 ngày.
//!   Truy vấn thẳng bảng có index (`tenant_id`, `org_id`, `placed_at`) — chỉ thêm bảng tổng hợp khi
//!   đo thấy chậm.
//! - Kho báo cáo gộp (bước 38) dùng event `orders.order_*` (payload có `tenant_id`, `org_id`,
//!   `channel`, tiền, dòng).

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::db::{Col, Cond, Queries as _, count, count_distinct, sum};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::money::Currency;
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest, page_of};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::list_exports::{ExportInfo, ExportPage, ExportQuery, ExportSource};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::line::Model as Line;
use crate::entity::order::Model as OrderRow;
use crate::permissions::{READ, REPORTS_READ};
use crate::service::OrdersService;

/// Cách gom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GroupBy {
    Org,
    Channel,
    Product,
    Day,
    Month,
}

impl GroupBy {
    pub(crate) fn parse(raw: &str) -> Option<GroupBy> {
        match raw {
            "org" => Some(GroupBy::Org),
            "channel" => Some(GroupBy::Channel),
            "product" => Some(GroupBy::Product),
            "day" => Some(GroupBy::Day),
            "month" => Some(GroupBy::Month),
            _ => None,
        }
    }
}

/// Một dòng báo cáo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SalesRow {
    /// ID nút / mã kênh / ID sản phẩm / `YYYY-MM-DD` / `YYYY-MM`.
    pub key: String,
    pub orders: i64,
    /// Số đơn vị bán (chỉ khi gom theo sản phẩm).
    pub quantity: Option<i64>,
    /// Người mua trả (gồm thuế, sau giảm).
    pub gross: i64,
    pub discount: i64,
    pub tax: i64,
    pub refunded: i64,
}

/// (số đơn, tổng trả, giảm, thuế, đã hoàn, khoá gom).
type GroupRow<K> = (i64, i64, i64, i64, i64, K);

impl OrdersService {
    /// `GET /reports/sales`: một trang.
    ///
    /// - `org` / `channel` / `product`: keyset ngay trong SQL trên tổng của nhóm (`HAVING`, như xếp hạng của
    ///   `analytics`) — tổng trả nhiều nhất trước (`order=asc`, mặc định), cùng
    ///   tổng thì theo khoá; `order=desc` đảo lại. Database chỉ trả `limit + 1` nhóm.
    /// - `day` / `month`: gom trong Rust (hàm ngày tháng khác nhau giữa hai database) rồi `page_of`: số nhóm bị
    ///   chặn theo cấu trúc — khoảng tối đa 366 ngày nên tối đa 367 ngày / 13 tháng; khoá `YYYY-MM-DD` /
    ///   `YYYY-MM` so theo byte đúng thứ tự thời gian.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn sales_report(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        group_by: GroupBy,
        from: Timestamp,
        to: Timestamp,
        currency: Currency,
        page: &PageRequest,
    ) -> Result<Page<SalesRow>, Error> {
        principal.may_attempt(&REPORTS_READ)?;
        if to <= from || to > from + Duration::from_hours(24 * 366) {
            return Err(Error::validation(vec![FieldError::new(
                "to",
                "range",
                "must be after `from`, at most 366 days later",
            )]));
        }
        let scope =
            principal.scope(&REPORTS_READ, OrderRow::ORG_ID, None::<Col<OrderRow, Uuid>>)?;
        // Phạm vi quyền VÀ khoảng thời gian VÀ loại tiền VÀ trạng thái được tính.
        let counted = [
            scope,
            OrderRow::PLACED_AT.gte(from),
            OrderRow::PLACED_AT.lt(to),
            OrderRow::CURRENCY.eq(currency.code().to_owned()),
            !OrderRow::STATUS.is_in(["pending_payment".to_owned(), "cancelled".to_owned()]),
        ];
        let read = tenant.db().read();
        let orders = || {
            counted
                .iter()
                .cloned()
                .fold(read.find::<OrderRow>(), |find, condition: Cond<OrderRow>| {
                    find.filter(condition)
                })
        };
        // `org` / `channel` / `product`: keyset trên tổng của nhóm (`page_ranked`, `HAVING` trong SQL).
        match group_by {
            GroupBy::Org => {
                let found = orders()
                    .select((
                        count::<OrderRow>(),
                        sum(OrderRow::TOTAL_MINOR),
                        sum(OrderRow::DISCOUNT_MINOR),
                        sum(OrderRow::TAX_MINOR),
                        sum(OrderRow::REFUNDED_MINOR),
                        OrderRow::ORG_ID,
                    ))
                    .group_by(OrderRow::ORG_ID)
                    .page_ranked(sum(OrderRow::TOTAL_MINOR), OrderRow::ORG_ID, page)
                    .await?;
                Ok(rows_of(found, |org: Uuid| org.to_string()))
            }
            GroupBy::Channel => {
                let found = orders()
                    .select((
                        count::<OrderRow>(),
                        sum(OrderRow::TOTAL_MINOR),
                        sum(OrderRow::DISCOUNT_MINOR),
                        sum(OrderRow::TAX_MINOR),
                        sum(OrderRow::REFUNDED_MINOR),
                        OrderRow::CHANNEL,
                    ))
                    .group_by(OrderRow::CHANNEL)
                    .page_ranked(sum(OrderRow::TOTAL_MINOR), OrderRow::CHANNEL, page)
                    .await?;
                Ok(rows_of(found, |channel: String| channel))
            }
            GroupBy::Product => {
                let ids = counted
                    .iter()
                    .cloned()
                    .fold(read.sub(OrderRow::ID), |sub, condition| sub.filter(condition));
                let found = read
                    .find::<Line>()
                    .filter(Line::ORDER_ID.in_sub(ids))
                    .select((
                        Line::PRODUCT_ID,
                        count_distinct(Line::ORDER_ID),
                        sum(Line::QUANTITY),
                        sum(Line::TOTAL_MINOR),
                        sum(Line::DISCOUNT_MINOR),
                        sum(Line::TAX_MINOR),
                    ))
                    .group_by(Line::PRODUCT_ID)
                    .page_ranked(sum(Line::TOTAL_MINOR), Line::PRODUCT_ID, page)
                    .await?;
                let data = found
                    .data
                    .into_iter()
                    .map(|(product, orders, quantity, gross, discount, tax)| SalesRow {
                        key: product.to_string(),
                        orders,
                        quantity: Some(quantity),
                        gross,
                        discount,
                        tax,
                        refunded: 0,
                    })
                    .collect();
                Ok(Page { data, pagination: found.pagination })
            }
            GroupBy::Day | GroupBy::Month => {
                let found: Vec<(Timestamp, i64, i64, i64, i64)> = orders()
                    .select((
                        OrderRow::PLACED_AT,
                        OrderRow::TOTAL_MINOR,
                        OrderRow::DISCOUNT_MINOR,
                        OrderRow::TAX_MINOR,
                        OrderRow::REFUNDED_MINOR,
                    ))
                    .all()
                    .await?;
                let format = if group_by == GroupBy::Day { "%Y-%m-%d" } else { "%Y-%m" };
                let mut buckets: BTreeMap<String, SalesRow> = BTreeMap::new();
                for (at, total, discount, tax, refunded) in found {
                    let key = at.format(format).to_string();
                    let row = buckets
                        .entry(key.clone())
                        .or_insert_with(|| SalesRow { key, ..SalesRow::default() });
                    row.orders += 1;
                    row.gross += total;
                    row.discount += discount;
                    row.tax += tax;
                    row.refunded += refunded;
                }
                page_of(buckets.into_values().collect(), |row| row.key.clone(), page)
            }
        }
    }
}

/// Trang dòng báo cáo từ trang nhóm theo nút / kênh.
fn rows_of<K>(found: Page<GroupRow<K>>, key: impl Fn(K) -> String) -> Page<SalesRow> {
    let data = found
        .data
        .into_iter()
        .map(|(orders, gross, discount, tax, refunded, value)| SalesRow {
            key: key(value),
            orders,
            quantity: None,
            gross,
            discount,
            tax,
            refunded,
        })
        .collect();
    Page { data, pagination: found.pagination }
}

/// Cột xuất của danh sách đơn.
const COLUMNS: [&str; 16] = [
    "id",
    "number",
    "org_id",
    "channel",
    "status",
    "payment_status",
    "fulfillment_status",
    "payment_method",
    "currency",
    "subtotal",
    "discount",
    "shipping_fee",
    "tax",
    "total",
    "refunded",
    "placed_at",
];

/// Một dòng xuất (phẳng, tiền là số nguyên đơn vị nhỏ nhất).
#[derive(Debug, Serialize)]
struct ExportRow {
    id: Uuid,
    number: String,
    org_id: Uuid,
    channel: String,
    status: String,
    payment_status: String,
    fulfillment_status: String,
    payment_method: String,
    currency: String,
    subtotal: i64,
    discount: i64,
    shipping_fee: i64,
    tax: i64,
    total: i64,
    refunded: i64,
    placed_at: Timestamp,
}

/// Bộ lọc của xuất đơn: như `GET /api/v1/orders`.
#[derive(Debug, Deserialize)]
struct ExportFilter {
    status: Option<String>,
    payment_status: Option<String>,
    org_id: Option<Uuid>,
    channel: Option<String>,
    number: Option<String>,
}

/// Xuất danh sách đơn theo bộ lọc của `GET /api/v1/orders` (P16): cùng phạm vi `orders.read`.
pub(crate) struct OrderExport(pub Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl ExportSource for OrderExport {
    fn info(&self) -> ExportInfo {
        ExportInfo::new("orders.list_orders", "orders", COLUMNS.to_vec())
    }

    fn permission(&self) -> Permission {
        READ.permission()
    }

    async fn page(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        query: &ExportQuery,
        cursor: Option<String>,
    ) -> Result<ExportPage, Error> {
        let mut query = query.with("limit", "200");
        if let Some(cursor) = cursor {
            query = query.with("cursor", cursor);
        }
        let filter: ExportFilter = query.parse()?;
        let paging: PageQuery = query.parse()?;
        let page = PageRequest::try_from(paging)?;
        let filter = crate::orders_read::OrderFilter {
            status: filter.status,
            payment_status: filter.payment_status,
            org_id: filter.org_id,
            channel: filter.channel,
            number: filter.number,
            ..crate::orders_read::OrderFilter::default()
        };
        let found = self.0.list_orders(tenant, principal, &filter, &page).await?;
        let rows: Vec<ExportRow> = found
            .data
            .into_iter()
            .map(|row| ExportRow {
                id: row.id,
                number: row.number,
                org_id: row.org_id,
                channel: row.channel,
                status: row.status,
                payment_status: row.payment_status,
                fulfillment_status: row.fulfillment_status,
                payment_method: row.payment_method,
                currency: row.currency,
                subtotal: row.subtotal_minor,
                discount: row.discount_minor,
                shipping_fee: row.shipping_fee_minor,
                tax: row.tax_minor,
                total: row.total_minor,
                refunded: row.refunded_minor,
                placed_at: row.placed_at,
            })
            .collect();
        ExportPage::from_json(&rows, &COLUMNS, found.pagination.next_cursor)
    }
}
