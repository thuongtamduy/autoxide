//! Lần thử thanh toán mới sau một lượt thu hỏng (UT-6 L4). Khoản `pending` của đơn trỏ tới lượt thu ở
//! `ledger` đã `failed` (đối tác báo người mua từ chối / bỏ dở) thì mở lại (`payment-link`) không
//! được trả lại lượt cũ: khoản cũ thành `superseded`, khoản mới mang lần thử n+1 (mã tham chiếu mới
//! `orders:<đơn>:<mục đích>:<n+1>` — `ledger` tạo lượt thu mới, không trả lại lượt cũ), nên người mua
//! nhận `payment_id`, `status_token` và `ledger_payment_id` mới.
//!
//! Lượt `expired` ở `ledger` cũng được thay, nhưng thực tế hiếm: hạn của đơn là hạn của lượt thu, nên khi
//! lượt thu hết hạn thì đơn thường đã quá hạn và mở lại trả `orders.payment_expired`.
//!
//! Lượt cũ đã kết thúc ở `ledger` (và ở đối tác: hợp đồng `PaymentGateway` không có lệnh huỷ lượt thu, nên
//! bộ nối chỉ được báo `Failed` khi đối tác đã chốt kết quả cuối). Nếu đối tác vẫn báo đã thu lượt cũ (hiếm, sai thứ tự thông báo)
//! thì tiền đó được hoàn qua lệnh hoàn của đối tác (`Ledger::refund`: core không giữ tiền), theo
//! mã tham chiếu ổn định — event giao lại không hoàn hai lần — và ghi `orders.payment_recorded`
//! (`superseded: true`) một lần để audit.
//!
//! Đọc / ghi qua handle `tenant.db()` của kernel (luật raw-database).

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_ledger::api::NewRefund;
use serde_json::json;
use uuid::Uuid;

use crate::api::OrderStatus;
use crate::entity::payment::Model as Payment;
use crate::events::{PaymentRecorded, PaymentSnapshot};
use crate::payments::{self, PENDING};
use crate::service::OrdersService;

/// Khoản đã được thay bằng một lần thử mới (lượt thu của nó hỏng hay hết hạn ở `ledger`).
pub(crate) const SUPERSEDED: &str = "superseded";
/// Trạng thái kết thúc không thu được của một lượt thu ở `ledger`.
const LEDGER_ENDED: [&str; 2] = ["failed", "expired"];
/// Lý do hoàn ghi ở `ledger`.
const REFUND_REASON: &str = "superseded_payment";

