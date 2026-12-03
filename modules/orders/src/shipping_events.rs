//! Nghe event vận đơn của `shipping` (bước 44, `Subscription::optional`: chưa cài thì thôi) và đổi
//! trạng thái đơn qua máy trạng thái: đã lấy hàng → `shipping`, đã giao → `delivered`, giao hỏng /
//! hàng hoàn → `delivery_failed`; tiền COD hãng đã thu → đơn đã thu. Event tới hai lần hay sai thứ
//! tự (đã giao tới trước đã lấy hàng) không làm sai: chuyển tới trạng thái đang có là không làm gì,
//! chuyển không có trong bảng bị bỏ qua (ghi log).

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler, Subscription};
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_shipping::api::{Direction, ShipmentEvent, ShipmentStatus, events as names};
use uuid::Uuid;

use crate::api::OrderStatus;
use crate::entity::fulfillment::Model as Fulfillment;
use crate::entity::line::Model as Line;
use crate::entity::order::Model as Order;
use crate::entity::payment::Model as Payment;
use crate::lifecycle::{self, Cause, Transition};
use crate::payments::{self, Method};
use crate::service::OrdersService;

pub(crate) fn subscriptions(service: &Arc<OrdersService>) -> Vec<Subscription> {
    let listener = Arc::new(ShippingEvents(service.clone()));
    [
        names::SHIPMENT_STATUS_CHANGED,
        names::SHIPMENT_DELIVERED,
        names::SHIPMENT_DELIVERY_FAILED,
        names::SHIPMENT_RETURNED,
        names::COD_COLLECTED,
    ]
    .into_iter()
    .map(|name| Subscription::optional(name, listener.clone()))
    .collect()
}

struct ShippingEvents(Arc<OrdersService>);

/// Trạng thái đơn ứng với trạng thái vận đơn (chiều giao đi).
fn target(status: ShipmentStatus) -> Option<OrderStatus> {
    match status {
        ShipmentStatus::PickedUp
        | ShipmentStatus::InTransit
        | ShipmentStatus::OutForDelivery
        | ShipmentStatus::ReadyForPickup => Some(OrderStatus::Shipping),
        ShipmentStatus::Delivered | ShipmentStatus::PickedUpByBuyer => Some(OrderStatus::Delivered),
        ShipmentStatus::DeliveryFailed | ShipmentStatus::Returning | ShipmentStatus::Returned => {
            Some(OrderStatus::DeliveryFailed)
        }
        _ => None,
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for ShippingEvents {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Ok(shipment) = serde_json::from_value::<ShipmentEvent>(event.payload["after"].clone())
        else {
            tracing::warn!(event_id = %event.id, event = %event.name, "shipment event without the fields orders reads; ignored");
            return Ok(());
        };
        if shipment.direction != Direction::Outbound {
            return Ok(());
        }
        let tenant = &event.tenant;
        if event.name == names::COD_COLLECTED {
            if let Some(amount) = shipment.cod_amount {
                return self
                    .0
                    .cod_collected(tenant, shipment.order_id, &shipment.request_key, amount)
                    .await;
            }
            return Ok(());
        }
        let Some(to) = target(shipment.status) else { return Ok(()) };
        self.0.follow_shipment(tenant, shipment.order_id, &shipment.request_key, to).await
    }
}

impl OrdersService {
    /// Đưa đơn tới `to` theo vận đơn `request_key`; đi qua các bước trung gian của bảng
    /// (`confirmed` → `preparing` → `shipping` → `delivered`), ghi đủ lịch sử từng bước. Giao nhiều
    /// lần: lần giao tới tay người mua mà còn đơn vị chưa giao thì đơn dừng ở `shipping`.
    pub(crate) async fn follow_shipment(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        request_key: &str,
        to: OrderStatus,
    ) -> Result<(), Error> {
        let (db, outbox) = (tenant.db(), &self.outbox);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let mut current = match lifecycle::lock(&transaction, order_id).await {
                Ok(current) => current,
                // Vận đơn không thuộc đơn nào của `orders` (tạo tay ở `shipping`).
                Err(error) if error.code() == "orders.order_not_found" => return Ok(()),
                Err(error) => return Err(error),
            };
            let complete = self
                .note_fulfillment(&transaction, tenant, order_id, current.org_id, request_key, to)
                .await?;
            let to =
                if to == OrderStatus::Delivered && !complete { OrderStatus::Shipping } else { to };
            for step in path(&current.status, to) {
                let transition = Transition::new(step, Cause::Shipping, Actor::system());
                lifecycle::apply(
                    &transaction,
                    tenant,
                    outbox,
                    current.clone(),
                    &transition,
                    |update| update,
                )
                .await?;
                current = lifecycle::lock(&transaction, order_id).await?;
            }
            transaction.commit().await?;
            Ok(())
        })
        .await
    }

    /// Hãng đã thu tiền COD của đơn: ghi đã thu (một lần).
    pub(crate) async fn cod_collected(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        request_key: &str,
        amount: Money,
    ) -> Result<(), Error> {
        let db = tenant.db();
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let current = match lifecycle::lock(&transaction, order_id).await {
                Ok(current) => current,
                Err(error) if error.code() == "orders.order_not_found" => return Ok(()),
                Err(error) => return Err(error),
            };
            let Some(row) = transaction
                .find::<Payment>()
                .filter(Payment::ORDER_ID.eq(order_id))
                .filter(Payment::STATUS.eq(payments::PENDING.to_owned()))
                .all()
                .await?
                .into_iter()
                .find(|row| Method::parse(&row.method) == Method::Cod)
            else {
                return Ok(());
            };
            // Giao nhiều lần: mỗi lần hãng thu một phần, ghi vào lần giao của nó (event tới lại
            // không cộng hai lần); đủ số phải thu thì khoản COD xong.
            let delivery = transaction
                .find::<Fulfillment>()
                .filter(Fulfillment::ORDER_ID.eq(order_id))
                .filter(Fulfillment::REQUEST_KEY.eq(request_key.to_owned()))
                .one()
                .await?;
            // Vận đơn không ứng với lần giao nào (đơn giao một lần, không chia): tiền COD hãng
            // thu là cho cả đơn — khoản COD xong ngay lần đầu, nên event tới lại không còn khoản
            // `pending` nào để cộng thêm.
            let whole_order = delivery.is_none();
            if let Some(delivery) = delivery {
                if delivery.cod_collected_minor.is_some() {
                    return Ok(());
                }
                transaction
                    .update::<Fulfillment>()
                    .set(Fulfillment::COD_COLLECTED_MINOR, Some(amount.minor()))
                    .filter(Fulfillment::ID.eq(delivery.id))
                    .exec()
                    .await?;
            }
            let lines =
                transaction.find::<Line>().filter(Line::ORDER_ID.eq(order_id)).all().await?;
            let due = current.total_minor - crate::fulfillments::cancelled_value(&lines)?;
            let paid_minor = current.paid_minor + amount.minor();
            let fully = paid_minor >= due;
            let now = crate::service::now();
            if fully || whole_order {
                transaction
                    .update::<Payment>()
                    .set(Payment::STATUS, payments::SUCCEEDED.to_owned())
                    .set(Payment::SUCCEEDED_AT, Some(now))
                    .set(Payment::UPDATED_AT, now)
                    .filter(Payment::ID.eq(row.id))
                    .exec()
                    .await?;
            }
            // Dòng đơn đã khoá (`lock`): cộng trên giá trị vừa đọc như trước.
            transaction
                .update::<Order>()
                .set(Order::PAID_MINOR, paid_minor)
                .set(
                    Order::PAYMENT_STATUS,
                    if fully { payments::PAID } else { payments::PARTIALLY_PAID }.to_owned(),
                )
                .set(Order::UPDATED_AT, now)
                .filter(Order::ID.eq(current.id))
                .exec()
                .await?;
            transaction.commit().await?;
            Ok(())
        })
        .await
    }
}

