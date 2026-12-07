//! Vòng đời đơn (mục 4 của bước 45): nhân viên chuyển trạng thái, người mua tự huỷ theo chính sách
//! (`orders.buyer_cancel_until`), yêu cầu vận đơn (event `orders.fulfillment_requested` cho
//! `shipping`), hoàn tất khi hết hạn đổi trả, huỷ đơn cửa hàng không nhận kịp
//! (`orders.acceptance_hours`), hoãn hoàn tất (`OrderHolds`), hoàn tiền khi huỷ đơn đã thu. Mọi lần
//! đổi `status` đi qua `lifecycle::apply`.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{AllTenants, Col, Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;
use uuid::Uuid;

use crate::api::OrderStatus;
use crate::entity::completion_hold::Model as CompletionHold;
use crate::entity::line::Model as Line;
use crate::entity::order::{self, Model as Order};
use crate::entity::payment::{self, Model as Payment};
use crate::errors;
use crate::jobs::BATCH;
use crate::lifecycle::{Applied, Cause, Transition};
use crate::payments::{self, Method};
use crate::permissions::{MANAGE, REFUND};
use crate::service::OrdersService;

/// Trạng thái nhân viên được chuyển tay (xác nhận do thanh toán, hoàn tất do job).
const STAFF_TARGETS: [OrderStatus; 5] = [
    OrderStatus::Preparing,
    OrderStatus::Shipping,
    OrderStatus::Delivered,
    OrderStatus::DeliveryFailed,
    OrderStatus::Cancelled,
];

/// Huỷ đơn đã trả tiền (là hoàn tiền) có được làm qua đường này không.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refunds {
    /// Được, khi người gọi có `orders.refund` ở nút của đơn (REST, tool `orders.cancel_order`).
    Allowed,
    /// Không: tool `orders.transition_order` khai `orders.manage`, nên người duyệt bước của luật tự động chỉ cần
    /// quyền đó — việc trả tiền đi tool `orders.cancel_order` khai `orders.refund`.
    OtherTool,
}

/// Một lần nhân viên chuyển trạng thái đơn: đích, lý do, `updated_at` người gọi đã đọc (`If-Match`), và có được
/// hoàn tiền khi huỷ đơn đã trả không.
#[derive(Debug, Clone)]
pub(crate) struct StaffMove {
    pub(crate) to: OrderStatus,
    pub(crate) reason: Option<String>,
    pub(crate) expected: Option<Timestamp>,
    pub(crate) refunds: Refunds,
}

