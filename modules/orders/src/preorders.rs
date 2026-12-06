//! Hàng đặt trước: nghe `inventory.preorder_allocated`
//! (hàng về được chia cho dòng → giao được), `catalog.preorder_date_changed` (ngày giao dời muộn hơn
//! ngày đã hứa → báo người mua, cho huỷ miễn phí) và biến thể đặt trước bị tắt / xoá (người bán ngừng
//! bán → huỷ phần chưa có hàng, hoàn tiền tự động).

use autoxide_kernel::time::Date;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler, Subscription};
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::Value;
use uuid::Uuid;

use crate::api::OrderStatus;
use crate::entity::line::{self, Model as Line};
use crate::entity::order::Model as Order;
use crate::events::{
    CancelledLine, PreorderCancelled, PreorderCancelledSnapshot, PreorderDelayed,
    PreorderDelayedSnapshot,
};
use crate::lifecycle::{self, Applied, Cause, Transition};
use crate::service::OrdersService;

/// `inventory` chia hàng về cho một dòng đặt trước.
pub(crate) const PREORDER_ALLOCATED: &str = autoxide_inventory::api::events::PREORDER_ALLOCATED;
/// `catalog` dời ngày giao dự kiến của biến thể đặt trước (`before` / `after`: biến thể).
pub(crate) const PREORDER_DATE_CHANGED: &str = "catalog.preorder_date_changed";
const VARIANT_UPDATED: &str = autoxide_catalog::api::events::VARIANT_UPDATED;
const VARIANT_DELETED: &str = autoxide_catalog::api::events::VARIANT_DELETED;

/// Trạng thái đơn còn chờ hàng đặt trước.
const WAITING: [&str; 5] =
    ["pending_payment", "confirmed", "preparing", "shipping", "delivery_failed"];

pub(crate) fn subscriptions(service: &Arc<OrdersService>) -> Vec<Subscription> {
    let listener = Arc::new(PreorderEvents(service.clone()));
    [PREORDER_ALLOCATED, PREORDER_DATE_CHANGED, VARIANT_UPDATED, VARIANT_DELETED]
        .into_iter()
        .map(|name| Subscription::optional(name, listener.clone()))
        .collect()
}

struct PreorderEvents(Arc<OrdersService>);

fn uuid_at(value: &Value, key: &str) -> Option<Uuid> {
    value[key].as_str().and_then(|raw| raw.parse().ok())
}

