//! Đọc đơn: người mua (`/me/orders`, chỉ đơn của mình), nhân viên (`orders.read` theo phạm vi nút),
//! việc thanh toán của đơn (`payment_actions`).

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::line::Model as Line;
use crate::entity::order::Model as Order;
use crate::entity::payment::Model as Payment;
use crate::entity::pickup::Model as Pickup;
use crate::errors;
use crate::permissions::READ;
use crate::service::OrdersService;

/// Đơn kèm dòng và khoản thanh toán.
#[derive(Debug, Clone)]
pub(crate) struct OrderView {
    pub order: Order,
    pub lines: Vec<Line>,
    pub payments: Vec<Payment>,
    /// Nhận tại cửa hàng, khi đã sẵn sàng.
    pub pickup: Option<Pickup>,
    /// Hạn người mua tự huỷ / đổi trả theo chính sách của nút bán (website hiện sẵn).
    pub deadlines: Deadlines,
    /// Kế hoạch trả trước một phần.
    pub advance: Option<crate::entity::advance_plan::Model>,
}

/// Hạn của người mua trên một đơn.
#[derive(Debug, Clone)]
pub(crate) struct Deadlines {
    /// Trạng thái cuối cùng người mua còn tự huỷ được.
    pub buyer_cancel_until: crate::api::OrderStatus,
    /// Người mua huỷ được ngay lúc này không.
    pub buyer_can_cancel: bool,
    /// Hạn yêu cầu đổi trả (khi đã giao).
    pub return_until: Option<Timestamp>,
}

/// Bộ lọc danh sách đơn của nhân viên.
#[derive(Debug, Clone, Default)]
pub(crate) struct OrderFilter {
    pub status: Option<String>,
    pub payment_status: Option<String>,
    pub org_id: Option<Uuid>,
    pub channel: Option<String>,
    pub number: Option<String>,
    pub pickup_org_id: Option<Uuid>,
    /// `ready`, `picked_up`, `expired`.
    pub pickup_status: Option<String>,
}

impl OrdersService {
    pub(crate) async fn order_view(
        &self,
        tenant: &TenantContext,
        row: Order,
    ) -> Result<OrderView, Error> {
        let read = tenant.db().read();
        let lines =
            read.find::<Line>().filter(Line::ORDER_ID.eq(row.id)).order_asc(Line::ID).all().await?;
        let payments = read
            .find::<Payment>()
            .filter(Payment::ORDER_ID.eq(row.id))
            .order_asc(Payment::ID)
            .all()
            .await?;
        let pickup = read.find::<Pickup>().filter(Pickup::ORDER_ID.eq(row.id)).one().await?;
        let policy =
            self.policy(tenant, autoxide_kernel::tenancy::OrgId::from_uuid(row.org_id)).await?;
        let status = crate::api::OrderStatus::parse(&row.status);
        let deadlines = Deadlines {
            buyer_cancel_until: policy.buyer_cancel_until,
            buyer_can_cancel: status.is_some_and(|status| policy.buyer_may_cancel(status)),
            return_until: row
                .delivered_at
                .filter(|_| row.status != crate::api::OrderStatus::Cancelled.as_str())
                .map(|at| at + Duration::from_hours(24 * policy.return_window_days)),
        };
        let advance = self.advance_plan(&read, row.id).await?;
        Ok(OrderView { order: row, lines, payments, pickup, deadlines, advance })
    }

    /// Đơn `id` của người mua `buyer` (đơn của người khác: 404).
    pub(crate) async fn my_order(
        &self,
        tenant: &TenantContext,
        buyer: Uuid,
        id: Uuid,
    ) -> Result<OrderView, Error> {
        let row = self.order(tenant, id).await?;
        if row.buyer_user_id != Some(buyer) {
            return Err(errors::order_not_found());
        }
        self.order_view(tenant, row).await
    }