impl OrdersService {
    /// Nhân viên chuyển đơn `id` sang `to` (`orders.manage` ở nút của đơn; huỷ đơn đã trả tiền cần thêm
    /// `orders.refund`). `expected`: `updated_at`
    /// người gọi đã đọc (`If-Match`); khác → 412.
    pub(crate) async fn staff_transition(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: StaffMove,
    ) -> Result<order::Model, Error> {
        let StaffMove { to, reason, expected, refunds } = change;
        principal.require(&MANAGE)?;
        let row = self.order(tenant, id).await?;
        let target = OrgTarget::new(OrgId::from_uuid(row.org_id), None);
        principal.require_at(&tenant.db().read(), &MANAGE, target).await?;
        if !STAFF_TARGETS.contains(&to) {
            let from = OrderStatus::parse(&row.status).unwrap_or(OrderStatus::Cancelled);
            return Err(errors::invalid_transition(from, to));
        }
        let mut transition = Transition::new(to, Cause::Staff, Actor::user(principal.user_id()));
        if let Some(reason) = reason {
            transition = transition.reason(reason);
        }
        if to == OrderStatus::Cancelled {
            transition = transition.refund_paid(0);
        }
        // Huỷ đơn đã trả tiền là hoàn tiền: cần cả `orders.refund` ở nút của đơn (rủi ro tiền, step-up) — quyền chuyển
        // trạng thái hằng ngày không đủ. Kiểm trước theo dòng vừa đọc, kiểm lại trên dòng đã khoá (đơn vừa được trả).
        let cancelling = to == OrderStatus::Cancelled;
        let may_refund = cancelling
            && refunds == Refunds::Allowed
            && principal.require(&REFUND).is_ok()
            && principal.require_at(&tenant.db().read(), &REFUND, target).await.is_ok();
        if cancelling && row.paid_minor > row.refunded_minor {
            if refunds == Refunds::OtherTool {
                return Err(errors::cancel_paid_other_tool());
            }
            principal.require(&REFUND)?;
            principal.require_at(&tenant.db().read(), &REFUND, target).await?;
        }
        // Huỷ đơn đã trả tiền là hoàn tiền: AI agent không làm được qua đường này (lệnh hoàn tiền riêng chờ người
        // duyệt), kiểm trên dòng đã khoá.
        let agent = principal.actor_kind() == autoxide_kernel::access::ActorKind::Agent;
        let check = move |current: &order::Model| -> Result<bool, Error> {
            match expected {
                Some(version) if version != current.updated_at => {
                    Err(autoxide_kernel::version::changed())
                }
                _ if agent
                    && to == OrderStatus::Cancelled
                    && current.paid_minor > current.refunded_minor =>
                {
                    Err(errors::agent_cannot_refund())
                }
                _ if !may_refund && cancelling && current.paid_minor > current.refunded_minor => {
                    Err(match refunds {
                        Refunds::OtherTool => errors::cancel_paid_other_tool(),
                        Refunds::Allowed => errors::cancel_needs_refund(),
                    })
                }
                _ => Ok(true),
            }
        };
        self.transition_if(tenant, id, &transition, &check).await?;
        if to == OrderStatus::Cancelled {
            // Cả khi đơn đã huỷ từ trước (gọi lại sau lỗi): gửi lại lượt hoàn còn `pending`.
            self.send_order_refunds(tenant, id).await?;
        }
        self.order(tenant, id).await
    }

    /// Người mua `buyer` huỷ đơn của mình theo chính sách `orders.buyer_cancel_until` của nút.
    pub(crate) async fn buyer_cancel(
        &self,
        tenant: &TenantContext,
        buyer: Uuid,
        id: Uuid,
        reason: Option<String>,
    ) -> Result<order::Model, Error> {
        let row = self.order(tenant, id).await?;
        if row.buyer_user_id != Some(buyer) {
            return Err(errors::order_not_found());
        }
        self.cancel_as_buyer(tenant, row, Actor::user(buyer), reason).await
    }

    /// Huỷ phía người mua (có tài khoản hay vãng lai): cùng chính sách, cùng service.
    pub(crate) async fn cancel_as_buyer(
        &self,
        tenant: &TenantContext,
        row: order::Model,
        actor: Actor,
        reason: Option<String>,
    ) -> Result<order::Model, Error> {
        let policy = self.policy(tenant, OrgId::from_uuid(row.org_id)).await?;
        // Hàng đặt trước dời muộn hơn ngày đã hứa: huỷ miễn phí, không theo chính sách —
        // cả đơn khi chưa giao gì, không thì phần đặt trước chưa có hàng.
        let delayed: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<Line>()
            .filter(Line::ORDER_ID.eq(row.id))
            .all()
            .await?
            .into_iter()
            .filter(crate::preorders::delayed)
            .map(|line| line.id)
            .collect();
        let status = OrderStatus::parse(&row.status).unwrap_or(OrderStatus::Cancelled);
        if !delayed.is_empty()
            && matches!(status, OrderStatus::Shipping | OrderStatus::DeliveryFailed)
        {
            self.cancel_preorder_lines(
                tenant,
                row.id,
                &delayed,
                "buyer_cancelled",
                crate::preorders::LineCancel::default(),
            )
            .await?;
            return self.order(tenant, row.id).await;
        }
        let free = !delayed.is_empty();
        // Trả trước một phần: huỷ sau mốc chốt thì giữ lại theo điều kiện đã chụp — trừ khi được huỷ miễn phí vì
        // người bán dời ngày. Tính trước khi huỷ và ghi cùng lượt hoàn (gọi lại sau lỗi không tính lại).
        let keep = if free { 0 } else { self.retention_now(tenant, row.id).await? };
        let transition = Transition::new(OrderStatus::Cancelled, Cause::Buyer, actor)
            .reason(reason.unwrap_or_else(|| "buyer_cancelled".to_owned()))
            .refund_paid(keep);
        let check = move |current: &order::Model| -> Result<bool, Error> {
            let status = OrderStatus::parse(&current.status).unwrap_or(OrderStatus::Cancelled);
            if status == OrderStatus::Cancelled {
                return Ok(false);
            }
            let early = matches!(
                status,
                OrderStatus::PendingPayment | OrderStatus::Confirmed | OrderStatus::Preparing
            );
            if policy.buyer_may_cancel(status) || (free && early) {
                Ok(true)
            } else {
                Err(errors::cancel_not_allowed())
            }
        };
        let applied = self.transition_if(tenant, row.id, &transition, &check).await?;
        // Cả khi đơn đã huỷ từ trước (gọi lại sau lỗi): gửi lại lượt hoàn còn `pending`.
        self.send_order_refunds(tenant, row.id).await?;
        if matches!(applied, Applied::Changed) {
            self.post_retention(tenant, row.id, keep).await?;
        }
        self.order(tenant, row.id).await
    }

