//! Hoàn tiền của đơn — MỘT đường cho mọi nguồn: huỷ đơn đã thu, trả hàng, nhân viên hoàn tay
//! (`POST /{id}/refunds`, tool `refund_order`), tranh chấp của bước 46 (`OrderRefunds`).
//!
//! 1. Ghi lượt hoàn `pending` vào `orders_refunds` trong transaction có khoá dòng đơn: tổng các lượt
//!    chưa hỏng không vượt tiền đã thu của đơn, cũng không vượt phần còn lại của khoản được hoàn
//!    (mười lệnh hoàn song song không hoàn quá). Cùng `reference` + cùng nội dung → lượt cũ.
//! 2. Khoản thu qua cổng (`ledger`): gọi `Ledger::refund` (mã `orders:refund:<id>`). Cổng hoàn
//!    ngay → xong; cổng báo sau → chờ event `ledger.payment_refunded`. Khoản thu ngoài cổng (COD,
//!    tiền mặt): `manual` — nhân viên trả tiền ngoài hệ thống, lượt hoàn ghi nhận việc đó.
//! 3. Xong: cộng `refunded_minor` của đơn, phát `orders.refund_completed` — cùng transaction. Bút
//!    toán đảo do `accounting.rs` ghi khi nghe event này.
//!
//! Core không giữ tiền của người mua: tiền hoàn đi qua đối tác thu (`ledger`) hay do người
//! bán tự trả.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::reference::{self, Reference, Submitted};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_ledger::api::NewRefund;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

use crate::entity::order::Model as Order;
use crate::entity::payment::Model as Payment;
use crate::entity::refund::{self, Model as Refund};
use crate::errors;
use crate::events::{Change, RefundCompleted};
use crate::payments;
use crate::service::OrdersService;

pub(crate) const PENDING: &str = "pending";
pub(crate) const SUCCEEDED: &str = "succeeded";
pub(crate) const FAILED: &str = "failed";
/// Tiền trả ngoài cổng (tiền mặt, chuyển khoản của người bán) — đã xong khi ghi.
pub(crate) const MANUAL: &str = "manual";
/// Event của `ledger` khi cổng đã hoàn xong (lượt hoàn báo sau).
pub(crate) const LEDGER_PAYMENT_REFUNDED: &str = "ledger.payment_refunded";

/// Mã tham chiếu tối đa 100 ký tự (giới hạn của kernel): dài hơn thì thay bằng băm của nó — cùng
/// nội dung luôn ra cùng mã.
pub(crate) fn short_reference(raw: &str) -> String {
    if raw.len() <= autoxide_kernel::reference::MAX_LENGTH {
        raw.to_owned()
    } else {
        format!("orders:{}", autoxide_kernel::secret::sha256(raw))
    }
}

/// Một lệnh hoàn.
#[derive(Debug, Clone)]
pub(crate) struct RefundRequest {
    pub order_id: Uuid,
    pub amount: Money,
    /// Chữ ngắn, không dữ liệu cá nhân (gửi cả sang cổng).
    pub reason: String,
    pub reference: String,
    pub return_id: Option<Uuid>,
    /// Hoàn đúng khoản này (huỷ đơn hoàn từng khoản); `None`: khoản còn nhiều nhất.
    pub payment_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
}