#[autoxide_kernel::async_trait]
impl EventHandler for PreorderEvents {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let (before, after) = (&event.payload["before"], &event.payload["after"]);
        let tenant = &event.tenant;
        match event.name.as_str() {
            PREORDER_ALLOCATED => {
                let (Some(order), Some(key), Some(total)) = (
                    uuid_at(after, "order_id"),
                    after["line_key"].as_str(),
                    after["allocated_quantity"].as_i64(),
                ) else {
                    return Ok(());
                };
                self.0
                    .preorder_allocated(
                        tenant,
                        order,
                        key,
                        total,
                        uuid_at(after, "warehouse_org_id"),
                    )
                    .await
            }
            PREORDER_DATE_CHANGED => {
                let (Some(variant), Some(day)) = (
                    uuid_at(after, "id"),
                    after["preorder_available_on"].as_str().and_then(|day| day.parse().ok()),
                ) else {
                    return Ok(());
                };
                self.0.preorder_delayed(tenant, variant, day).await
            }
            VARIANT_UPDATED => {
                // Chỉ lúc biến thể đặt trước đang bán bị tắt (catalog đòi `catalog.preorders.stop` đúng lúc này); sửa
                // biến thể đã tắt từ trước không huỷ hay hoàn gì thêm.
                let stopped = before["sale_mode"] == "preorder"
                    && before["active"] == true
                    && after["active"] == false;
                match (stopped, uuid_at(after, "id")) {
                    (true, Some(variant)) => self.0.preorder_stopped(tenant, variant).await,
                    _ => Ok(()),
                }
            }
            VARIANT_DELETED => {
                let was_preorder = before["sale_mode"] == "preorder";
                match (was_preorder, uuid_at(before, "id")) {
                    (true, Some(variant)) => self.0.preorder_stopped(tenant, variant).await,
                    _ => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }
}

/// Đơn vị đặt trước của dòng chưa có hàng và chưa huỷ.
fn unallocated(line: &line::Model) -> i64 {
    (line.quantity - line.cancelled_quantity - line.allocated_quantity).max(0)
}

/// Dòng đặt trước bị dời muộn hơn ngày đã hứa mà còn phần chưa có hàng.
pub(crate) fn delayed(line: &line::Model) -> bool {
    line.sale_mode == "preorder"
        && unallocated(line) > 0
        && match (line.preorder_delayed_to, line.preorder_available_on) {
            (Some(new), Some(promised)) => new > promised,
            (Some(_), None) => true,
            _ => false,
        }
}

impl OrdersService {
    async fn preorder_allocated(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        line_key: &str,
        allocated: i64,
        warehouse: Option<Uuid>,
    ) -> Result<(), Error> {
        // Một câu, trong transaction ghi ngắn (trước đây tự commit).
        let transaction = tenant.db().begin_write().await?;
        let mut update = transaction
            .update::<Line>()
            .set(Line::ALLOCATED_QUANTITY, allocated)
            .filter(Line::ORDER_ID.eq(order_id))
            .filter(Line::LINE_KEY.eq(line_key.to_owned()))
            // Event cũ tới sau không lùi số đã chia.
            .filter(Line::ALLOCATED_QUANTITY.lt(allocated));
        if let Some(warehouse) = warehouse {
            update = update.set(Line::WAREHOUSE_ORG_ID, Some(warehouse));
        }
        update.exec().await?;
        transaction.commit().await?;
        // Trả trước một phần: hàng đặt trước về đủ → yêu cầu phần còn lại.
        self.request_balance(tenant, order_id).await
    }

    /// Dòng đặt trước đang chờ của biến thể `variant`.
    async fn waiting_lines(
        &self,
        tenant: &TenantContext,
        variant: Uuid,
    ) -> Result<Vec<Line>, Error> {
        let read = tenant.db().read();
        let waiting = read
            .sub(Order::ID)
            .filter(Order::STATUS.is_in(WAITING.iter().map(|status| (*status).to_owned())));
        let lines = read
            .find::<Line>()
            .filter(Line::VARIANT_ID.eq(variant))
            .filter(Line::SALE_MODE.eq("preorder".to_owned()))
            .filter(Line::ORDER_ID.in_sub(waiting))
            .all()
            .await?;
        Ok(lines.into_iter().filter(|line| unallocated(line) > 0).collect())
    }

    /// Ngày giao của biến thể đặt trước đổi thành `day`: dòng đang chờ nhận ngày mới; muộn hơn
    /// ngày đã hứa (chụp lúc đặt) → `orders.preorder_delayed` (người mua được huỷ miễn phí).
    async fn preorder_delayed(
        &self,
        tenant: &TenantContext,
        variant: Uuid,
        day: Date,
    ) -> Result<(), Error> {
        for line in self.waiting_lines(tenant, variant).await? {
            if line.preorder_delayed_to == Some(day) {
                continue;
            }
            let row = self.order(tenant, line.order_id).await?;
            let later = line.preorder_available_on.is_none_or(|promised| day > promised);
            let (db, outbox) = (tenant.db(), &self.outbox);
            let line = &line;
            let row = &row;
            db.write_with_retry(move || async move {
                let transaction = db.begin_write().await?;
                transaction
                    .update::<Line>()
                    .set(Line::PREORDER_DELAYED_TO, Some(day))
                    .filter(Line::ID.eq(line.id))
                    .exec()
                    .await?;
                if later {
                    let event = PreorderDelayed(Change::created(PreorderDelayedSnapshot {
                        order_id: row.id,
                        tenant_id: row.tenant_id.as_uuid(),
                        org_id: row.org_id,
                        channel: row.channel.clone(),
                        number: row.number.clone(),
                        buyer_user_id: row.buyer_user_id,
                        line_id: line.id,
                        variant_id: line.variant_id,
                        sku: line.sku.clone(),
                        promised_on: line.preorder_available_on,
                        expected_on: day,
                        free_cancellation: true,
                    }));
                    outbox
                        .record(&transaction, tenant, Actor::system(), subject(row.id), &event)
                        .await?;
                }
                transaction.commit().await?;
                Ok(())
            })
            .await?;
        }
        Ok(())
    }

    /// Người bán ngừng bán đặt trước biến thể `variant`: đơn chỉ còn chờ hàng này thì huỷ cả đơn
    /// và hoàn tiền; đơn có phần khác thì huỷ phần chưa có hàng và hoàn phần tiền của nó.
    async fn preorder_stopped(&self, tenant: &TenantContext, variant: Uuid) -> Result<(), Error> {
        for line in self.waiting_lines(tenant, variant).await? {
            self.cancel_preorder_lines(
                tenant,
                line.order_id,
                &[line.id],
                "preorder_stopped",
                LineCancel::default(),
            )
            .await?;
        }
        Ok(())
    }

    /// Huỷ phần đặt trước chưa có hàng của các dòng `line_ids` của đơn `order_id` (lý do `reason`)
    /// và hoàn tiền tương ứng. Đơn chưa giao gì và không còn gì khác để giao → huỷ cả đơn.
    pub(crate) async fn cancel_preorder_lines(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        line_ids: &[Uuid],
        reason: &str,
        cancel: LineCancel,
    ) -> Result<(), Error> {
        let (db, outbox) = (tenant.db(), &self.outbox);
        let outcome = db
            .write_with_retry(move || async move {
                let transaction = db.begin_write().await?;
                let current = lifecycle::lock(&transaction, order_id).await?;
                if !WAITING.contains(&current.status.as_str()) {
                    return Ok(Outcome::Nothing);
                }
                let lines =
                    transaction.find::<Line>().filter(Line::ORDER_ID.eq(order_id)).all().await?;
                let rows = crate::fulfillments::fulfillments_of(&transaction, order_id).await?;
                let cancelling: Vec<(&Line, i64)> = lines
                    .iter()
                    .filter(|line| line_ids.contains(&line.id) && line.sale_mode == "preorder")
                    .map(|line| {
                        let units = if cancel.allocated_too {
                            line.quantity - line.cancelled_quantity
                        } else {
                            unallocated(line)
                        };
                        (line, units)
                    })
                    .filter(|(_, units)| *units > 0)
                    .collect();
                if cancelling.is_empty() {
                    return Ok(Outcome::Nothing);
                }
                // Còn gì khác để giao (hay đã giao) thì chỉ huỷ phần này.
                let others_left = lines.iter().any(|line| {
                    line.requires_shipping
                        && line.quantity
                            - line.cancelled_quantity
                            - cancelling
                                .iter()
                                .find(|(cancelled, _)| cancelled.id == line.id)
                                .map_or(0, |(_, units)| *units)
                            > 0
                });
                let cancellable = matches!(
                    OrderStatus::parse(&current.status),
                    Some(
                        OrderStatus::PendingPayment
                            | OrderStatus::Confirmed
                            | OrderStatus::Preparing
                    )
                );
                if !others_left && rows.is_empty() && cancellable {
                    let transition =
                        Transition::new(OrderStatus::Cancelled, Cause::System, Actor::system())
                            .reason(reason)
                            .refund_paid(cancel.keep);
                    let note = transition.reason.clone();
                    let applied = lifecycle::apply(
                        &transaction,
                        tenant,
                        outbox,
                        current,
                        &transition,
                        |update| update.set(Order::CANCEL_REASON, note),
                    )
                    .await?;
                    transaction.commit().await?;
                    return Ok(if matches!(applied, Applied::Changed) {
                        Outcome::OrderCancelled
                    } else {
                        Outcome::Nothing
                    });
                }
                let mut value = 0;
                // Đơn trả trước một phần chưa trả phần còn lại: chỉ phần trả trước của dòng là đã thu.
                let mut advance_value = 0;
                let plan = self.advance_plan(&transaction, order_id).await?;
                let partial = crate::advance_flow::preorder_blocked(plan.as_ref());
                let mut cancelled = Vec::new();
                for (line, units) in &cancelling {
                    // Dòng đơn đã khoá (`lock`), và câu chỉ ghi khi số đã huỷ còn như lúc đọc.
                    transaction
                        .update::<Line>()
                        .set(Line::CANCELLED_QUANTITY, line.cancelled_quantity + units)
                        .filter(Line::ID.eq(line.id))
                        .filter(Line::CANCELLED_QUANTITY.eq(line.cancelled_quantity))
                        .exec()
                        .await?;
                    let share = i128::from(line.total_minor) * i128::from(*units)
                        / i128::from(line.quantity.max(1));
                    value += i64::try_from(share).map_err(Error::internal)?;
                    let advance = i128::from(line.advance_minor.unwrap_or(0)) * i128::from(*units)
                        / i128::from(line.quantity.max(1));
                    advance_value += i64::try_from(advance).map_err(Error::internal)?;
                    cancelled.push(CancelledLine {
                        line_id: line.id,
                        variant_id: line.variant_id,
                        quantity: *units,
                        line_key: line.line_key.clone(),
                    });
                }
                let event = PreorderCancelled(Change::created(PreorderCancelledSnapshot {
                    order_id: current.id,
                    tenant_id: current.tenant_id.as_uuid(),
                    org_id: current.org_id,
                    channel: current.channel.clone(),
                    buyer_user_id: current.buyer_user_id,
                    reason: reason.to_owned(),
                    lines: cancelled,
                    amount: Money::from_columns(value, &current.currency)?,
                }));
                outbox
                    .record(&transaction, tenant, Actor::system(), subject(order_id), &event)
                    .await?;
                let owed = if partial { advance_value } else { value };
                let refundable = (current.paid_minor - current.refunded_minor).min(owed);
                // Lượt hoàn ghi cùng transaction huỷ dòng: gọi lại sau lỗi gửi không còn gì để huỷ, nhưng lượt hoàn
                // đã có và được gửi lại.
                let refund = (refundable - cancel.keep).max(0);
                if refund > 0 {
                    // Mã theo dòng, số đã huỷ trước đó và số huỷ lần này: huỷ thêm cùng dòng sau đó là lượt hoàn mới.
                    let parts: Vec<String> = cancelling
                        .iter()
                        .map(|(line, units)| {
                            format!("{}@{}+{units}", line.id, line.cancelled_quantity)
                        })
                        .collect();
                    // Băm ngắn (160 bit) để `<base>:<khoản>` vừa giới hạn 100 ký tự của mã tham chiếu.
                    let digest = autoxide_kernel::secret::sha256(&format!(
                        "orders:{order_id}:{reason}:{}",
                        parts.join(",")
                    ));
                    let base = format!("orders:{}", digest.get(..40).unwrap_or(&digest));
                    crate::refunds::reserve_share(
                        &transaction,
                        tenant,
                        &current,
                        refund,
                        reason,
                        &base,
                    )
                    .await?;
                }
                transaction.commit().await?;
                Ok(Outcome::LinesCancelled { refundable })
            })
            .await?;
        // Cả khi không còn gì để huỷ (gọi lại sau lỗi): gửi lại lượt hoàn còn `pending` của đơn.
        self.send_order_refunds(tenant, order_id).await?;
        match outcome {
            Outcome::OrderCancelled => self.post_retention(tenant, order_id, cancel.keep).await,
            Outcome::LinesCancelled { refundable } if refundable > 0 => {
                self.post_retention(tenant, order_id, cancel.keep).await
            }
            _ => Ok(()),
        }
    }
}

/// Cách huỷ dòng đặt trước.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LineCancel {
    /// Huỷ cả phần đã chia hàng (quá hạn trả phần còn lại), không chỉ phần chưa có hàng.
    pub allocated_too: bool,
    /// Giữ lại chừng này của phần trả trước (người mua huỷ sau mốc chốt, theo điều kiện đã chụp).
    pub keep: i64,
}

enum Outcome {
    Nothing,
    OrderCancelled,
    LinesCancelled { refundable: i64 },
}

fn subject(order_id: Uuid) -> Option<String> {
    Some(format!("orders.order:{order_id}"))
}