    /// Đơn `delivered` quá hạn đổi trả của nút, không có hoãn → `completed`. Duyệt MỌI đơn đã giao theo
    /// (giờ giao, id) từng trang `BATCH`: đơn chưa tới hạn (hạn đổi trả dài của nút khác) hay đang hoãn chỉ bị bỏ
    /// qua chứ không chiếm chỗ — trước đây job chỉ đọc `BATCH` đơn cũ nhất nên 100 đơn đang hoãn / chưa tới hạn
    /// chặn mọi đơn khác của mọi khách.
    pub(crate) async fn complete_delivered(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        let now = crate::service::now();
        let mut windows: HashMap<(Uuid, Uuid), i64> = HashMap::new();
        let mut after = None;
        let mut completed = 0;
        loop {
            let due = sweep_page(
                database,
                OrderStatus::Delivered,
                Order::DELIVERED_AT,
                Cond::all(),
                now,
                after,
            )
            .await?;
            let full = due.len() == usize::try_from(BATCH).unwrap_or(usize::MAX);
            after = due.last().map(|(_, id, _, at)| (*at, *id));
            for (tenant_id, id, org, delivered_at) in due {
                let tenant =
                    self.databases.tenant(TenantId::from_uuid(tenant_id.as_uuid())).await?;
                let days = match windows.get(&(tenant_id.as_uuid(), org)) {
                    Some(days) => *days,
                    None => {
                        let days =
                            self.policy(&tenant, OrgId::from_uuid(org)).await?.return_window_days;
                        windows.insert((tenant_id.as_uuid(), org), days);
                        days
                    }
                };
                if delivered_at + Duration::from_hours(24 * days) > now {
                    continue;
                }
                let held = tenant
                    .db()
                    .read()
                    .find::<CompletionHold>()
                    .filter(CompletionHold::ORDER_ID.eq(id))
                    .one()
                    .await?
                    .is_some();
                if held {
                    continue;
                }
                let transition =
                    Transition::new(OrderStatus::Completed, Cause::System, Actor::system());
                match self.transition(&tenant, id, &transition, Some(OrderStatus::Delivered)).await
                {
                    Ok(Applied::Changed) => completed += 1,
                    Ok(Applied::Already(_)) => {}
                    Err(error) => {
                        tracing::warn!(order_id = %id, code = error.code(), "order not completed")
                    }
                }
            }
            if !full {
                return Ok(completed);
            }
        }
    }