impl OrdersService {
    /// Khoản `pending` mới nhất của đơn `order_id` trỏ tới lượt thu đã hỏng / hết hạn ở `ledger`: thay
    /// bằng lần thử mới (chưa có lượt thu; [`OrdersService::start_payment`] tạo sau). Không có gì để
    /// thay thì không làm gì. Hai lần gọi cùng lúc chỉ một lần thay (khoá dòng đơn, cập nhật có điều
    /// kiện `status = pending`).
    pub(crate) async fn replace_ended_attempt(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
    ) -> Result<(), Error> {
        let Some(ledger) = self.ledger.clone() else {
            return Ok(());
        };
        let db = tenant.db();
        let Some(row) = db
            .read()
            .find::<Payment>()
            .filter(Payment::ORDER_ID.eq(order_id))
            .filter(Payment::STATUS.eq(PENDING.to_owned()))
            .filter(Payment::LEDGER_PAYMENT_ID.is_not_null())
            // Phần còn lại của đơn trả trước có lần thử riêng (`reopen_balance`).
            .filter(Payment::PURPOSE.ne(crate::advance::PURPOSE_BALANCE.to_owned()))
            .order_desc(Payment::ID)
            .one()
            .await?
        else {
            return Ok(());
        };
        let Some(ledger_payment) = row.ledger_payment_id else {
            return Ok(());
        };
        // Gọi `ledger` ngoài transaction ghi.
        let ended = ledger
            .payment(tenant, ledger_payment)
            .await?
            .is_some_and(|found| LEDGER_ENDED.contains(&found.status.as_str()));
        if !ended {
            return Ok(());
        }
        let transaction = db.begin_write().await?;
        let current = crate::lifecycle::lock(&transaction, order_id).await?;
        let at = crate::service::now();
        // Kiểm lại trên dòng đã khoá (bên gọi kiểm trên bản đọc trước đó): đơn vừa được trả, bị huỷ hay vừa
        // quá hạn thì không mở lần thử mới.
        if current.status != OrderStatus::PendingPayment.as_str() {
            transaction.rollback().await?;
            return Err(crate::errors::invalid_transition(
                OrderStatus::parse(&current.status).unwrap_or(OrderStatus::Cancelled),
                OrderStatus::Confirmed,
            ));
        }
        if current.payment_due_at.is_some_and(|due| due <= at) {
            transaction.rollback().await?;
            return Err(crate::errors::payment_expired());
        }
        let moved = transaction
            .update::<Payment>()
            .set(Payment::STATUS, SUPERSEDED.to_owned())
            .set(Payment::UPDATED_AT, at)
            .filter(Payment::ID.eq(row.id))
            .filter(Payment::STATUS.eq(PENDING.to_owned()))
            .exec()
            .await?;
        if moved == 0 {
            // Một lần gọi khác vừa thay (hay khoản vừa được thu): không làm gì thêm.
            transaction.rollback().await?;
            return Ok(());
        }
        // Tiền tố so đúng từng ký tự (mã tham chiếu do chính module dựng): cùng kết quả trên hai database.
        let attempts = transaction
            .find::<Payment>()
            .filter(Payment::ORDER_ID.eq(order_id))
            .filter(Payment::PURPOSE.eq(row.purpose.clone()))
            .filter(
                Payment::REFERENCE.starts_with_verbatim(&attempt_prefix(order_id, &row.purpose)),
            )
            .count()
            .await?;
        let attempt = u32::try_from(attempts).unwrap_or(u32::MAX).saturating_add(1);
        transaction
            .insert(Payment {
                id: Uuid::now_v7(),
                tenant_id: row.tenant_id,
                order_id,
                purpose: row.purpose.clone(),
                method: row.method.clone(),
                gateway: None,
                ledger_payment_id: None,
                external_id: None,
                reference: payments::reference(order_id, &row.purpose, attempt),
                amount_minor: row.amount_minor,
                currency: row.currency.clone(),
                tendered_minor: row.tendered_minor,
                status: PENDING.to_owned(),
                action: None,
                expires_at: current.payment_due_at,
                succeeded_at: None,
                installment: row.installment.clone(),
                created_at: at,
                updated_at: at,
            })
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(order_id = %order_id, attempt, "payment attempt replaced after the previous one ended");
        // Lượt thu cũ đã hết (`failed` / `expired` ở `ledger`) nhưng link ở đối tác có thể còn mở: bảo đối tác đóng,
        // ngoài transaction. Lỗi thì chỉ log — lần thử mới vẫn mở; tiền về qua link cũ sau đó là tiền về muộn,
        // đi đường hoàn của `refund_superseded`.
        if let Err(error) = ledger.cancel_at_partner(tenant, ledger_payment).await {
            tracing::warn!(
                order_id = %order_id,
                code = error.code(),
                "the previous collection could not be cancelled at the payment partner"
            );
        }
        Ok(())
    }

