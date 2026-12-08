//! Đổi trả (mục 6 của bước 45): người mua yêu cầu trả trong hạn chính
//! sách với lý do thuộc `orders.allowed_return_reasons`; nhân viên duyệt / từ chối (lý do thuộc
//! `orders.return_rejected`), nhận hàng về (từng dòng: nhập lại kho hay hỏng → event
//! `orders.return_received` cho `inventory`), hoàn tiền (qua `refunds.rs`), đóng.
//!
//! | Từ | Sang | Ai |
//! |---|---|---|
//! | `requested` | `approved`, `rejected` | nhân viên |
//! | `requested`, `approved` | `received` | nhân viên (nhận tại cửa hàng thì bỏ qua bước duyệt) |
//! | `approved` | `rejected` | nhân viên (vd hàng gửi về không đúng) |
//! | `received` | `refunded` | nhân viên — tạo lượt hoàn theo tiền tính lúc nhận |
//! | `received`, `refunded` | `closed` | nhân viên (đổi hàng: nhận rồi đóng) |
//!
//! Yêu cầu còn mở hoãn hoàn tất đơn (`orders_completion_holds`, mã `return:<id>`).

use std::collections::HashMap;

use autoxide_kernel::access::{OrgTarget, Principal, ScopedPermission};
use autoxide_kernel::db::{Col, Expr, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::numbering;
use autoxide_promotions::api::Evaluation;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::api::OrderStatus;
use crate::entity::completion_hold::Model as CompletionHold;
use crate::entity::line::{self, Model as Line};
use crate::entity::order::{self, Model as Order};
use crate::entity::return_request::{self, Model as ReturnRequest};
use crate::errors;
use crate::events::{
    RestockedLine, ReturnBefore, ReturnLineSnapshot, ReturnPickupRequested, ReturnPickupSnapshot,
    ReturnReceived, ReturnReceivedSnapshot, ReturnRequested, ReturnRequestedSnapshot,
    ReturnSnapshot, ReturnStatusChange, ReturnStatusChanged,
};
use crate::permissions::{READ, REFUND, RETURNS_MANAGE};
use crate::reasons::RETURN_REJECTED;
use crate::refunds::RefundRequest;
use crate::return_refund::{self, Breakdown, Earlier};
use crate::returns_buyer;
use crate::service::OrdersService;

pub(crate) const REQUESTED: &str = "requested";
pub(crate) const APPROVED: &str = "approved";
pub(crate) const REJECTED: &str = "rejected";
pub(crate) const RECEIVED: &str = "received";
pub(crate) const REFUNDED: &str = "refunded";
pub(crate) const CLOSED: &str = "closed";
/// Trạng thái còn mở: số đơn vị trong đó đã "đặt chỗ" trên dòng đơn.
const OPEN: [&str; 2] = [REQUESTED, APPROVED];
/// Ảnh kèm tối đa.
pub(crate) const MAX_PHOTOS: usize = 6;
pub(crate) const METHODS: [&str; 3] = ["pickup", "drop_off", "in_store"];
pub(crate) const RESOLUTIONS: [&str; 2] = ["refund", "exchange"];
pub(crate) const CONDITIONS: [&str; 2] = ["restock", "damaged"];

/// Một dòng của yêu cầu trả (JSON trong cột `lines`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReturnLine {
    pub line_id: Uuid,
    pub variant_id: Uuid,
    pub quantity: i64,
    /// Dòng quà thêm vào vì chương trình mất điều kiện (`return_gift`).
    #[serde(default)]
    pub gift: bool,
    /// Số đã nhận về và tình trạng (`restock` / `damaged`), khi đã nhận.
    #[serde(default)]
    pub received: Option<i64>,
    #[serde(default)]
    pub condition: Option<String>,
}

/// Yêu cầu trả của người mua.
#[derive(Debug, Clone)]
pub(crate) struct ReturnInput {
    pub lines: Vec<(Uuid, i64)>,
    pub reason_code: String,
    pub note: Option<String>,
    pub resolution: String,
    pub return_method: String,
    pub media_ids: Vec<Uuid>,
}

/// Một dòng nhận về.
#[derive(Debug, Clone)]
pub(crate) struct Received {
    pub line_id: Uuid,
    pub quantity: i64,
    pub condition: String,
}