    /// Đơn `confirmed` (kênh web) quá `orders.acceptance_hours` của nút mà cửa hàng chưa nhận → huỷ
    /// (`seller_not_accepted`), hoàn tiền tự động. Duyệt mọi đơn như [`complete_delivered`](Self::complete_delivered):
    /// nút tắt hạn nhận (`0`) hay chưa tới hạn không chặn đơn của nút khác.
    pub(crate) async fn expire_unaccepted(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        let now = crate::service::now();
        let mut hours: HashMap<(Uuid, Uuid), i64> = HashMap::new();
        let mut after = None;
        let mut cancelled = 0;
        loop {
            let due = sweep_page(
                database,
                OrderStatus::Confirmed,
                Order::CONFIRMED_AT,
                Cond::all().with(Order::CHANNEL.eq("web".to_owned())),
                now,
                after,
            )
            .await?;
            let full = due.len() == usize::try_from(BATCH).unwrap_or(usize::MAX);
            after = due.last().map(|(_, id, _, at)| (*at, *id));
            for (tenant_id, id, org, confirmed_at) in due {
                let tenant =
                    self.databases.tenant(TenantId::from_uuid(tenant_id.as_uuid())).await?;
                let limit = match hours.get(&(tenant_id.as_uuid(), org)) {
                    Some(limit) => *limit,
                    None => {
                        let limit =
                            self.policy(&tenant, OrgId::from_uuid(org)).await?.acceptance_hours;
                        hours.insert((tenant_id.as_uuid(), org), limit);
                        limit
                    }
                };
                if limit == 0 || confirmed_at + Duration::from_hours(limit) > now {
                    continue;
                }
                let transition =
                    Transition::new(OrderStatus::Cancelled, Cause::System, Actor::system())
                        .reason("seller_not_accepted")
                        .refund_paid(0);
                match self.transition(&tenant, id, &transition, Some(OrderStatus::Confirmed)).await
                {
                    Ok(Applied::Changed) => {
                        cancelled += 1;
                        // Lượt hoàn đã ghi cùng transaction huỷ: lỗi gửi không cắt ngang cả lô (job gửi lại).
                        if let Err(error) = self.send_order_refunds(&tenant, id).await {
                            tracing::warn!(order_id = %id, code = error.code(), "refunds of a cancelled order not sent yet");
                        }
                    }
                    Ok(Applied::Already(_)) => {}
                    Err(error) => {
                        tracing::warn!(order_id = %id, code = error.code(), "unaccepted order not cancelled")
                    }
                }
            }
            if !full {
                return Ok(cancelled);
            }
        }
    }