    /// `ledger` báo đã thu lượt `ledger_payment` của khoản `row` đã bị thay (`superseded`): không cộng
    /// vào đơn; ghi audit một lần rồi hoàn qua đối tác. Gọi lại (event giao lại, lần hoàn trước lỗi)
    /// thì chỉ gửi lại lệnh hoàn cùng mã tham chiếu — `ledger` không hoàn hai lần.
    pub(crate) async fn refund_superseded(
        &self,
        tenant: &TenantContext,
        row: &Payment,
        ledger_payment: Uuid,
        amount: Money,
    ) -> Result<(), Error> {
        let db = tenant.db();
        let transaction = db.begin_write().await?;
        let order = crate::lifecycle::lock(&transaction, row.order_id).await?;
        let stored = transaction
            .find::<Payment>()
            .filter(Payment::ID.eq(row.id))
            .one()
            .await?
            .ok_or_else(crate::errors::order_not_found)?;
        if stored.succeeded_at.is_none() {
            // `succeeded_at` trên khoản `superseded`: đối tác đã thu lượt cũ (đánh dấu để chỉ ghi audit
            // một lần); trạng thái giữ `superseded` nên tiền này không tính vào đơn.
            let at = crate::service::now();
            transaction
                .update::<Payment>()
                .set(Payment::SUCCEEDED_AT, Some(at))
                .set(Payment::UPDATED_AT, at)
                .filter(Payment::ID.eq(stored.id))
                .exec()
                .await?;
            let event = PaymentRecorded(Change::created(PaymentSnapshot {
                order_id: row.order_id,
                org_id: order.org_id,
                payment_id: row.id,
                amount,
                late: true,
                superseded: true,
            }));
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    Some(format!("orders.order:{}", row.order_id)),
                    &event,
                )
                .await?;
        }
        transaction.commit().await?;
        let Some(ledger) = &self.ledger else {
            return Ok(());
        };
        let refund =
            NewRefund::new(ledger_payment, amount, REFUND_REASON, superseded_reference(row.id));
        match ledger.refund(tenant, Actor::system(), refund).await {
            // `Replayed`: lần trước đã gửi lệnh hoàn này — xong.
            Ok(_) => Ok(()),
            // Đối tác / sổ từ chối hẳn (không hỗ trợ hoàn, đã hoàn tay, chưa cấu hình): gửi lại không
            // bao giờ được, nên không để event thử lại tới dead-letter. `ledger` để lại mục ở hàng chờ đối
            // soát (`late_payment` của lượt thu này, hay `refund_failed`): người vận hành thấy và hoàn tay.
            Err(error) if autoxide_ledger::api::refund_refused(&error) => {
                tracing::warn!(
                    order_id = %row.order_id,
                    code = error.code(),
                    "superseded payment refused by the partner; left to the reconciliation queue"
                );
                Ok(())
            }
            // Lỗi tạm (5xx, 409, 429): event thử lại, cùng mã tham chiếu — `ledger` không hoàn hai lần.
            Err(error) => {
                tracing::warn!(order_id = %row.order_id, code = error.code(), "superseded payment not refunded yet");
                Err(error)
            }
        }
    }
}

/// Khoản `row` đã bị thay bằng lần thử mới: `superseded`, hay khoản phần còn lại `expired` mà
/// `reopen_balance` đặt trước khi có trạng thái `superseded` — tiền về cho nó không tính vào đơn mà được hoàn.
pub(crate) fn superseded(row: &Payment) -> bool {
    row.status == SUPERSEDED
        || (row.purpose == crate::advance::PURPOSE_BALANCE && row.status == "expired")
}

/// Khoản `row` là lần thử lại do [`OrdersService::replace_ended_attempt`] mở (lần thử thứ hai trở đi của
/// tiền đơn; phần còn lại của đơn trả trước có hạn riêng): hạn của nó không được vượt hạn cũ của đơn.
pub(crate) fn is_retry(row: &Payment) -> bool {
    row.purpose != crate::advance::PURPOSE_BALANCE
        && row
            .reference
            .rsplit(':')
            .next()
            .and_then(|attempt| attempt.parse::<u32>().ok())
            .is_some_and(|attempt| attempt > 1)
}

/// Phần đầu chung của mã tham chiếu mọi lần thử của một mục đích (`orders:<đơn>:<mục đích>:`).
fn attempt_prefix(order: Uuid, purpose: &str) -> String {
    format!("orders:{order}:{purpose}:")
}

/// Mã tham chiếu ổn định của lệnh hoàn lượt thu đã bị thay của khoản `payment`.
fn superseded_reference(payment: Uuid) -> String {
    format!("orders:payment:{payment}:superseded")
}