/// Việc nhân viên làm với yêu cầu trả.
#[derive(Debug, Clone)]
pub(crate) enum ReturnAction {
    Approve,
    Reject { reason: String },
    Receive { lines: Vec<Received>, warehouse_org_id: Option<Uuid> },
    Refund,
    Close,
}

impl ReturnAction {
    fn target(&self) -> &'static str {
        match self {
            ReturnAction::Approve => APPROVED,
            ReturnAction::Reject { .. } => REJECTED,
            ReturnAction::Receive { .. } => RECEIVED,
            ReturnAction::Refund => REFUNDED,
            ReturnAction::Close => CLOSED,
        }
    }

    fn allowed_from(&self) -> &'static [&'static str] {
        match self {
            ReturnAction::Approve => &[REQUESTED],
            ReturnAction::Reject { .. } | ReturnAction::Receive { .. } => &[REQUESTED, APPROVED],
            ReturnAction::Refund => &[RECEIVED],
            ReturnAction::Close => &[RECEIVED, REFUNDED],
        }
    }
}

/// Lọc danh sách yêu cầu trả của nhân viên.
#[derive(Debug, Clone, Default)]
pub(crate) struct ReturnFilter {
    pub status: Option<String>,
    pub org_id: Option<Uuid>,
    pub order_id: Option<Uuid>,
}

pub(crate) fn lines_of(row: &return_request::Model) -> Result<Vec<ReturnLine>, Error> {
    serde_json::from_str(&row.lines).map_err(Error::internal)
}

pub(crate) fn media_of(row: &return_request::Model) -> Vec<Uuid> {
    serde_json::from_str(&row.media_ids).unwrap_or_default()
}

pub(crate) fn evaluation_of(row: &order::Model) -> Option<Evaluation> {
    row.promotions.as_deref().and_then(|raw| serde_json::from_str(raw).ok())
}

pub(crate) fn breakdown_of(row: &return_request::Model) -> Option<Breakdown> {
    row.breakdown.as_deref().and_then(|raw| serde_json::from_str(raw).ok())
}

fn hold_reference(id: Uuid) -> String {
    format!("return:{id}")
}

async fn order_lines(transaction: &TenantTx, order_id: Uuid) -> Result<Vec<Line>, Error> {
    transaction.find::<Line>().filter(Line::ORDER_ID.eq(order_id)).all().await
}

async fn order_returns(
    transaction: &TenantTx,
    order_id: Uuid,
) -> Result<Vec<ReturnRequest>, Error> {
    transaction.find::<ReturnRequest>().filter(ReturnRequest::ORDER_ID.eq(order_id)).all().await
}

/// Số đơn vị của mỗi dòng đơn đang nằm trong yêu cầu còn mở.
pub(crate) fn open_quantities(
    returns: &[return_request::Model],
) -> Result<HashMap<Uuid, i64>, Error> {
    let mut open = HashMap::new();
    for row in returns.iter().filter(|row| OPEN.contains(&row.status.as_str())) {
        for line in lines_of(row)? {
            *open.entry(line.line_id).or_insert(0) += line.quantity;
        }
    }
    Ok(open)
}

/// Dòng của một yêu cầu trả sau khi kiểm: dòng trả (kể cả quà phải gửi kèm), lỗi của từng dòng.
pub(crate) struct LinePlan {
    pub lines: Vec<ReturnLine>,
    /// Đơn vị sẽ trả ở yêu cầu này (dòng → số), không gồm quà.
    pub wanted: HashMap<Uuid, i64>,
    pub problems: Vec<FieldError>,
}