    /// Một trang đơn của người mua `buyer`, mới trước (mặc định).
    pub(crate) async fn my_orders(
        &self,
        tenant: &TenantContext,
        buyer: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Order>, Error> {
        tenant
            .db()
            .read()
            .find::<Order>()
            .filter(Order::BUYER_USER_ID.eq(Some(buyer)))
            .page(Order::ID, page)
            .await
    }

    /// Đơn `id` trong phạm vi `orders.read` của nhân viên.
    pub(crate) async fn staff_order(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<OrderView, Error> {
        // Không có quyền đọc đơn ở đâu cả: 403 trước khi tìm đơn (không lộ đơn có hay không).
        principal.may_attempt(&READ)?;
        let row = self.order(tenant, id).await?;
        let target = OrgTarget::unowned(OrgId::from_uuid(row.org_id));
        principal.require_at(&tenant.db().read(), &READ, target).await?;
        self.order_view(tenant, row).await
    }

    /// Một trang đơn trong phạm vi `orders.read`.
    pub(crate) async fn list_orders(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &OrderFilter,
        page: &PageRequest,
    ) -> Result<Page<Order>, Error> {
        let scope = principal.scope(&READ, Order::ORG_ID, None::<Col<Order, Uuid>>)?;
        let read = tenant.db().read();
        // Phạm vi quyền VÀ từng bộ lọc (mỗi điều kiện một `filter`).
        let mut select = read.find::<Order>().filter(scope);
        if let Some(status) = &filter.status {
            select = select.filter(Order::STATUS.eq(status.clone()));
        }
        if let Some(status) = &filter.payment_status {
            select = select.filter(Order::PAYMENT_STATUS.eq(status.clone()));
        }
        if let Some(org) = filter.org_id {
            select = select.filter(Order::ORG_ID.eq(org));
        }
        if let Some(channel) = &filter.channel {
            select = select.filter(Order::CHANNEL.eq(channel.clone()));
        }
        if let Some(number) = &filter.number {
            select = select.filter(Order::NUMBER.eq(number.clone()));
        }
        if let Some(org) = filter.pickup_org_id {
            select = select.filter(Order::PICKUP_ORG_ID.eq(Some(org)));
        }
        if let Some(status) = &filter.pickup_status {
            // Đơn có dòng `orders_pickups` mang trạng thái này (bảng của chính module).
            let ids = read.sub(Pickup::ORDER_ID).filter(Pickup::STATUS.eq(status.clone()));
            select = select.filter(Order::ID.in_sub(ids));
        }
        select.page(Order::ID, page).await
    }
}

/// `Orders` cho module khác (bước 46–49): cùng dữ liệu với REST.
#[autoxide_kernel::async_trait]
impl crate::api::Orders for OrdersService {
    async fn find(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<crate::api::OrderSummary>, Error> {
        let Some(row) = tenant.db().read().find::<Order>().filter(Order::ID.eq(id)).one().await?
        else {
            return Ok(None);
        };
        let view = self.order_view(tenant, row).await?;
        summary(view).map(Some)
    }

    async fn delivered_lines(
        &self,
        tenant: &TenantContext,
        buyer: Uuid,
        variant_id: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read();
        let delivered = read
            .sub(Order::ID)
            .filter(Order::BUYER_USER_ID.eq(Some(buyer)))
            .filter(Order::STATUS.is_in(["delivered".to_owned(), "completed".to_owned()]));
        let lines: Vec<(Uuid,)> = read
            .find::<Line>()
            .filter(Line::VARIANT_ID.eq(variant_id))
            .filter(Line::ORDER_ID.in_sub(delivered))
            .select((Line::ID,))
            .all()
            .await?;
        Ok(lines.into_iter().map(|(id,)| id).collect())
    }
}

fn summary(view: OrderView) -> Result<crate::api::OrderSummary, Error> {
    use autoxide_kernel::money::Money;
    let row = &view.order;
    let money = |minor: i64| Money::from_columns(minor, &row.currency);
    let lines = view
        .lines
        .iter()
        .map(|line| {
            // Kiểu `#[non_exhaustive]` của chính crate: dựng trực tiếp được.
            Ok(crate::api::OrderLineSummary {
                id: line.id,
                variant_id: line.variant_id,
                product_id: line.product_id,
                category_id: line.category_id,
                seller_org_id: OrgId::from_uuid(line.seller_org_id),
                quantity: line.quantity,
                net: money(line.total_minor)?,
                tax: money(line.tax_minor)?,
                returned_quantity: line.returned_quantity,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let status = crate::api::OrderStatus::parse(&row.status)
        .ok_or_else(|| Error::internal(format!("unknown order status `{}`", row.status)))?;
    let funds_flow = crate::api::FundsFlow::parse(&row.funds_flow)
        .ok_or_else(|| Error::internal(format!("unknown funds flow `{}`", row.funds_flow)))?;
    Ok(crate::api::OrderSummary {
        id: row.id,
        tenant_id: autoxide_kernel::tenancy::TenantId::from_uuid(row.tenant_id.as_uuid()),
        org_id: OrgId::from_uuid(row.org_id),
        number: row.number.clone(),
        buyer_user_id: row.buyer_user_id,
        channel: row.channel.clone(),
        status,
        funds_flow,
        total: money(row.total_minor)?,
        placed_at: row.placed_at,
        lines,
        attribution: row.attribution.as_deref().and_then(|raw| serde_json::from_str(raw).ok()),
    })
}
