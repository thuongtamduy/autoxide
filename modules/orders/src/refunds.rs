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

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler};
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::reference::{self, Reference, Submitted};
use autoxide_ledger::api::NewRefund;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

use crate::entity::order::Model as Order;
use crate::entity::payment::Model as Payment;
use crate::entity::refund::{self, Model as Refund};
use crate::errors;
use crate::events::{RefundCompleted, RefundSnapshot};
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
    if raw.len() <= autoxide_kernel::unstable::reference::MAX_LENGTH {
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
        let fingerprint = fingerprint_of(
            request.order_id,
            request.amount,
            &reason,
            request.return_id,
            request.payment_id,
        )?;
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
                send_lease_until: None,
            };
            transaction.insert(saved.clone()).exec().await?;
            transaction.commit().await?;
            Ok(Submitted::Created(saved))
        })
        .await?;
        let created = matches!(submitted, Submitted::Created(_));
        let row = self.dispatch(tenant, submitted.into_inner()).await?;
        Ok(if created { Submitted::Created(row) } else { Submitted::Replayed(row) })
    }

    /// Nhận việc rồi gửi lượt hoàn `row` (xem [`claim`]). Lượt đã xong, đã có mã của `ledger`, hay đang được lời gọi
    /// khác gửi (chưa hết hạn nhận việc): trả lượt hoàn như hiện có, không gửi chen. Gửi lỗi: trả việc (lời gọi lại
    /// hay job gửi lại được ngay), đếm `orders_refund_send_failures_total`, trả lỗi.
    async fn dispatch(&self, tenant: &TenantContext, row: Refund) -> Result<Refund, Error> {
        if row.status != PENDING || row.ledger_refund_id.is_some() {
            return Ok(row);
        }
        let Some(row) = claim(tenant, row.id, None).await? else {
            return latest(tenant, row.id).await;
        };
        let (id, lease) = (row.id, row.send_lease_until);
        match self.send(tenant, row).await {
            Ok(sent) => {
                // Lần gửi đã xong (dù lượt hoàn còn chờ `ledger`): trả việc, job đọc lại kết quả được ngay khi tới hạn.
                if let Err(released) = release(tenant, id, lease).await {
                    tracing::warn!(refund_id = %id, code = released.code(), "refund claim not released; it expires by itself");
                }
                Ok(sent)
            }
            Err(error) => {
                // Bị từ chối hẳn: `send` đã ghi `failed` và đếm riêng.
                if !autoxide_ledger::api::refund_refused(&error) {
                    metrics::counter!("orders_refund_send_failures_total").increment(1);
                    if let Err(released) = release(tenant, id, lease).await {
                        tracing::warn!(refund_id = %id, code = released.code(), "refund claim not released; it expires by itself");
                    }
                }
                Err(error)
            }
        }
    }

    /// Gửi lượt hoàn `pending` chưa gửi: qua cổng nếu khoản thu qua cổng, không thì `manual`. Gửi
    /// lại (lệnh cùng `reference` sau lỗi mạng) gọi lại cổng với cùng mã — cổng không hoàn hai lần.
    /// Lượt đã có mã của `ledger` (đang chờ event `ledger.payment_refunded`): chỉ đọc lại kết quả ở `ledger` (job:
    /// event tới trước khi mã kịp ghi, hay `ledger` kết thúc `failed` — không có event).
    async fn send(&self, tenant: &TenantContext, row: Refund) -> Result<Refund, Error> {
        if row.status != PENDING {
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
                let key = format!("orders:refund:{}", row.id);
                // `ledger` đã giữ chỗ lượt hoàn này ở lần gửi trước (đối tác lỗi tạm sau đó): từ đây lịch
                // `ledger.retry_refunds` là bên DUY NHẤT gửi lại tới đối tác — `orders` gửi chen thì đối tác có thể
                // nhận hai lần gửi cùng lúc và `ledger` phải xếp lượt hoàn vào `unknown`. Chỉ ghi mã của `ledger`
                // rồi chờ event `ledger.payment_refunded` (hay ghi kết quả nếu đã có).
                if let Some(found) =
                    ledger.refund_by_reference(tenant, ledger_payment, &key).await?
                {
                    match found.status.as_str() {
                        "succeeded" => {
                            self.finish(tenant, row.id, SUCCEEDED, Some(found.id)).await?
                        }
                        "failed" => self.finish(tenant, row.id, FAILED, Some(found.id)).await?,
                        _ => self.note_ledger_refund(tenant, row.id, found.id).await?,
                    }
                    return latest(tenant, row.id).await;
                }
                // Đã có mã của `ledger` mà tra không thấy (`Ledger` cài ngoài không tra được): không gửi lại — có thể
                // chen lịch gửi lại của chính nó. Người vận hành xem.
                if row.ledger_refund_id.is_some() {
                    tracing::error!(refund_id = %row.id, "the ledger does not find this refund any more; check it at the ledger");
                    return Ok(row);
                }
                let intent = NewRefund::new(ledger_payment, amount, row.reason.clone(), key);
                let answer = match ledger.refund(tenant, Actor::system(), intent).await {
                    Ok(answer) => answer.into_inner(),
                    // Cổng / sổ từ chối hẳn (không hỗ trợ hoàn, vượt số còn lại): lượt hoàn hỏng,
                    // trả lại phần đã giữ chỗ. Lỗi tạm (5xx, 409, 429) giữ `pending`: gửi lại cùng
                    // `Idempotency-Key` gửi lại lệnh hoàn cùng mã (cùng luật `refund_refused` của `ledger`).
                    Err(error) if autoxide_ledger::api::refund_refused(&error) => {
                        self.finish(tenant, row.id, FAILED, None).await?;
                        // Người mua chưa được hoàn: người vận hành phải thấy (ngoài mục `refund_failed` mà `ledger`
                        // mở khi đối tác không hoàn được).
                        metrics::counter!("orders_refunds_refused_total").increment(1);
                        tracing::error!(order_id = %row.order_id, refund_id = %row.id, code = error.code(), "refund refused; the buyer must be refunded by hand");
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
            // Đã nằm ở `ledger` mà giờ không có `ledger` (cấu hình đổi): không bao giờ ghi "đã hoàn tay".
            _ if row.ledger_refund_id.is_some() => {
                tracing::error!(refund_id = %row.id, "a refund sent to the ledger cannot be checked: the ledger is not available");
                return Ok(row);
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
            let event = RefundCompleted(Change::created(RefundSnapshot {
                order_id: current.id,
                tenant_id: current.tenant_id.as_uuid(),
                org_id: current.org_id,
                channel: current.channel.clone(),
                refund_id: row.id,
                return_id: row.return_id,
                payment_id: row.payment_id,
                amount: Money::from_columns(row.amount_minor, &row.currency)?,
                manual: status == MANUAL,
                reason: row.reason.clone(),
            }));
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

    /// Gửi các lượt hoàn `pending` chưa gửi được của đơn `order_id` (sau khi huỷ, hay gọi huỷ lại), mỗi lượt qua
    /// [`dispatch`](Self::dispatch): lượt đang được lời gọi khác / job gửi thì bỏ qua. Lỗi gửi không trả về bên gọi —
    /// việc huỷ đã xong, lượt hoàn còn `pending`, job `orders.resend_refunds` gửi lại —; chỉ ghi log và số đo.
    pub(crate) async fn send_order_refunds(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
    ) -> Result<(), Error> {
        let waiting = tenant
            .db()
            .read_latest()
            .find::<Refund>()
            .filter(Refund::ORDER_ID.eq(order_id))
            .filter(Refund::STATUS.eq(PENDING.to_owned()))
            .filter(Refund::LEDGER_REFUND_ID.is_null())
            .all()
            .await?;
        for row in waiting {
            if let Err(error) = self.dispatch(tenant, row).await {
                tracing::warn!(order_id = %order_id, code = error.code(), "refund not sent yet; resent later");
            }
        }
        Ok(())
    }

    /// Job `orders.resend_refunds`: lượt hoàn `pending` chưa gửi được tới `ledger`, không đổi gì quá [`STALE_AFTER`]
    /// (mọi khách) → gửi lại cùng mã ở `ledger` (`orders:refund:<id>`, cổng không hoàn hai lần). Lượt chờ quá
    /// [`OVERDUE_AFTER`] ghi log lỗi mỗi lần (người vận hành phải xem: vd khoản ở `ledger` đang `needs_review`). Trả
    /// số lượt đã gửi lại.
    pub(crate) async fn resend_refunds(&self, database: &AllTenants<'_>) -> Result<u64, Error> {
        let now = crate::service::now();
        let stale = now - STALE_AFTER;
        let checked = now - CHECK_AFTER;
        // tenant-scope: job gửi lại lượt hoàn treo của mọi khách; mỗi lượt xử lý qua khách của nó.
        let all = database.read();
        // Hai lô riêng: lượt chưa tới `ledger` (gửi lại, mỗi 5 phút) không xếp hàng sau lượt đang chờ đối tác (chỉ đọc
        // lại kết quả ở `ledger`, thưa hơn).
        let unsent: Vec<(TenantKey, Uuid)> = all
            .find::<Refund>()
            .filter(Refund::STATUS.eq(PENDING.to_owned()))
            .filter(Refund::LEDGER_REFUND_ID.is_null())
            .filter(Refund::UPDATED_AT.lt(stale))
            .select((Refund::TENANT_ID, Refund::ID))
            .order_asc(Refund::UPDATED_AT)
            .limit(crate::jobs::BATCH)
            .all()
            .await?;
        let waiting: Vec<(TenantKey, Uuid)> = all
            .find::<Refund>()
            .filter(Refund::STATUS.eq(PENDING.to_owned()))
            .filter(Refund::LEDGER_REFUND_ID.is_not_null())
            .filter(Refund::UPDATED_AT.lt(checked))
            .select((Refund::TENANT_ID, Refund::ID))
            .order_asc(Refund::UPDATED_AT)
            .limit(crate::jobs::BATCH)
            .all()
            .await?;
        let due = unsent
            .into_iter()
            .map(|row| (row, stale))
            .chain(waiting.into_iter().map(|row| (row, checked)));
        let mut sent = 0;
        for ((tenant_id, id), before) in due {
            // Một khách lỗi (vd đã gỡ khỏi danh bạ) không chặn cả lô.
            let tenant = match self.databases.tenant(TenantId::from_uuid(tenant_id.as_uuid())).await
            {
                Ok(tenant) => tenant,
                Err(error) => {
                    tracing::warn!(refund_id = %id, code = error.code(), "refund's tenant not available; skipped");
                    continue;
                }
            };
            // Lỗi database ở một lượt không cắt ngang cả lô.
            let row = match claim(&tenant, id, Some(before)).await {
                Ok(Some(row)) => row,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(refund_id = %id, code = error.code(), "refund not claimed; retried later");
                    continue;
                }
            };
            sent += 1;
            let overdue =
                if row.ledger_refund_id.is_some() { WAITING_OVERDUE } else { OVERDUE_AFTER };
            if row.created_at < now - overdue {
                metrics::counter!("orders_refunds_overdue_total").increment(1);
                tracing::error!(order_id = %row.order_id, refund_id = %id, ledger_refund_id = ?row.ledger_refund_id, "refund overdue; check it at the ledger");
            }
            let lease = row.send_lease_until;
            let outcome = self.send(&tenant, row).await;
            if let Err(error) = &outcome
                && !autoxide_ledger::api::refund_refused(error)
            {
                metrics::counter!("orders_refund_send_failures_total").increment(1);
                tracing::warn!(refund_id = %id, code = error.code(), "refund still not taken by the ledger; resent later");
            }
            if let Err(released) = release(&tenant, id, lease).await {
                tracing::warn!(refund_id = %id, code = released.code(), "refund claim not released; it expires by itself");
            }
        }
        Ok(sent)
    }
}

/// Thời hạn nhận việc gửi một lượt hoàn, và khoảng job chờ (kể từ lần đổi gần nhất) trước khi gửi lại lượt chưa ai gửi
/// được: lớn hơn hẳn thời gian một lần gửi tệ nhất của `ledger` (gọi đối tác), để không ai gửi chen lúc lần gửi trước
/// còn đang chờ đối tác.
pub(crate) const STALE_AFTER: Duration = Duration::from_mins(5);

/// Lượt hoàn chưa tới được `ledger` lâu hơn ngần này: báo lỗi cho người vận hành.
const OVERDUE_AFTER: Duration = Duration::from_hours(1);

/// Lượt hoàn đang chờ đối tác (đã ở `ledger`) được job đọc lại kết quả sau mỗi khoảng này (event `ledger.payment_refunded`
/// có thể bị lỡ, `ledger` kết thúc `failed` không có event).
const CHECK_AFTER: Duration = Duration::from_mins(30);

/// Lượt hoàn đang chờ đối tác lâu hơn ngần này (hoàn qua ngân hàng, ví thường vài ngày): báo lỗi cho người vận hành.
const WAITING_OVERDUE: Duration = Duration::from_hours(24 * 7);

/// Nhận việc gửi lượt hoàn `id` (còn `pending`, không ai đang gửi — `send_lease_until` trống hay đã qua; lời gọi: chưa
/// có mã của `ledger`; job (`stale`): không đổi gì từ trước mốc đó): đặt hạn nhận việc bằng một câu cập
/// nhật có điều kiện — mỗi lượt chỉ một bên nhận được, kể cả lời gọi lại và job cùng lúc, trên cả hai database. Trả
/// lượt hoàn khi nhận được.
async fn claim(
    tenant: &TenantContext,
    id: Uuid,
    stale: Option<autoxide_kernel::time::Timestamp>,
) -> Result<Option<Refund>, Error> {
    let now = crate::service::now();
    let transaction = tenant.db().begin_write().await?;
    let mut update = transaction
        .update::<Refund>()
        .set(Refund::UPDATED_AT, now)
        .set(Refund::SEND_LEASE_UNTIL, Some(now + STALE_AFTER))
        .filter(Refund::ID.eq(id))
        .filter(Refund::STATUS.eq(PENDING.to_owned()))
        .filter(
            autoxide_kernel::db::Cond::any()
                .with(Refund::SEND_LEASE_UNTIL.is_null())
                .with(Refund::SEND_LEASE_UNTIL.lt(Some(now))),
        );
    // Job: cả lượt đã có mã của `ledger` (chỉ đọc lại kết quả), không đổi gì từ trước `stale`. Lời gọi: chỉ lượt chưa
    // tới `ledger`.
    update = match stale {
        Some(stale) => update.filter(Refund::UPDATED_AT.lt(stale)),
        None => update.filter(Refund::LEDGER_REFUND_ID.is_null()),
    };
    let claimed = update.exec().await?;
    let row = transaction.find::<Refund>().filter(Refund::ID.eq(id)).one().await?;
    transaction.commit().await?;
    Ok(row.filter(|_| claimed == 1))
}

/// Trả việc gửi lượt hoàn `id` sau một lần gửi lỗi (chỉ khi vẫn là lần nhận việc `lease` của mình): lời gọi lại gửi
/// lại được ngay; job chờ [`STALE_AFTER`] kể từ lần thử này.
async fn release(
    tenant: &TenantContext,
    id: Uuid,
    lease: Option<autoxide_kernel::time::Timestamp>,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<Refund>()
        .set(Refund::SEND_LEASE_UNTIL, None::<autoxide_kernel::time::Timestamp>)
        .filter(Refund::ID.eq(id))
        .filter(Refund::SEND_LEASE_UNTIL.eq(lease))
        .exec()
        .await?;
    transaction.commit().await
}

/// Lượt hoàn `id` như vừa ghi (kết nối ghi).
async fn latest(tenant: &TenantContext, id: Uuid) -> Result<Refund, Error> {
    tenant
        .db()
        .read_latest()
        .find::<Refund>()
        .filter(Refund::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| Error::internal("a refund vanished"))
}

/// Dấu của nội dung một lượt hoàn (cùng `reference` + cùng dấu → lượt cũ).
fn fingerprint_of(
    order: Uuid,
    amount: Money,
    reason: &str,
    return_id: Option<Uuid>,
    payment: Option<Uuid>,
) -> Result<String, Error> {
    reference::fingerprint(&json!({
        "order": order, "amount": amount, "reason": reason, "return": return_id, "payment": payment,
    }))
}

/// Phần còn hoàn được của khoản `row` sau các lượt hoàn chưa hỏng `earlier`.
fn left_of(row: &Payment, earlier: &[Refund]) -> i64 {
    let used: i64 = earlier
        .iter()
        .filter(|refund| refund.payment_id == row.id && refund.status != FAILED)
        .map(|refund| refund.amount_minor)
        .sum();
    row.amount_minor - used
}

/// Mọi lượt hoàn của đơn và các khoản đã thu của nó (đọc trong transaction đã khoá dòng đơn).
async fn refund_basis(
    transaction: &TenantTx,
    order_id: Uuid,
) -> Result<(Vec<Refund>, Vec<Payment>), Error> {
    let earlier = transaction.find::<Refund>().filter(Refund::ORDER_ID.eq(order_id)).all().await?;
    let collected = transaction
        .find::<Payment>()
        .filter(Payment::ORDER_ID.eq(order_id))
        .filter(Payment::STATUS.is_in(payments::COLLECTED.map(str::to_owned)))
        .order_asc(Payment::ID)
        .all()
        .await?;
    Ok((earlier, collected))
}

/// Tiền của đơn `current` còn chưa giữ chỗ hoàn (tiền đã thu trừ các lượt hoàn chưa hỏng).
fn left_on_order(current: &Order, earlier: &[Refund]) -> i64 {
    current.paid_minor
        - earlier.iter().filter(|row| row.status != FAILED).map(|row| row.amount_minor).sum::<i64>()
}

/// Lượt hoàn `pending` sắp chèn cho một đơn.
struct Pending<'a> {
    payment: Uuid,
    amount: i64,
    reason: &'a str,
    reference: String,
    /// Lệnh nêu đúng khoản (huỷ đơn hoàn từng khoản): vào dấu nội dung như `RefundRequest::payment_id`.
    pinned: bool,
}

/// Chèn lượt hoàn `pending` cho đơn `current`.
async fn insert_pending(
    transaction: &TenantTx,
    tenant: &TenantContext,
    current: &Order,
    pending: Pending<'_>,
) -> Result<Refund, Error> {
    let money = Money::from_columns(pending.amount, &current.currency)?;
    let at = crate::service::now();
    let payment = pending.pinned.then_some(pending.payment);
    let saved = Refund {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        order_id: current.id,
        return_id: None,
        payment_id: pending.payment,
        reference_fingerprint: fingerprint_of(current.id, money, pending.reason, None, payment)?,
        reference: pending.reference,
        amount_minor: pending.amount,
        currency: current.currency.clone(),
        status: PENDING.to_owned(),
        ledger_refund_id: None,
        reason: pending.reason.to_owned(),
        created_by: None,
        created_at: at,
        updated_at: at,
        send_lease_until: None,
    };
    transaction.insert(saved.clone()).exec().await?;
    Ok(saved)
}

/// Trong transaction huỷ đơn `current` (đã khoá, vừa chuyển `cancelled`): ghi lượt hoàn `pending` cho phần còn lại
/// của mọi khoản đã thu, giữ lại `keep` của khoản trả trước. Mã tham chiếu theo khoản (`orders:<đơn>:cancel:<khoản>`):
/// khoản đã có lượt hoàn huỷ thì bỏ qua — không bao giờ hai lượt hoàn huỷ cho một khoản. Tổng không vượt tiền đã thu
/// của đơn trừ các lượt hoàn khác chưa hỏng. Không gọi mạng (gửi sau commit).
pub(crate) async fn reserve_cancel_refunds(
    transaction: &TenantTx,
    tenant: &TenantContext,
    current: &Order,
    keep: i64,
) -> Result<(), Error> {
    let (mut earlier, collected) = refund_basis(transaction, current.id).await?;
    let mut left_on_order = left_on_order(current, &earlier);
    for row in collected {
        let reference = format!("orders:{}:cancel:{}", current.id, row.id);
        if earlier.iter().any(|refund| refund.reference == reference) {
            continue;
        }
        let kept = if row.purpose == crate::advance::PURPOSE_ADVANCE { keep.max(0) } else { 0 };
        let amount = (left_of(&row, &earlier) - kept).min(left_on_order);
        if amount <= 0 {
            continue;
        }
        let pending =
            Pending { payment: row.id, amount, reason: CANCEL_REASON, reference, pinned: true };
        let saved = insert_pending(transaction, tenant, current, pending).await?;
        left_on_order -= amount;
        earlier.push(saved);
    }
    Ok(())
}

/// Trong transaction huỷ một phần đơn `current` (đã khoá): ghi lượt hoàn `pending` tổng `amount` (không vượt tiền còn
/// hoàn được của đơn), lấy lần lượt từ khoản còn nhiều nhất — đủ số dù tiền nằm ở nhiều khoản (trả trước + phần còn
/// lại). Mã của mỗi lượt là `base` + khoản; `base` đã có thì không ghi lại. Không gọi mạng (gửi sau commit).
pub(crate) async fn reserve_share(
    transaction: &TenantTx,
    tenant: &TenantContext,
    current: &Order,
    amount: i64,
    reason: &str,
    base: &str,
) -> Result<(), Error> {
    let (mut earlier, mut collected) = refund_basis(transaction, current.id).await?;
    let prefix = format!("{base}:");
    if earlier.iter().any(|refund| refund.reference.starts_with(&prefix)) {
        return Ok(());
    }
    let mut owed = amount.min(left_on_order(current, &earlier));
    // Khoản qua cổng trước, khoản trả bằng điểm / thẻ quà tặng (`tender.*`) sau cùng: lượt hoàn của khoản đó ghi
    // `manual` mà không ai trả lại điểm khi huỷ một phần — chỉ dùng tới khi tiền qua cổng không đủ.
    collected.sort_by_key(|row| {
        (
            row.method.starts_with(crate::tenders::METHOD_PREFIX),
            std::cmp::Reverse(left_of(row, &earlier)),
        )
    });
    for row in collected {
        if owed <= 0 {
            break;
        }
        let share = owed.min(left_of(&row, &earlier));
        if share <= 0 {
            continue;
        }
        let reference = short_reference(&format!("{prefix}{}", row.id));
        let pending = Pending { payment: row.id, amount: share, reason, reference, pinned: false };
        earlier.push(insert_pending(transaction, tenant, current, pending).await?);
        owed -= share;
    }
    if owed > 0 {
        // Không xảy ra khi tiền đã thu của đơn khớp các khoản đã thu; nếu có thì người vận hành phải thấy.
        tracing::error!(order_id = %current.id, missing = owed, "cancelled lines owe more than the collected payments hold");
    }
    Ok(())
}

/// Lý do của lượt hoàn khi huỷ đơn (gửi cả sang cổng).
const CANCEL_REASON: &str = "order_cancelled";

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