/// Kiểm các dòng người mua muốn trả với dòng đơn và số đang nằm trong yêu cầu mở `open`.
pub(crate) fn plan_lines(
    lines: &[line::Model],
    open: &HashMap<Uuid, i64>,
    requested: &[(Uuid, i64)],
    evaluation: Option<&Evaluation>,
) -> Result<LinePlan, Error> {
    let mut problems = Vec::new();
    let mut wanted: HashMap<Uuid, i64> = HashMap::new();
    for (index, (line_id, quantity)) in requested.iter().enumerate() {
        let field = format!("lines[{index}].quantity");
        let Some(line) = lines.iter().find(|line| line.id == *line_id) else {
            problems.push(FieldError::new(
                format!("lines[{index}].line_id"),
                "not_found",
                "is not a line of this order",
            ));
            continue;
        };
        if !line.requires_shipping || line.gift_of.is_some() {
            problems.push(
                FieldError::new(
                    format!("lines[{index}].line_id"),
                    "not_returnable",
                    "{sku} cannot be returned (digital items, services and gifts are not \
                     returned by themselves)",
                )
                .with_param("sku", line.sku.clone()),
            );
            continue;
        }
        // Đơn vị đã huỷ (đặt trước, đã hoàn riêng) không bao giờ được giao: không trả được.
        let left = line.quantity
            - line.cancelled_quantity
            - line.returned_quantity
            - open.get(&line.id).copied().unwrap_or(0)
            - wanted.get(&line.id).copied().unwrap_or(0);
        if *quantity < 1 || *quantity > left {
            problems.push(
                FieldError::new(field, "range", "must be from 1 to {left} for {sku}")
                    .with_param("left", Ord::max(left, 0))
                    .with_param("sku", line.sku.clone()),
            );
            continue;
        }
        *wanted.entry(line.id).or_insert(0) += quantity;
    }
    let mut plan = LinePlan { lines: Vec::new(), wanted, problems };
    if !plan.problems.is_empty() {
        return Ok(plan);
    }
    // Tính "mất điều kiện" trên mọi đơn vị sẽ rời đơn (kể cả yêu cầu khác còn mở).
    let mut leaving = open.clone();
    for (line_id, quantity) in &plan.wanted {
        *leaving.entry(*line_id).or_insert(0) += quantity;
    }
    for line in lines {
        if let Some(quantity) = plan.wanted.get(&line.id) {
            plan.lines.push(ReturnLine {
                line_id: line.id,
                variant_id: line.variant_id,
                quantity: *quantity,
                gift: false,
                received: None,
                condition: None,
            });
        }
    }
    for (gift_id, quantity) in return_refund::gifts_to_return(lines, &leaving, evaluation)? {
        if let Some(gift) = lines.iter().find(|line| line.id == gift_id) {
            plan.lines.push(ReturnLine {
                line_id: gift.id,
                variant_id: gift.variant_id,
                quantity,
                gift: true,
                received: None,
                condition: None,
            });
        }
    }
    Ok(plan)
}