impl OrdersService {
    /// Hoàn tiền theo `request` (xem đầu file). Trả lượt hoàn sau khi đã gửi cổng.
    pub(crate) async fn refund(
        &self,
        tenant: &TenantContext,
        request: RefundRequest,
    ) -> Result<Submitted<refund::Model>, Error> {
        let mut problems = Vec::new();
        let reference = Reference::checked(&request.reference, "reference", &mut problems);
        if !request.amount.is_positive() {
            problems.push(FieldError::new("amount", "range", "must be greater than zero"));
        }
        let reason = request.reason.trim().to_owned();
        if !(1..=200).contains(&reason.chars().count()) {
            problems.push(FieldError::new("reason", "length", "must be 1 to 200 characters long"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let Some(reference) = reference else {
            return Err(Error::internal("a checked reference went missing"));
        };
        let fingerprint = reference::fingerprint(&json!({
            "order": request.order_id, "amount": request.amount, "reason": reason,
            "return": request.return_id, "payment": request.payment_id,
        }))?;
        let db = tenant.db();
        let (reference, fingerprint, request, reason) =
            (&reference, &fingerprint, &request, &reason);
        let submitted = crate::service::submit_once(&db, move || async move {
            let transaction = db.begin_write().await?;
            let stored = transaction
                .find::<Refund>()
                .filter(Refund::REFERENCE.eq(reference.as_str().to_owned()))
                .one()
                .await?
                .map(|row| {
                    let fingerprint = row.reference_fingerprint.clone();
                    (row, fingerprint)
                });
            if let Some(existing) = reference::replayed(stored, reference, fingerprint)? {
                return Ok(Submitted::Replayed(existing));
            }
            // Khoá dòng đơn: các lệnh hoàn của cùng đơn chạy nối đuôi.
            let current = crate::lifecycle::lock(&transaction, request.order_id).await?;
            if request.amount.currency().code() != current.currency {
                return Err(Error::validation(vec![FieldError::new(
                    "amount",
                    "currency",
                    "must be in the currency of the order",
                )]));
            }
            let earlier = transaction
                .find::<Refund>()
                .filter(Refund::ORDER_ID.eq(current.id))
                .filter(Refund::STATUS.ne(FAILED.to_owned()))
                .all()
                .await?;
            let committed: i64 = earlier.iter().map(|row| row.amount_minor).sum();
            let left_on_order = current.paid_minor - committed;
            let collected = transaction
                .find::<Payment>()
                .filter(Payment::ORDER_ID.eq(current.id))
                .filter(Payment::STATUS.is_in(payments::COLLECTED.map(str::to_owned)))
                .order_asc(Payment::ID)
                .all()
                .await?;
            let left_of = |row: &Payment| {
                let used: i64 = earlier
                    .iter()
                    .filter(|refund| refund.payment_id == row.id)
                    .map(|refund| refund.amount_minor)
                    .sum();
                row.amount_minor - used
            };
            let chosen = match request.payment_id {
                Some(id) => collected.iter().find(|row| row.id == id),
                None => collected.iter().max_by_key(|row| left_of(row)),
            };
            let left = chosen.map_or(0, |row| left_of(row).min(left_on_order));
            let Some(chosen) = chosen.filter(|_| request.amount.minor() <= left) else {
                let remaining = Money::from_columns(left.max(0), &current.currency)?;
                return Err(errors::refund_exceeds_paid(remaining));
            };
            let at = crate::service::now();
            let saved = Refund {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                order_id: current.id,
                return_id: request.return_id,
                payment_id: chosen.id,
                reference: reference.as_str().to_owned(),
                reference_fingerprint: fingerprint.clone(),
                amount_minor: request.amount.minor(),
                currency: current.currency.clone(),
                status: PENDING.to_owned(),
                ledger_refund_id: None,
                reason: reason.clone(),
                created_by: request.created_by,
                created_at: at,
                updated_at: at,
            };
            transaction.insert(saved.clone()).exec().await?;
            transaction.commit().await?;
            Ok(Submitted::Created(saved))
        })
        .await?;
        let created = matches!(submitted, Submitted::Created(_));
        let row = self.send(tenant, submitted.into_inner()).await?;
        Ok(if created { Submitted::Created(row) } else { Submitted::Replayed(row) })
    }

    /// Gửi lượt hoàn `pending` chưa gửi: qua cổng nếu khoản thu qua cổng, không thì `manual`. Gửi
    /// lại (lệnh cùng `reference` sau lỗi mạng) gọi lại cổng với cùng mã — cổng không hoàn hai lần.
    async fn send(&self, tenant: &TenantContext, row: Refund) -> Result<Refund, Error> {
        if row.status != PENDING || row.ledger_refund_id.is_some() {
            return Ok(row);
        }
        let db = tenant.db();
        let paid = db
            .read()
            .find::<Payment>()
            .filter(Payment::ID.eq(row.payment_id))
            .one()
            .await?
            .ok_or_else(|| Error::internal("the refunded payment vanished"))?;
        let amount = Money::from_columns(row.amount_minor, &row.currency)?;
        match (&self.ledger, paid.ledger_payment_id) {
            (Some(ledger), Some(ledger_payment)) => {
                let intent = NewRefund::new(
                    ledger_payment,
                    amount,
                    row.reason.clone(),
                    format!("orders:refund:{}", row.id),
                );
                let answer = match ledger.refund(tenant, Actor::system(), intent).await {
                    Ok(answer) => answer.into_inner(),
                    // Cổng / sổ từ chối hẳn (không hỗ trợ hoàn, vượt số còn lại): lượt hoàn hỏng,
                    // trả lại phần đã giữ chỗ. Lỗi tạm (5xx, 409, 429) giữ `pending`: gửi lại cùng
                    // `Idempotency-Key` gửi lại lệnh hoàn cùng mã (cùng luật `refund_refused` của `ledger`).
                    Err(error) if autoxide_ledger::api::refund_refused(&error) => {
                        self.finish(tenant, row.id, FAILED, None).await?;
                        return Err(error);
                    }
                    Err(error) => return Err(error),
                };
                match answer.status.as_str() {
                    "succeeded" => self.finish(tenant, row.id, SUCCEEDED, Some(answer.id)).await?,
                    "failed" => self.finish(tenant, row.id, FAILED, Some(answer.id)).await?,
                    _ => self.note_ledger_refund(tenant, row.id, answer.id).await?,
                }
            }
            _ => self.finish(tenant, row.id, MANUAL, None).await?,
        }
        // Đọc trên kết nối ghi (thấy ngay lượt hoàn vừa kết thúc): transaction ngắn chỉ đọc rồi bỏ.
        let transaction = db.begin_write().await?;
        let stored = transaction.find::<Refund>().filter(Refund::ID.eq(row.id)).one().await?;
        transaction.rollback().await?;
        stored.ok_or_else(|| Error::internal("a refund vanished"))
    }

    async fn note_ledger_refund(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        ledger_refund: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Refund>()
            .set(Refund::LEDGER_REFUND_ID, Some(ledger_refund))
            .set(Refund::UPDATED_AT, crate::service::now())
            .filter(Refund::ID.eq(id))
            .filter(Refund::LEDGER_REFUND_ID.is_null())
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Kết thúc lượt hoàn `id` (còn `pending`) với `status`. Thành công (`succeeded` / `manual`):
    /// cộng vào tiền đã hoàn của đơn và khoản, phát `orders.refund_completed` — một transaction.
    /// Gọi lại vô hại.
    async fn finish(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        status: &'static str,
        ledger_refund: Option<Uuid>,
    ) -> Result<(), Error> {
        let (db, outbox) = (tenant.db(), &self.outbox);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let Some(found) = transaction.find::<Refund>().filter(Refund::ID.eq(id)).one().await?
            else {
                return Ok(());
            };
            let current = crate::lifecycle::lock(&transaction, found.order_id).await?;
            let Some(row) =
                transaction.find::<Refund>().for_update().filter(Refund::ID.eq(id)).one().await?
            else {
                return Ok(());
            };
            if row.status != PENDING {
                return Ok(());
            }
            let now = crate::service::now();
            let mut done = transaction
                .update::<Refund>()
                .set(Refund::STATUS, status.to_owned())
                .set(Refund::UPDATED_AT, now);
            if ledger_refund.is_some() {
                done = done.set(Refund::LEDGER_REFUND_ID, ledger_refund);
            }
            done.filter(Refund::ID.eq(row.id)).exec().await?;
            if status == FAILED {
                transaction.commit().await?;
                return Ok(());
            }
            let refunded_on_payment: i64 = transaction
                .find::<Refund>()
                .filter(Refund::PAYMENT_ID.eq(row.payment_id))
                .filter(Refund::STATUS.is_in([SUCCEEDED.to_owned(), MANUAL.to_owned()]))
                .all()
                .await?
                .iter()
                .map(|refund| refund.amount_minor)
                .sum();
            if let Some(paid) =
                transaction.find::<Payment>().filter(Payment::ID.eq(row.payment_id)).one().await?
            {
                let state = if refunded_on_payment >= paid.amount_minor {
                    payments::REFUNDED
                } else {
                    payments::REFUNDED_PARTIAL
                };
                transaction
                    .update::<Payment>()
                    .set(Payment::STATUS, state.to_owned())
                    .set(Payment::UPDATED_AT, now)
                    .filter(Payment::ID.eq(paid.id))
                    .exec()
                    .await?;
            }
            // Dòng đơn đã khoá (`lock`): cộng trên giá trị vừa đọc như trước.
            let total = current.refunded_minor + row.amount_minor;
            let state = if total >= current.paid_minor { "refunded" } else { "partially_refunded" };
            transaction
                .update::<Order>()
                .set(Order::REFUNDED_MINOR, total)
                .set(Order::PAYMENT_STATUS, state.to_owned())
                .set(Order::UPDATED_AT, now)
                .filter(Order::ID.eq(current.id))
                .exec()
                .await?;
            let event = RefundCompleted(Change::after(json!({
                "order_id": current.id, "tenant_id": current.tenant_id.as_uuid(),
                "org_id": current.org_id, "channel": current.channel, "refund_id": row.id,
                "return_id": row.return_id, "payment_id": row.payment_id,
                "amount": Money::from_columns(row.amount_minor, &row.currency)?,
                "manual": status == MANUAL, "reason": row.reason,
            })));
            outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    Some(format!("orders.order:{}", current.id)),
                    &event,
                )
                .await?;
            transaction.commit().await?;
            Ok(())
        })
        .await
    }

    /// `ledger` báo đã hoàn xong lượt `ledger_refund` (lượt hoàn báo sau của cổng).
    pub(crate) async fn ledger_refunded(
        &self,
        tenant: &TenantContext,
        ledger_refund: Uuid,
    ) -> Result<(), Error> {
        // Đọc trên kết nối ghi (lượt hoàn vừa ghi `ledger_refund_id`): transaction ngắn chỉ đọc rồi bỏ.
        let transaction = tenant.db().begin_write().await?;
        let found = transaction
            .find::<Refund>()
            .filter(Refund::LEDGER_REFUND_ID.eq(Some(ledger_refund)))
            .one()
            .await?;
        transaction.rollback().await?;
        match found {
            Some(row) => self.finish(tenant, row.id, SUCCEEDED, None).await,
            None => Ok(()),
        }
    }

    /// Hoàn toàn bộ phần còn lại của mọi khoản đã thu của đơn đã huỷ (mã tham chiếu theo khoản:
    /// gọi lại không hoàn hai lần).
    pub(crate) async fn refund_cancelled(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        self.refund_cancelled_keeping(tenant, id, 0).await
    }

    /// Như [`refund_cancelled`](Self::refund_cancelled) nhưng giữ lại `keep` của khoản trả trước
    /// (người mua huỷ sau mốc chốt). Mã tham chiếu như nhau: gọi lại không hoàn hai lần.
    pub(crate) async fn refund_cancelled_keeping(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        keep: i64,
    ) -> Result<(), Error> {
        let read = tenant.db().read();
        let collected = read
            .find::<Payment>()
            .filter(Payment::ORDER_ID.eq(id))
            .filter(Payment::STATUS.is_in(payments::COLLECTED.map(str::to_owned)))
            .all()
            .await?;
        for row in collected {
            let reference = format!("orders:{id}:cancel:{}", row.id);
            let earlier = read
                .find::<Refund>()
                .filter(Refund::PAYMENT_ID.eq(row.id))
                .filter(Refund::STATUS.ne(FAILED.to_owned()))
                .all()
                .await?;
            if let Some(same) = earlier.iter().find(|refund| refund.reference == reference) {
                // Lần gọi trước đã ghi: gửi lại nếu chưa gửi được.
                self.send(tenant, same.clone()).await?;
                continue;
            }
            let used: i64 = earlier.iter().map(|refund| refund.amount_minor).sum();
            let kept = if row.purpose == crate::advance::PURPOSE_ADVANCE { keep.max(0) } else { 0 };
            let left = row.amount_minor - used - kept;
            if left <= 0 {
                continue;
            }
            let request = RefundRequest {
                order_id: id,
                amount: Money::from_columns(left, &row.currency)?,
                reason: "order_cancelled".to_owned(),
                reference,
                return_id: None,
                payment_id: Some(row.id),
                created_by: None,
            };
            self.refund(tenant, request).await?;
        }
        Ok(())
    }
}

/// Nghe `ledger.payment_refunded` (chỉ khoản của `orders`).
pub(crate) struct LedgerRefunds(pub Arc<OrdersService>);

#[autoxide_kernel::async_trait]
impl EventHandler for LedgerRefunds {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let payload = &event.payload;
        if payload["source_module"].as_str() != Some("orders") {
            return Ok(());
        }
        let Some(id) = payload["refund_id"].as_str().and_then(|id| id.parse::<Uuid>().ok()) else {
            return Ok(());
        };
        self.0.ledger_refunded(&event.tenant, id).await
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::OrderRefunds for OrdersService {
    async fn refund(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        amount: Money,
        reason: &str,
        reference: &str,
    ) -> Result<Submitted<Uuid>, Error> {
        let request = RefundRequest {
            order_id: id,
            amount,
            reason: reason.to_owned(),
            reference: reference.to_owned(),
            return_id: None,
            payment_id: None,
            created_by: None,
        };
        Ok(match OrdersService::refund(self, tenant, request).await? {
            Submitted::Created(row) => Submitted::Created(row.id),
            Submitted::Replayed(row) => Submitted::Replayed(row.id),
        })
    }
}

impl OrdersService {
    /// Nhân viên hoàn tay (`POST /{id}/refunds`, tool `refund_order`): cần `orders.refund` ở nút
    /// bán của đơn.
    pub(crate) async fn staff_refund(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        order_id: Uuid,
        amount: Money,
        reason: String,
        reference: String,
    ) -> Result<Submitted<Refund>, Error> {
        principal.require(&crate::permissions::REFUND)?;
        let row = self.order(tenant, order_id).await?;
        let target = autoxide_kernel::access::OrgTarget::new(
            autoxide_kernel::tenancy::OrgId::from_uuid(row.org_id),
            None,
        );
        principal.require_at(&tenant.db().read(), &crate::permissions::REFUND, target).await?;
        let request = RefundRequest {
            order_id,
            amount,
            reason,
            reference,
            return_id: None,
            payment_id: None,
            created_by: Some(principal.user_id()),
        };
        self.refund(tenant, request).await
    }

    /// Các lượt hoàn của đơn `order_id` (nhân viên có `orders.read` ở nút bán), cũ trước.
    pub(crate) async fn order_refunds(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        order_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Refund>, Error> {
        self.staff_order(tenant, principal, order_id).await?;
        // Theo thứ tự tạo (id UUIDv7), keyset trong database (index `orders_refunds_order_page_idx`).
        tenant
            .db()
            .read()
            .find::<Refund>()
            .filter(Refund::ORDER_ID.eq(order_id))
            .page(Refund::ID, page)
            .await
    }
}