/// Các bước của bảng chuyển từ `from` tới `to` theo đường giao hàng; rỗng khi đã tới hay không đi
/// được (đơn đã huỷ / hoàn tất).
fn path(from: &str, to: OrderStatus) -> Vec<OrderStatus> {
    use OrderStatus::{Confirmed, Delivered, DeliveryFailed, Preparing, Shipping};
    let Some(from) = OrderStatus::parse(from) else { return Vec::new() };
    let road = [Confirmed, Preparing, Shipping, Delivered];
    match (from, to) {
        (DeliveryFailed, Shipping | Delivered) => {
            let mut steps = vec![Shipping];
            if to == Delivered {
                steps.push(Delivered);
            }
            steps
        }
        (Confirmed | Preparing | Shipping, DeliveryFailed) => {
            let mut steps: Vec<OrderStatus> = road
                .iter()
                .copied()
                .skip_while(|step| *step != from)
                .skip(1)
                .take_while(|step| *step != Delivered)
                .collect();
            if !steps.contains(&Shipping) && from != Shipping {
                steps.push(Shipping);
            }
            steps.retain(|step| *step != from);
            steps.push(DeliveryFailed);
            steps
        }
        _ => {
            let Some(start) = road.iter().position(|step| *step == from) else { return Vec::new() };
            let Some(end) = road.iter().position(|step| *step == to) else { return Vec::new() };
            if end <= start { Vec::new() } else { road[start + 1..=end].to_vec() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::path;
    use crate::api::OrderStatus::*;

    #[test]
    fn duong_di_cua_don_theo_van_don() {
        assert_eq!(path("confirmed", Delivered), vec![Preparing, Shipping, Delivered]);
        assert_eq!(path("preparing", Shipping), vec![Shipping]);
        assert_eq!(path("shipping", Shipping), vec![]);
        assert_eq!(path("delivered", Shipping), vec![]);
        assert_eq!(path("shipping", DeliveryFailed), vec![DeliveryFailed]);
        assert_eq!(path("preparing", DeliveryFailed), vec![Shipping, DeliveryFailed]);
        assert_eq!(path("delivery_failed", Delivered), vec![Shipping, Delivered]);
        assert_eq!(path("cancelled", Delivered), vec![]);
    }
}