    /// Việc thanh toán còn hạn của đơn chờ thanh toán (gửi lại link); lượt thu chưa tạo được lúc
    /// đặt thì tạo lại.
    pub(crate) async fn payment_link(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Vec<payment::Model>, Error> {
        principal.require(&MANAGE)?;
        let row = self.order(tenant, id).await?;
        let target = OrgTarget::new(OrgId::from_uuid(row.org_id), None);
        principal.require_at(&tenant.db().read(), &MANAGE, target).await?;
        self.reopen_payments(tenant, &row, None).await
    }

    /// Mở lại việc thanh toán của đơn `row` (nhân viên gửi lại link, người mua vãng lai tự mở lại):
    /// phần còn lại đã được yêu cầu thì mở lại link phần đó; đơn chờ thanh toán còn hạn thì
    /// tạo lại lượt thu chưa tạo được (với `return_url` mới nếu có). Trả các khoản đang chờ.
    pub(crate) async fn reopen_payments(
        &self,
        tenant: &TenantContext,
        row: &order::Model,
        return_url: Option<String>,
    ) -> Result<Vec<payment::Model>, Error> {
        let id = row.id;
        // `return_url` gửi kèm thì luôn được kiểm, TRƯỚC mọi lệnh ghi (cả nhánh phần còn lại của đơn trả trước, và cả
        // khi lượt thu đang sống không dùng tới nó): cùng luật với lúc đặt hàng, địa chỉ sai không để lại lần thử
        // mới nào và không làm mất link cũ. Chỉ bộ nối cổng dùng `return_url` (chuyển khoản và COD bỏ qua nó).
        if Method::parse(&row.payment_method) == Method::Gateway
            && let Some(url) = return_url.as_deref()
        {
            self.check_return_url(tenant, url).await?;
        }
        let plan = self.advance_plan(&tenant.db().read(), id).await?;
        if plan.is_some_and(|plan| plan.status == crate::advance::BALANCE_REQUESTED) {
            return Ok(vec![self.reopen_balance(tenant, id, return_url).await?]);
        }
        if row.status != OrderStatus::PendingPayment.as_str() {
            return Err(errors::invalid_transition(
                OrderStatus::parse(&row.status).unwrap_or(OrderStatus::Cancelled),
                OrderStatus::Confirmed,
            ));
        }
        if row.payment_due_at.is_some_and(|due| due <= crate::service::now()) {
            return Err(errors::payment_expired());
        }
        if Method::parse(&row.payment_method) != Method::Cod {
            // Lượt thu trước đã hỏng / hết hạn ở `ledger`: lần thử mới thay vì trả lại link cũ (UT-6 L4).
            self.replace_ended_attempt(tenant, id).await?;
            self.start_payment(tenant, id, return_url).await?;
        }
        self.pending_payments(tenant, id).await
    }

    /// Các khoản đang chờ thu của đơn.
    pub(crate) async fn pending_payments(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Vec<Payment>, Error> {
        // Kết nối ghi: đọc ngay sau khi lượt thu vừa được tạo / thay (không trễ theo bản sao đọc). Đọc
        // trong một transaction ghi ngắn rồi bỏ.
        let transaction = tenant.db().begin_write().await?;
        let pending = transaction
            .find::<Payment>()
            .filter(Payment::ORDER_ID.eq(id))
            .filter(Payment::STATUS.eq(payments::PENDING.to_owned()))
            .all()
            .await?;
        transaction.rollback().await?;
        Ok(pending)
    }
}

/// Hoãn hoàn tất đơn (tranh chấp của bước 46, yêu cầu trả hàng).
#[autoxide_kernel::async_trait]
impl crate::api::OrderHolds for OrdersService {
    async fn hold_completion(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        reference: &str,
    ) -> Result<(), Error> {
        self.order(tenant, id).await?;
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(CompletionHold {
                tenant_id: TenantKey::new(tenant.id()),
                order_id: id,
                reference: reference.to_owned(),
                created_at: crate::service::now(),
            })
            .on_conflict_do_nothing([
                CompletionHold::TENANT_ID.key(),
                CompletionHold::ORDER_ID.key(),
                CompletionHold::REFERENCE.key(),
            ])
            .exec()
            .await?;
        transaction.commit().await
    }

    async fn release_completion(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        reference: &str,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .delete::<CompletionHold>()
            .filter(CompletionHold::ORDER_ID.eq(id))
            .filter(CompletionHold::REFERENCE.eq(reference.to_owned()))
            .exec()
            .await?;
        transaction.commit().await
    }
}

/// Một trang (khách, đơn, nút, mốc) của các đơn ở `status` có mốc `column` đã qua (`< now`; đơn chưa có mốc bị bỏ),
/// sắp theo (mốc, id), sau `after` (keyset), thêm điều kiện `extra`. Mọi khách của database.
async fn sweep_page(
    database: &AllTenants<'_>,
    status: OrderStatus,
    column: Col<Order, Option<Timestamp>>,
    extra: Cond<Order>,
    now: Timestamp,
    after: Option<(Timestamp, Uuid)>,
) -> Result<Vec<(TenantKey, Uuid, Uuid, Timestamp)>, Error> {
    // tenant-scope: job hệ thống duyệt đơn của mọi khách; mỗi đơn xử lý qua khách của nó.
    let read = database.read();
    let mut query = read
        .find::<Order>()
        .filter(Order::STATUS.eq(status.as_str().to_owned()))
        .filter(column.lt(Some(now)))
        .filter(extra);
    if let Some((at, id)) = after {
        // `mốc >= at` riêng (ngoài `OR`): database nhảy thẳng tới điểm con trỏ trên index (trạng thái, mốc, id) thay vì
        // quét lại từ đầu mỗi trang (như `Find::page_by` của kernel).
        query = query.filter(column.gte(Some(at))).filter(
            Cond::any()
                .with(column.gt(Some(at)))
                .with(Cond::all().with(column.eq(Some(at))).with(Order::ID.gt(id))),
        );
    }
    let rows: Vec<(TenantKey, Uuid, Uuid, Option<Timestamp>)> = query
        .select((Order::TENANT_ID, Order::ID, Order::ORG_ID, column))
        .order_asc(column)
        .order_asc(Order::ID)
        .limit(BATCH)
        .all()
        .await?;
    Ok(rows.into_iter().filter_map(|(tenant, id, org, at)| Some((tenant, id, org, at?))).collect())
}