impl OrdersService {
    /// Người mua `buyer` yêu cầu trả hàng của đơn `order_id`. Mọi lỗi của đầu vào báo một lần.
    pub(crate) async fn request_return(
        &self,
        tenant: &TenantContext,
        buyer: Uuid,
        order_id: Uuid,
        input: ReturnInput,
    ) -> Result<ReturnRequest, Error> {
        let row = self.order(tenant, order_id).await?;
        if row.buyer_user_id != Some(buyer) {
            return Err(errors::order_not_found());
        }
        let checked = self.check_return(tenant, buyer, &row, &input).await?;
        let (deadline_at, now) = (checked.deadline_at, crate::service::now());
        // Năm của số phiếu trả theo ngày của người bán (#575 N4), trước transaction ghi.
        let year = self.local_year(tenant, OrgId::from_uuid(row.org_id), now).await?;
        let (db, outbox) = (tenant.db(), &self.outbox);
        let (input, policy_days) = (&input, checked.window_days);
        let problems = &checked.problems;
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let current = crate::lifecycle::lock(&transaction, order_id).await?;
            if current.status != OrderStatus::Delivered.as_str() {
                let status = OrderStatus::parse(&current.status).unwrap_or(OrderStatus::Cancelled);
                return Err(errors::return_not_allowed(status));
            }
            let lines = order_lines(&transaction, order_id).await?;
            let open = open_quantities(&order_returns(&transaction, order_id).await?)?;
            let evaluation = evaluation_of(&current);
            let plan = plan_lines(&lines, &open, &input.lines, evaluation.as_ref())?;
            let mut problems = problems.clone();
            problems.extend(plan.problems);
            if !problems.is_empty() {
                return Err(Error::validation(problems));
            }
            let return_lines = plan.lines;
            let id = Uuid::now_v7();
            let sequence =
                numbering::next(&transaction, tenant.id(), &format!("orders.return:{year}"))
                    .await?;
            let saved = ReturnRequest {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                order_id,
                org_id: current.org_id,
                buyer_user_id: current.buyer_user_id,
                number: format!("R{year}-{sequence:06}"),
                status: REQUESTED.to_owned(),
                reason_code: input.reason_code.clone(),
                buyer_note: input.note.clone(),
                resolution: input.resolution.clone(),
                return_method: input.return_method.clone(),
                media_ids: json!(input.media_ids).to_string(),
                lines: serde_json::to_string(&return_lines).map_err(Error::internal)?,
                refund_minor: None,
                breakdown: None,
                currency: current.currency.clone(),
                reject_reason: None,
                warehouse_org_id: None,
                requested_at: now,
                deadline_at,
                decided_by: None,
                decided_at: None,
                received_at: None,
                created_at: now,
                updated_at: now,
            };
            transaction.insert(saved.clone()).exec().await?;
            transaction
                .insert(CompletionHold {
                    tenant_id: TenantKey::new(tenant.id()),
                    order_id,
                    reference: hold_reference(id),
                    created_at: now,
                })
                .exec()
                .await?;
            let event = ReturnRequested(Change::created(ReturnRequestedSnapshot {
                return_id: id,
                order_id,
                tenant_id: current.tenant_id.as_uuid(),
                org_id: current.org_id,
                channel: current.channel.clone(),
                number: saved.number.clone(),
                order_number: current.number.clone(),
                reason_code: saved.reason_code.clone(),
                resolution: saved.resolution.clone(),
                return_method: saved.return_method.clone(),
                photo_count: input.media_ids.len() as u64,
                window_days: policy_days,
                lines: return_lines
                    .iter()
                    .map(|line| ReturnLineSnapshot {
                        line_id: line.line_id,
                        variant_id: line.variant_id,
                        quantity: line.quantity,
                        gift: line.gift,
                        received: line.received,
                        condition: line.condition.clone(),
                    })
                    .collect(),
            }));
            outbox
                .record(&transaction, tenant, Actor::user(buyer), subject(order_id), &event)
                .await?;
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    /// Yêu cầu trả `id` của người mua `buyer`.
    pub(crate) async fn my_return(
        &self,
        tenant: &TenantContext,
        buyer: Uuid,
        id: Uuid,
    ) -> Result<ReturnRequest, Error> {
        tenant
            .db()
            .read()
            .find::<ReturnRequest>()
            .filter(ReturnRequest::ID.eq(id))
            .filter(ReturnRequest::BUYER_USER_ID.eq(Some(buyer)))
            .one()
            .await?
            .ok_or_else(errors::return_not_found)
    }

    /// Yêu cầu trả `id` cho nhân viên có `permission` (`orders.read` để xem,
    /// `orders.returns.manage` để xử lý) ở nút bán của đơn.
    pub(crate) async fn staff_return(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        permission: &ScopedPermission,
    ) -> Result<ReturnRequest, Error> {
        principal.may_attempt(permission)?;
        let db = tenant.db();
        let row = db
            .read()
            .find::<ReturnRequest>()
            .filter(ReturnRequest::ID.eq(id))
            .one()
            .await?
            .ok_or_else(errors::return_not_found)?;
        let target = OrgTarget::unowned(OrgId::from_uuid(row.org_id));
        principal.require_at(&db.read(), permission, target).await?;
        Ok(row)
    }

    /// Danh sách yêu cầu trả trong phạm vi quyền.
    pub(crate) async fn list_returns(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &ReturnFilter,
        page: &PageRequest,
    ) -> Result<Page<ReturnRequest>, Error> {
        let scope =
            principal.scope(&READ, ReturnRequest::ORG_ID, None::<Col<ReturnRequest, Uuid>>)?;
        let read = tenant.db().read();
        // Phạm vi quyền VÀ từng bộ lọc (mỗi điều kiện một `filter`).
        let mut select = read.find::<ReturnRequest>().filter(scope);
        if let Some(status) = &filter.status {
            select = select.filter(ReturnRequest::STATUS.eq(status.clone()));
        }
        if let Some(org) = filter.org_id {
            select = select.filter(ReturnRequest::ORG_ID.eq(org));
        }
        if let Some(order) = filter.order_id {
            select = select.filter(ReturnRequest::ORDER_ID.eq(order));
        }
        select.page(ReturnRequest::ID, page).await
    }

    /// Nhân viên làm `action` với yêu cầu trả `id`.
    pub(crate) async fn transition_return(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        action: ReturnAction,
    ) -> Result<ReturnRequest, Error> {
        let row = self.staff_return(tenant, principal, id, &RETURNS_MANAGE).await?;
        // Bước `refund` trả tiền: cần cả `orders.refund` ở nút của đơn (rủi ro tiền, step-up); các bước nhận / từ chối
        // hằng ngày chỉ cần `orders.returns.manage`.
        if matches!(action, ReturnAction::Refund) {
            principal.may_attempt(&REFUND)?;
            let target = OrgTarget::unowned(OrgId::from_uuid(row.org_id));
            principal.require_at(&tenant.db().read(), &REFUND, target).await?;
        }
        if row.status == action.target() {
            // Gửi lại cùng bước (agent retry): kết quả hiện có.
            return Ok(row);
        }
        let mut problems = Vec::new();
        match &action {
            ReturnAction::Reject { reason } => {
                if self.reasons.ensure(tenant, RETURN_REJECTED, reason).await.is_err() {
                    problems.push(FieldError::new(
                        "reason",
                        "not_allowed",
                        "must be an active code of the `orders.return_rejected` reason list",
                    ));
                }
            }
            ReturnAction::Receive { lines, .. } => {
                for (index, line) in lines.iter().enumerate() {
                    if !CONDITIONS.contains(&line.condition.as_str()) {
                        problems.push(FieldError::new(
                            format!("lines[{index}].condition"),
                            "invalid",
                            "must be `restock` or `damaged`",
                        ));
                    }
                }
            }
            _ => {}
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        if matches!(action, ReturnAction::Refund) {
            // Hoàn trước (mã `orders:return:<id>`: gọi lại không hoàn hai lần), rồi mới đổi trạng thái.
            if !action.allowed_from().contains(&row.status.as_str()) {
                return Err(errors::return_invalid_transition(&row.status, REFUNDED));
            }
            let amount = row.refund_minor.unwrap_or(0);
            if row.resolution == "refund" && amount > 0 {
                // Bước này trả tiền qua đối tác: AI agent không làm được, phải là người.
                if principal.actor_kind() == autoxide_kernel::access::ActorKind::Agent {
                    return Err(errors::agent_cannot_refund_return());
                }
                let request = RefundRequest {
                    order_id: row.order_id,
                    amount: autoxide_kernel::money::Money::from_columns(amount, &row.currency)?,
                    reason: format!("return:{}", row.reason_code),
                    reference: format!("orders:return:{id}"),
                    return_id: Some(id),
                    payment_id: None,
                    created_by: Some(principal.user_id()),
                };
                self.refund(tenant, request).await?;
            }
        }
        let actor = Actor::from(principal);
        let decided_by = Some(principal.user_id());
        let (db, outbox, action) = (tenant.db(), &self.outbox, &action);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let current = crate::lifecycle::lock(&transaction, row.order_id).await?;
            let stored = transaction
                .find::<ReturnRequest>()
                .filter(ReturnRequest::ID.eq(id))
                .one()
                .await?
                .ok_or_else(errors::return_not_found)?;
            let to = action.target();
            if stored.status == to {
                return Ok(stored);
            }
            if !action.allowed_from().contains(&stored.status.as_str()) {
                return Err(errors::return_invalid_transition(&stored.status, to));
            }
            let now = crate::service::now();
            let before = stored.status.clone();
            // Chỉ ghi các cột của bước này (như ActiveModel cũ chỉ `Set` chúng).
            let mut updated = transaction
                .update::<ReturnRequest>()
                .set(ReturnRequest::STATUS, to.to_owned())
                .set(ReturnRequest::UPDATED_AT, now);
            match action {
                ReturnAction::Approve => {
                    updated = updated
                        .set(ReturnRequest::DECIDED_BY, decided_by)
                        .set(ReturnRequest::DECIDED_AT, Some(now));
                    if stored.return_method == "pickup" {
                        // Hãng tới lấy hàng: `shipping` nghe event, tạo vận đơn chiều về.
                        let lines = order_lines(&transaction, current.id).await?;
                        let wanted: Vec<Uuid> =
                            lines_of(&stored)?.iter().map(|line| line.line_id).collect();
                        let warehouse = returns_buyer::default_warehouse(&current, &lines, &wanted);
                        let shipment = returns_buyer::pickup_request(
                            &current,
                            &stored,
                            &lines,
                            OrgId::from_uuid(warehouse),
                        )?;
                        updated = updated.set(ReturnRequest::WAREHOUSE_ORG_ID, Some(warehouse));
                        let event = ReturnPickupRequested(Change::created(ReturnPickupSnapshot {
                            return_id: id,
                            order_id: current.id,
                            tenant_id: current.tenant_id.as_uuid(),
                            org_id: current.org_id,
                            channel: current.channel.clone(),
                            shipment: serde_json::to_value(&shipment).map_err(Error::internal)?,
                        }));
                        outbox
                            .record(&transaction, tenant, actor, subject(current.id), &event)
                            .await?;
                    }
                }
                ReturnAction::Reject { reason } => {
                    updated = updated
                        .set(ReturnRequest::DECIDED_BY, decided_by)
                        .set(ReturnRequest::DECIDED_AT, Some(now))
                        .set(ReturnRequest::REJECT_REASON, Some(reason.clone()));
                }
                ReturnAction::Receive { lines, warehouse_org_id } => {
                    let received = self
                        .receive(&transaction, &current, &stored, lines, *warehouse_org_id)
                        .await?;
                    updated = updated
                        .set(
                            ReturnRequest::LINES,
                            serde_json::to_string(&received.lines).map_err(Error::internal)?,
                        )
                        .set(ReturnRequest::REFUND_MINOR, Some(received.breakdown.total))
                        .set(
                            ReturnRequest::BREAKDOWN,
                            Some(
                                serde_json::to_string(&received.breakdown)
                                    .map_err(Error::internal)?,
                            ),
                        )
                        .set(ReturnRequest::WAREHOUSE_ORG_ID, Some(received.warehouse_org_id))
                        .set(ReturnRequest::RECEIVED_AT, Some(now));
                    if stored.decided_at.is_none() {
                        updated = updated
                            .set(ReturnRequest::DECIDED_BY, decided_by)
                            .set(ReturnRequest::DECIDED_AT, Some(now));
                    }
                    if received.restocked.iter().any(|line| line.quantity > 0) {
                        let event = ReturnReceived(Change::created(ReturnReceivedSnapshot {
                            return_id: id,
                            order_id: current.id,
                            tenant_id: current.tenant_id.as_uuid(),
                            org_id: current.org_id,
                            channel: current.channel.clone(),
                            warehouse_org_id: received.warehouse_org_id,
                            lines: received.restocked,
                        }));
                        outbox
                            .record(&transaction, tenant, actor, subject(current.id), &event)
                            .await?;
                    }
                }
                ReturnAction::Refund | ReturnAction::Close => {}
            }
            let saved = updated
                .filter(ReturnRequest::ID.eq(stored.id))
                .returning()
                .await?
                .into_iter()
                .next()
                .ok_or_else(errors::return_not_found)?;
            if matches!(to, REJECTED | REFUNDED | CLOSED) {
                transaction
                    .delete::<CompletionHold>()
                    .filter(CompletionHold::ORDER_ID.eq(current.id))
                    .filter(CompletionHold::REFERENCE.eq(hold_reference(id)))
                    .exec()
                    .await?;
            }
            let event = ReturnStatusChanged(ReturnStatusChange {
                before: ReturnBefore { status: before.to_owned() },
                after: ReturnSnapshot {
                    return_id: id,
                    order_id: current.id,
                    tenant_id: current.tenant_id.as_uuid(),
                    org_id: current.org_id,
                    channel: current.channel.clone(),
                    number: saved.number.clone(),
                    status: to.to_owned(),
                    reject_reason: saved.reject_reason.clone(),
                    refund: saved
                        .refund_minor
                        .map(|minor| {
                            autoxide_kernel::money::Money::from_columns(minor, &saved.currency)
                        })
                        .transpose()?,
                },
            });
            outbox.record(&transaction, tenant, actor, subject(current.id), &event).await?;
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    /// Nhận hàng về (trong transaction có khoá dòng đơn): cộng `returned_quantity` của dòng, tính
    /// tiền hoàn, dựng dòng nhập lại kho cho `inventory`.
    async fn receive(
        &self,
        transaction: &TenantTx,
        current: &Order,
        stored: &ReturnRequest,
        received: &[Received],
        warehouse: Option<Uuid>,
    ) -> Result<ReceivedReturn, Error> {
        let mut lines = lines_of(stored)?;
        let mut problems = Vec::new();
        let mut taken: HashMap<Uuid, i64> = HashMap::new();
        for (index, item) in received.iter().enumerate() {
            let Some(line) = lines.iter().find(|line| line.line_id == item.line_id) else {
                problems.push(FieldError::new(
                    format!("lines[{index}].line_id"),
                    "not_found",
                    "is not a line of this return",
                ));
                continue;
            };
            // Cộng bão hoà (PT-5): số lượng do người gọi gửi; vượt `line.quantity` thì báo lỗi bên dưới.
            let total =
                taken.get(&item.line_id).copied().unwrap_or(0).saturating_add(item.quantity);
            if item.quantity < 0 || total > line.quantity {
                problems.push(
                    FieldError::new(
                        format!("lines[{index}].quantity"),
                        "range",
                        "must be from 0 to {max}",
                    )
                    .with_param("max", line.quantity),
                );
                continue;
            }
            taken.insert(item.line_id, total);
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let order_lines = order_lines(transaction, current.id).await?;
        let mut earlier = Earlier::default();
        for other in order_returns(transaction, current.id).await? {
            if other.id != stored.id
                && let Some(breakdown) = breakdown_of(&other)
            {
                earlier.add(&breakdown);
            }
        }
        let evaluation = evaluation_of(current);
        let seller_fault = return_refund::SELLER_FAULT.contains(&stored.reason_code.as_str());
        let breakdown = if stored.resolution == "refund" {
            return_refund::refund_for(
                current,
                &order_lines,
                &taken,
                seller_fault,
                evaluation.as_ref(),
                &earlier,
            )?
        } else {
            Breakdown::default()
        };
        let mut restocked = Vec::new();
        for line in &mut lines {
            let quantity = taken.get(&line.line_id).copied().unwrap_or(0);
            let condition = received
                .iter()
                .find(|item| item.line_id == line.line_id)
                .map_or_else(|| "restock".to_owned(), |item| item.condition.clone());
            line.received = Some(quantity);
            line.condition = Some(condition.clone());
            if quantity == 0 {
                continue;
            }
            // Cộng có chặn trên: không bao giờ trả quá số đã mua, kể cả khi hai lần nhận chạy cùng lúc.
            let changed = transaction
                .update::<Line>()
                .set_expr(
                    Line::RETURNED_QUANTITY,
                    Line::RETURNED_QUANTITY.expr() + Expr::value(quantity),
                )
                .filter(Line::ID.eq(line.line_id))
                .filter(
                    (Line::RETURNED_QUANTITY.expr()
                        + Line::CANCELLED_QUANTITY.expr()
                        + Expr::value(quantity))
                    .lte(Line::QUANTITY),
                )
                .exec()
                .await?;
            if changed == 0 {
                return Err(Error::validation(vec![FieldError::new(
                    "lines",
                    "range",
                    "more units than were bought would be returned",
                )]));
            }
            restocked.push(RestockedLine {
                variant_id: line.variant_id,
                quantity,
                sellable: condition == "restock",
                serials: Vec::new(),
            });
        }
        let warehouse_org_id = warehouse
            .or(stored.warehouse_org_id)
            .or_else(|| {
                order_lines
                    .iter()
                    .find(|line| taken.contains_key(&line.id))
                    .and_then(|line| line.warehouse_org_id)
            })
            .unwrap_or(current.org_id);
        Ok(ReceivedReturn { lines, breakdown, restocked, warehouse_org_id })
    }
}

struct ReceivedReturn {
    lines: Vec<ReturnLine>,
    breakdown: Breakdown,
    restocked: Vec<RestockedLine>,
    warehouse_org_id: Uuid,
}

fn subject(order_id: Uuid) -> Option<String> {
    Some(format!("orders.order:{order_id}"))
}
