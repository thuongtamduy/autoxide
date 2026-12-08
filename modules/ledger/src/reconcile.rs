//! Đối soát sổ với sao kê của đối tác, và hàng chờ sai lệch cần người xử lý (bước 36 mục 5).
//!
//! Đối soát một ngày (`POST /reconciliations`, lịch `ledger.reconcile` mỗi ngày cho hôm qua): kéo
//! sao kê → `ledger_statement_lines` (unique theo mã dòng, chạy lại không chép trùng) → khớp theo
//! mã giao dịch + số tiền. Thanh toán còn `pending` mà sao kê đã có tiền (webhook bị lạc) thì ghi
//! như đã thu; lệch số / không biết giao dịch / thiếu trong sao kê → `ledger_exceptions`. Phí trong
//! sao kê → bút toán Nợ `expense.gateway_fee` / Có `clearing.gateway`.

use autoxide_kernel::time::{Date, Timestamp};
use std::collections::HashSet;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::unstable::payment::StatementKind;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{AccountKey, Counterparty, LineAccount, NewEntry, NewLine};
use crate::entity::{
    Exception, Payment as PaymentRow, Reconciliation, Refund as RefundRow, StatementLine,
};
use crate::events;
use crate::payments::fresh;
use crate::permissions::{READ, RECONCILE};
use crate::service::{LedgerService, now};

pub(crate) const RECONCILE_JOB: &str = "ledger.reconcile";

/// Lịch hoàn tất mục chờ kẹt `resolving` (mỗi 5 phút).
pub(crate) const FINISH_RESOLVING: &str = "ledger.finish_resolving";

/// Mục chờ đang được một lệnh khớp / nhận số thực thu giữ trong lúc ghi thu.
pub(crate) const RESOLVING: &str = "resolving";
/// Cách xử lý "khớp" (`match`) và "nhận số thực thu" (`accept_received`).
pub(crate) const MATCH: &str = "match";
pub(crate) const ACCEPT_RECEIVED: &str = "accept_received";

/// `ledger.refund_unknown_needs_settlement` (409): mục `refund_unknown` chỉ giải bằng `settle-refund`.
fn settle_refund_instead() -> Error {
    Error::conflict(
        "ledger.refund_unknown_needs_settlement",
        "This refund's result is unknown: check it at the partner, then record the result with \
         `POST /api/v1/ledger/exceptions/{id}/settle-refund` (`partner_refunded` or `partner_not_refunded`). It \
         cannot be ignored or marked refunded outside while its amount is still reserved.",
    )
}

pub(crate) fn exception_not_found() -> Error {
    Error::not_found("ledger.exception_not_found", "There is no such item to resolve.")
}

/// Cách xử lý một mục chờ.
#[derive(Debug, Clone)]
pub(crate) enum Resolution {
    /// Ghi như đã thu cho thanh toán `payment_id`: chỉ khi số tiền thực thu đúng bằng số phải thu.
    Match(Uuid),
    /// Xác nhận riêng: ghi thanh toán `payment_id` đã thu đúng số tiền thực thu, kể cả khi lệch số
    /// phải thu (thiếu hay thừa) — event mang số thực thu.
    AcceptReceived(Uuid),
    Ignore,
    /// Đã hoàn ngoài hệ thống.
    RefundedOutside,
}

/// Loại mục chờ ghi được thành "đã thu" cho một thanh toán.
const MATCHABLE: [&str; 4] =
    ["amount_mismatch", "unmatched_credit", "unknown_in_statement", "missing_in_statement"];

fn amount_differs(received: Money, expected: Money) -> Error {
    Error::conflict(
        "ledger.amount_differs",
        "The partner collected {received} but the payment is for {expected}; resolve with \
         `accept_received` to record the amount collected.",
    )
    .with_param("received", received.minor().to_string())
    .with_param("expected", expected.minor().to_string())
}

/// Số tiền đối tác thực thu của mục chờ `item`, khi ghi nó cho thanh toán `payment` được: loại mục
/// ghi được, mục nói về đúng thanh toán đó (nếu có nêu), thanh toán chưa thu, cùng tiền tệ.
pub(crate) fn matchable(
    item: &Exception,
    details: &Value,
    payment: &PaymentRow,
) -> Result<Money, Error> {
    if !MATCHABLE.contains(&item.kind.as_str()) {
        return Err(Error::validation(vec![FieldError::new(
            "payment_id",
            "mismatch",
            "this kind of item cannot be matched to a payment",
        )]));
    }
    if let Some(named) = details["payment_id"].as_str()
        && named != payment.id.to_string()
    {
        return Err(Error::validation(vec![FieldError::new(
            "payment_id",
            "mismatch",
            "must be the payment named in the item",
        )]));
    }
    // Cùng luật với `capture`: tiền về cho thanh toán đã hết hạn hay đối tác đã báo hỏng vẫn ghi được (thành
    // `late_payment`), không trả 409.
    if !matches!(payment.status.as_str(), "pending" | "expired" | "failed" | "needs_review") {
        return Err(crate::payments::payment_state(&payment.status));
    }
    // Số thực thu: `received_minor` (+ tiền tệ của `received` / `amount`), hay `amount` / `received`
    // dạng tiền; mục "thiếu trong sao kê" không có số → số phải thu.
    let stated = ["received", "amount"]
        .iter()
        .find_map(|field| serde_json::from_value::<Money>(details[field].clone()).ok());
    let received = match (details["received_minor"].as_i64(), stated) {
        (Some(minor), Some(money)) => Money::new(minor, money.currency()),
        (Some(minor), None) => Money::from_columns(minor, &payment.amount_currency)?,
        (None, Some(money)) => money,
        (None, None) => Money::from_columns(payment.amount_minor, &payment.amount_currency)?,
    };
    if received.currency().code() != payment.amount_currency {
        return Err(Error::validation(vec![FieldError::new(
            "payment_id",
            "mismatch",
            "must be a payment in the currency of the money collected",
        )]));
    }
    Ok(received)
}

/// Tiền của mục chờ (`details`) nằm đúng chỗ thanh toán `payment` chờ tiền: khoản ngân hàng (`bank_transaction_id`)
/// phải vào đúng tài khoản ngân hàng của thanh toán chuyển khoản; khoản của đối tác thanh toán (`provider`) phải của
/// đúng đối tác của thanh toán qua cổng. Không thì ghi thu đặt tiền vào tài khoản của thanh toán (`cash.bank[…]`,
/// `clearing.gateway[…]`) trong khi tiền nằm ở chỗ khác — cùng luật với đường tự khớp (rà soát bảo mật 2026-11, M-1).
async fn same_place(
    tenant: &TenantContext,
    details: &Value,
    payment: &PaymentRow,
) -> Result<(), Error> {
    let mismatch = || {
        Error::validation(vec![FieldError::new(
            "payment_id",
            "mismatch",
            "must be a payment waiting for its money where this money arrived (the same bank account or payment partner)",
        )])
    };
    if let Some(txn) =
        details["bank_transaction_id"].as_str().and_then(|id| id.parse::<Uuid>().ok())
    {
        let account = tenant
            .db()
            .read()
            .find::<crate::entity::BankTransaction>()
            .filter(crate::entity::BankTransaction::ID.eq(txn))
            .one()
            .await?
            .map(|row| row.bank_account_id);
        // Biến động mơ hồ (đối tác không nêu ngân hàng, nhiều tài khoản cùng số): tiền ở một trong các tài khoản ứng viên
        // — người quyết chọn thanh toán chờ ở tài khoản tiền thật sự đã vào, trong số đó.
        let candidates: Vec<Uuid> = details["candidate_bank_account_ids"]
            .as_array()
            .map(|ids| ids.iter().filter_map(|id| id.as_str()?.parse().ok()).collect())
            .unwrap_or_default();
        let in_place = match payment.bank_account_id {
            Some(wanted) if candidates.len() > 1 => {
                account.is_some() && candidates.contains(&wanted)
            }
            wanted => account.is_some() && account == wanted,
        };
        if !in_place {
            return Err(mismatch());
        }
    } else if let Some(provider) = details["provider"].as_str()
        && (payment.bank_account_id.is_some() || payment.provider != provider)
    {
        return Err(mismatch());
    }
    Ok(())
}

/// Loại mục: tiền về sau hạn / sau khi đối tác báo hỏng.
pub(crate) const LATE_PAYMENT: &str = "late_payment";
/// Loại mục: đối tác (hay sổ) từ chối hoàn — tiền còn phải trả lại tay.
pub(crate) const REFUND_FAILED: &str = "refund_failed";

/// Lượt hoàn mà kết quả ở đối tác chưa rõ (đối tác có thể đã nhận lệnh): giữ phần giữ chỗ, người vận hành kiểm ở phía
/// đối tác, không hoàn tay khi chưa rõ (kiểm độc lập #698 vòng 3).
pub(crate) const REFUND_UNKNOWN: &str = "refund_unknown";

/// Đối tác báo đã hoàn một lượt `ledger` đã ghi hỏng: người vận hành đối chiếu (có thể đã hoàn tay — hoàn hai lần).
pub(crate) const REFUND_CONFLICT: &str = "refund_conflict";

/// Khoá chống trùng của mục `refund_conflict` của lượt hoàn `refund`.
pub(crate) fn refund_conflict_key(refund: Uuid) -> String {
    format!("refund_conflict:{refund}")
}

/// Khoá chống trùng của mục `refund_unknown` của lượt hoàn `refund`.
pub(crate) fn refund_unknown_key(refund: Uuid) -> String {
    format!("refund_unknown:{refund}")
}

/// Ghi chú của mục `late_payment` do `ledger` đóng khi module nguồn giữ khoản tiền.
const CLOSED_BY_SOURCE: &str =
    "Closed by the ledger: the source module counted this payment (e.g. the order went on).";

/// Ghi chú của mục `late_payment` / `refund_failed` do `ledger` tự đóng.
const CLOSED_BY_REFUND: &str =
    "Closed by the ledger: the payment was refunded in full through the partner.";

/// Khoá chống trùng của mục `late_payment` của thanh toán `payment`.
pub(crate) fn late_payment_key(payment: Uuid) -> String {
    format!("late_payment:{payment}")
}

/// Khoá chống trùng của mục `refund_failed` của lượt hoàn `reference` (mã của bên gọi, duy nhất theo thanh
/// toán) — có cả khi lượt hoàn bị từ chối trước khi có dòng hoàn.
pub(crate) fn refund_failed_key(payment: Uuid, reference: &str) -> String {
    format!("refund_failed:{payment}:{reference}")
}

/// Lý do xuyên khách của lịch `ledger.reconcile`: lịch chạy theo database (không có khách), việc tới hạn nằm rải ở mọi khách trên
/// database đó — quét mọi khách để tìm, rồi làm từng việc trong ngữ cảnh của đúng khách (`open_other_tenant`, cùng lý do).
pub(crate) const SWEEP_RECONCILE: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "ledger.reconcile",
        "Reconcile the payments of every tenant for the previous day with the statements of their payment partners.",
    );

impl LedgerService {
    /// `dyn Ledger::keep_late_payment`: module nguồn đã tính khoản `payment` (vd đơn đi tiếp) — đóng mục
    /// `late_payment` của nó (`kept`) để không ai hoàn tay tiền đơn đang dùng. Gọi lại vô hại.
    pub(crate) async fn keep_late_payment(
        &self,
        tenant: &TenantContext,
        payment: Uuid,
    ) -> Result<(), Error> {
        // Handle `tenant.db()` của kernel (luật raw-database); lỗi tạm thì bên gọi (event) thử lại.
        let db = tenant.db();
        // Gọi cho mọi khoản thu xong: tra theo khoá chống trùng (index unique), không có mục mở thì thôi (rà
        // #591 N-b). Tra trong transaction ghi, không ở kết nối đọc: mục vừa mở ngay trước event, bản sao đọc
        // có thể chưa thấy — bỏ sót thì mục bảo hoàn tay tiền của đơn đang đi tiếp.
        let transaction = db.begin_write().await?;
        let Some(item) = transaction
            .find::<Exception>()
            .filter(Exception::DEDUPE_KEY.eq(late_payment_key(payment)))
            .filter(Exception::STATUS.eq("open".to_owned()))
            .one()
            .await?
        else {
            transaction.rollback().await?;
            return Ok(());
        };
        // Đã có lượt hoàn đang chờ hay hỏng: nguồn vừa đổi ý (vd đơn bị huỷ ngay sau khi tính tiền) — mục còn
        // phải mở để người vận hành thấy, không đóng `kept` (rà #591 N-a).
        let refunding = transaction
            .find::<RefundRow>()
            .filter(RefundRow::PAYMENT_ID.eq(payment))
            .filter(RefundRow::STATUS.is_in(["pending", "failed", "unknown"].map(str::to_owned)))
            .exists()
            .await?;
        if refunding {
            transaction.rollback().await?;
            return Ok(());
        }
        close_items(&transaction, tenant, &self.outbox, vec![item], "kept", CLOSED_BY_SOURCE)
            .await?;
        transaction.commit().await?;
        Ok(())
    }
}

impl LedgerService {
    /// `dyn Ledger::report_unclaimed`: mở mục `late_payment` của khoản `payment` (một lần, theo khoá chống trùng) cho
    /// người vận hành ghi tay hay hoàn — khoản module nguồn nhận mà không tính, cũng không tự hoàn được vì người đối
    /// soát đã quyết về nó (vd chấp nhận số thiếu). Hoàn đủ sau đó thì mục tự đóng.
    pub(crate) async fn report_unclaimed(
        &self,
        tenant: &TenantContext,
        payment: Uuid,
        reason: &str,
    ) -> Result<(), Error> {
        let reason: String = reason.chars().take(64).collect();
        self.open_exception(
            tenant,
            LATE_PAYMENT,
            &format!("ledger.payment:{payment}"),
            serde_json::json!({"payment_id": payment, "reason": reason, "unclaimed": true}),
            &late_payment_key(payment),
        )
        .await
    }
}

/// Trong `transaction` của lượt hoàn vừa xong: thanh toán `paid` đã hoàn đủ số thực thu (các lượt hoàn
/// `succeeded`) thì mục `late_payment` và các mục `refund_failed` (lượt hoàn trước bị từ chối) đang mở của
/// nó tự đóng (`resolved`, `refunded`, không người xử lý), phát `ledger.exception_resolved` — người vận
/// hành chỉ còn thấy khoản thật sự phải hoàn tay (UT-6).
pub(crate) async fn close_late_payment_if_refunded(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    paid: &PaymentRow,
) -> Result<(), Error> {
    // Khoá dòng thanh toán trước khi cộng: hai lượt hoàn một phần xong cùng lúc chạy nối đuôi, lượt sau
    // thấy lượt trước đã `succeeded` (Postgres READ COMMITTED không tự bảo đảm điều đó).
    transaction.find::<PaymentRow>().filter(PaymentRow::ID.eq(paid.id)).for_update().one().await?;
    let refunded: i64 = transaction
        .find::<RefundRow>()
        .filter(RefundRow::PAYMENT_ID.eq(paid.id))
        .filter(RefundRow::STATUS.eq("succeeded".to_owned()))
        .all()
        .await?
        .iter()
        .map(|row| row.amount_minor)
        .sum();
    if refunded < paid.captured_minor.unwrap_or(paid.amount_minor) {
        return Ok(());
    }
    close_payment_items(
        transaction,
        tenant,
        outbox,
        paid.id,
        &[LATE_PAYMENT, REFUND_FAILED],
        "refunded",
        CLOSED_BY_REFUND,
    )
    .await
}

/// Trong `transaction`: cộng số tiền mục `item` bảo hoàn tay vào số đã hoàn của thanh toán của nó, kẹp ở số đã thu —
/// `refund_failed` theo số của mục; `late_payment` (người quyết hoàn khoản về muộn / không được tính) theo số của mục,
/// không nêu số thì cả phần còn lại. Mục không mang thanh toán hay số tiền thì bỏ qua.
async fn record_refunded_outside(transaction: &TenantTx, item: &Exception) -> Result<(), Error> {
    let details: Value = serde_json::from_str(&item.details).unwrap_or_default();
    let payment =
        details.get("payment_id").and_then(Value::as_str).and_then(|id| id.parse::<Uuid>().ok());
    let amount = crate::payment_refunds::promised_amount(&item.details)
        .or_else(|| (item.kind == LATE_PAYMENT).then_some(i64::MAX));
    let (Some(payment), Some(amount)) = (payment, amount) else {
        return Ok(());
    };
    let Some(row) = transaction
        .find::<PaymentRow>()
        .filter(PaymentRow::ID.eq(payment))
        .for_update()
        .one()
        .await?
    else {
        return Ok(());
    };
    let total = crate::payments::collected(&row);
    let refunded =
        row.refunded_minor.saturating_add(amount.max(0)).min(total).max(row.refunded_minor);
    transaction
        .update::<PaymentRow>()
        .set(PaymentRow::REFUNDED_MINOR, refunded)
        .filter(PaymentRow::ID.eq(row.id))
        .exec()
        .await?;
    Ok(())
}

/// Trong `transaction`: đóng (`resolved`, `resolution`, không người xử lý) các mục loại `kinds` đang mở của
/// thanh toán `payment` (subject `ledger.payment:<id>`), mỗi mục phát `ledger.exception_resolved` một lần.
pub(crate) async fn close_payment_items(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    payment: Uuid,
    kinds: &[&str],
    resolution: &str,
    note: &str,
) -> Result<(), Error> {
    let open = transaction
        .find::<Exception>()
        .filter(Exception::STATUS.eq("open".to_owned()))
        .filter(Exception::SUBJECT.eq(format!("ledger.payment:{payment}")))
        .filter(Exception::KIND.is_in(kinds.iter().map(|kind| (*kind).to_owned())))
        .all()
        .await?;
    close_items(transaction, tenant, outbox, open, resolution, note).await
}

/// Trong `transaction`: đóng các mục `items` còn mở (`resolved`, `resolution`, không người xử lý), mỗi mục phát
/// `ledger.exception_resolved` một lần.
pub(crate) async fn close_items(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    items: Vec<Exception>,
    resolution: &str,
    note: &str,
) -> Result<(), Error> {
    for row in items {
        // Cập nhật có điều kiện (còn `open`): mục vừa được người khác đóng thì không phát event lần nữa.
        let closed = transaction
            .update::<Exception>()
            .set(Exception::STATUS, "resolved".to_owned())
            .set(Exception::RESOLUTION, Some(resolution.to_owned()))
            .set(Exception::NOTE, Some(note.to_owned()))
            .set(Exception::UPDATED_AT, now())
            .filter(Exception::ID.eq(row.id))
            .filter(Exception::STATUS.eq("open".to_owned()))
            .exec()
            .await?;
        if closed == 1 {
            let event = events::ExceptionResolved {
                exception_id: row.id,
                kind: row.kind.clone(),
                subject: row.subject.clone(),
                resolution: resolution.to_owned(),
                resolved_by: None,
            };
            outbox
                .record(
                    transaction,
                    tenant,
                    Actor::system(),
                    Some(format!("ledger.exception:{}", row.id)),
                    &event,
                )
                .await?;
        }
    }
    Ok(())
}

/// Trong `transaction`: mở một mục chờ (một lần cho mỗi `dedupe_key`), phát `ledger.exception_opened`.
pub(crate) async fn insert_exception(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    kind: &str,
    subject: &str,
    details: &Value,
    dedupe_key: &str,
) -> Result<(), Error> {
    let id = Uuid::now_v7();
    let at = now();
    // Unique (khách, khoá chống trùng): mục đã mở thì không chèn gì (0 dòng), không phát event.
    let inserted = transaction
        .insert(Exception {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            kind: kind.to_owned(),
            subject: subject.to_owned(),
            details: details.to_string(),
            dedupe_key: dedupe_key.to_owned(),
            status: "open".to_owned(),
            resolution: None,
            note: None,
            resolved_by: None,
            created_at: at,
            updated_at: at,
            claimed_payment_id: None,
            claim_captured: false,
            claim_id: None,
        })
        .on_conflict_do_nothing([Exception::TENANT_ID.key(), Exception::DEDUPE_KEY.key()])
        .exec()
        .await?;
    if inserted == 1 {
        let event = events::ExceptionOpened {
            exception_id: id,
            kind: kind.to_owned(),
            subject: subject.to_owned(),
        };
        outbox
            .record(
                transaction,
                tenant,
                Actor::system(),
                Some(format!("ledger.exception:{id}")),
                &event,
            )
            .await?;
    }
    Ok(())
}

impl LedgerService {
    /// Mở một mục chờ (một lần cho mỗi `dedupe_key`), phát `ledger.exception_opened`.
    pub(crate) async fn open_exception(
        &self,
        tenant: &TenantContext,
        kind: &str,
        subject: &str,
        details: Value,
        dedupe_key: &str,
    ) -> Result<(), Error> {
        let db = tenant.db();
        let outbox = &self.outbox;
        let details = &details;
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            insert_exception(&transaction, tenant, outbox, kind, subject, details, dedupe_key)
                .await?;
            transaction.commit().await?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn list_exceptions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        status: Option<String>,
        page: &PageRequest,
    ) -> Result<Page<Exception>, Error> {
        // Mục chờ thuộc cả khách: cần `ledger.read` phủ nút gốc (phạm vi cả khách).
        principal.may_attempt(&READ)?;
        let root = autoxide_kernel::tenancy::root_of(tenant.id());
        let read = tenant.db().read();
        principal
            .require_at(&read, &READ, autoxide_kernel::access::OrgTarget::unowned(root))
            .await?;
        let mut select = read.find::<Exception>();
        if let Some(status) = status {
            select = select.filter(Exception::STATUS.eq(status));
        }
        select.page(Exception::ID, page).await
    }

    /// Xử lý mục chờ `id`. Đã xử lý → trả lại như cũ (gọi lại an toàn).
    pub(crate) async fn resolve_exception(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        resolution: Resolution,
        note: Option<String>,
    ) -> Result<Exception, Error> {
        principal.require(&RECONCILE)?;
        if note.as_ref().is_some_and(|note| note.chars().count() > 500) {
            return Err(Error::validation(vec![FieldError::new(
                "note",
                "length",
                "must be at most 500 characters long",
            )]));
        }
        let db = tenant.db();
        let current = db
            .read()
            .find::<Exception>()
            .filter(Exception::ID.eq(id))
            .one()
            .await?
            .ok_or_else(exception_not_found)?;
        // Mục kẹt `resolving` (lệnh trước đã nhận mục rồi hỏng trước khi đóng): gọi lại đúng cách xử lý và đúng
        // thanh toán của lệnh đó thì hoàn tất nó (ghi thu gọi lại an toàn); khác thì trả mục như hiện có — không lệnh
        // nào chiếm được mục mà lệnh khác đang ghi thu.
        if current.status == RESOLVING {
            let same = match &resolution {
                Resolution::Match(payment) => Some((MATCH, *payment)),
                Resolution::AcceptReceived(payment) => Some((ACCEPT_RECEIVED, *payment)),
                Resolution::Ignore | Resolution::RefundedOutside => None,
            }
            .is_some_and(|(label, payment)| {
                current.resolution.as_deref() == Some(label)
                    && current.claimed_payment_id == Some(payment)
            });
            if same {
                let mine = current.claim_id;
                let done = self.finish_claim(tenant, current, Actor::from(principal)).await?;
                if done.status == "open" || done.claim_id != mine {
                    return Err(crate::payments::payment_state("succeeded"));
                }
                return Ok(done);
            }
            return Ok(current);
        }
        if current.status != "open" {
            return Ok(current);
        }
        // Lượt hoàn chưa rõ kết quả: đóng mục bằng `ignore` / `refunded_outside` để lượt hoàn `unknown` giữ chỗ mãi, và
        // `refunded_outside` chính là hoàn tay khi chưa rõ (hoàn hai lần) — chỉ giải bằng `settle-refund` (kiểm độc lập
        // #698 vòng 5, N3).
        if current.kind == REFUND_UNKNOWN {
            return Err(settle_refund_instead());
        }
        let (label, status) = match &resolution {
            Resolution::Match(payment_id) | Resolution::AcceptReceived(payment_id) => {
                let accept = matches!(resolution, Resolution::AcceptReceived(_));
                let found = Self::find_payment(&db.read(), *payment_id)
                    .await?
                    .ok_or_else(crate::payments::payment_not_found)?;
                let details: Value = serde_json::from_str(&current.details).unwrap_or_default();
                let received = matchable(&current, &details, &found)?;
                same_place(tenant, &details, &found).await?;
                let expected = Money::from_columns(found.amount_minor, &found.amount_currency)?;
                if received != expected && !accept {
                    // Lệch số: thanh toán giữ `needs_review` tới khi có xác nhận riêng.
                    return Err(amount_differs(received, expected));
                }
                let claim = crate::resolving::Claim {
                    label: if accept { ACCEPT_RECEIVED } else { MATCH },
                    payment: found.id,
                    note: note.clone(),
                    by: principal.user_id(),
                };
                // Nhận mục chờ TRƯỚC khi ghi thu (rà soát bảo mật 2026-11): hai lệnh khớp cùng lúc vào hai thanh
                // toán khác nhau từng cùng thấy `open` và cùng ghi thu — một khoản tiền trả cho hai đơn. Chỉ một
                // bên đổi được `open` → `resolving`; bên kia trả mục như hiện có.
                return match self.claim_exception(tenant, id, &claim).await? {
                    Ok(claimed) => {
                        let mine = claimed.claim_id;
                        let done =
                            self.finish_claim(tenant, claimed, Actor::from(principal)).await?;
                        // Thanh toán vừa được thu bằng đường khác: mục về `open` (hay đã là lần nhận khác), nói rõ
                        // cho người gọi.
                        if done.status == "open" || done.claim_id != mine {
                            return Err(crate::payments::payment_state("succeeded"));
                        }
                        Ok(done)
                    }
                    Err(current) => Ok(current),
                };
            }
            Resolution::Ignore => ("ignore", "ignored"),
            Resolution::RefundedOutside => ("refunded_outside", "resolved"),
        };
        let outbox = &self.outbox;
        let note = &note;
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let row = transaction
                .find::<Exception>()
                .filter(Exception::ID.eq(id))
                .for_update()
                .one()
                .await?
                .ok_or_else(exception_not_found)?;
            if row.status != "open" {
                return Ok(row);
            }
            // Đã hoàn tay phần mục `refund_failed` bảo hoàn: ghi vào số đã hoàn của thanh toán (không vượt số đã
            // thu), để lượt hoàn sau — qua đối tác hay mục hoàn tay mới — không trả lại phần đó lần hai.
            if (row.kind == REFUND_FAILED || row.kind == LATE_PAYMENT)
                && label == "refunded_outside"
            {
                record_refunded_outside(&transaction, &row).await?;
            }
            let saved = transaction
                .update::<Exception>()
                .set(Exception::STATUS, status.to_owned())
                .set(Exception::RESOLUTION, Some(label.to_owned()))
                .set(Exception::NOTE, note.clone())
                .set(Exception::RESOLVED_BY, Some(principal.user_id()))
                .set(Exception::UPDATED_AT, now())
                .filter(Exception::ID.eq(row.id))
                .returning()
                .await?
                .pop()
                .ok_or_else(exception_not_found)?;
            let event = events::ExceptionResolved {
                exception_id: saved.id,
                kind: saved.kind.clone(),
                subject: saved.subject.clone(),
                resolution: label.to_owned(),
                resolved_by: saved.resolved_by,
            };
            outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::from(principal),
                    Some(format!("ledger.exception:{}", saved.id)),
                    &event,
                )
                .await?;
            transaction.commit().await?;
            Ok(saved)
        })
        .await
    }

    pub(crate) async fn list_reconciliations(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Reconciliation>, Error> {
        principal.require(&RECONCILE)?;
        tenant.db().read().find::<Reconciliation>().page(Reconciliation::ID, page).await
    }

    /// Đối soát qua REST / MCP.
    pub(crate) async fn reconcile_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        provider: Option<String>,
        on: Date,
    ) -> Result<Reconciliation, Error> {
        principal.require(&RECONCILE)?;
        let gateway = self.gateway_for(tenant, provider.as_deref()).await?;
        self.reconcile(tenant, gateway.provider(), on, Some(principal.user_id())).await
    }

    /// Đối soát ngày `on` với sao kê của đối tác `provider`.
    pub(crate) async fn reconcile(
        &self,
        tenant: &TenantContext,
        provider: &str,
        on: Date,
        by: Option<Uuid>,
    ) -> Result<Reconciliation, Error> {
        let gateway = self.gateway(Some(provider))?;
        if !gateway.capabilities().statements {
            return Err(autoxide_kernel::unstable::payment::not_supported(provider));
        }
        let db = tenant.db();
        let run = Uuid::now_v7();
        // Ngoài transaction: kéo đủ các trang sao kê.
        let mut lines = Vec::new();
        let mut cursor = None;
        loop {
            let page = gateway.statement(tenant.id(), on, on, cursor).await?;
            lines.extend(page.lines);
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        let (mut matched, mut problems) = (0i64, 0i64);
        let mut seen_refs = HashSet::new();
        for line in &lines {
            // Mỗi câu ghi là một transaction ngắn (như câu tự commit trước đây): khớp dòng ở giữa gọi `capture`, ghi bút
            // toán… trong transaction riêng của chúng.
            let transaction = db.begin_write().await?;
            transaction
                .insert(StatementLine {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    provider: provider.to_owned(),
                    provider_line_id: line.line_id.clone(),
                    provider_ref: line.provider_ref.clone(),
                    kind: line.kind.as_str().to_owned(),
                    amount_minor: line.amount.minor(),
                    amount_currency: line.amount.currency().code().to_owned(),
                    fee_minor: line.fee.minor(),
                    booked_on: line.booked_on,
                    match_status: "unmatched".to_owned(),
                    payment_id: None,
                    reconciliation_id: run,
                })
                .on_conflict_do_nothing([
                    StatementLine::TENANT_ID.key(),
                    StatementLine::PROVIDER.key(),
                    StatementLine::PROVIDER_LINE_ID.key(),
                ])
                .exec()
                .await?;
            transaction.commit().await?;
            if line.kind == StatementKind::Payment {
                seen_refs.insert(line.provider_ref.clone());
            }
            let (status, payment_id) = self.match_line(tenant, provider, line).await?;
            if status == "matched" {
                matched += 1;
            } else {
                problems += 1;
            }
            let transaction = db.begin_write().await?;
            transaction
                .update::<StatementLine>()
                .set(StatementLine::MATCH_STATUS, status.to_owned())
                .set(StatementLine::PAYMENT_ID, payment_id)
                .filter(StatementLine::PROVIDER.eq(provider.to_owned()))
                .filter(StatementLine::PROVIDER_LINE_ID.eq(line.line_id.clone()))
                .exec()
                .await?;
            transaction.commit().await?;
        }
        // Đã thu trong ngày theo sổ mà sao kê không có.
        let start = Some(on.start_of_day_utc());
        let end = on.succ().map(Date::start_of_day_utc);
        if let (Some(start), Some(end)) = (start, end) {
            let captured = db
                .read()
                .find::<PaymentRow>()
                .filter(PaymentRow::PROVIDER.eq(provider.to_owned()))
                .filter(PaymentRow::STATUS.eq("succeeded".to_owned()))
                .filter(PaymentRow::CAPTURED_AT.gte(Some(start)))
                .filter(PaymentRow::CAPTURED_AT.lt(Some(end)))
                .all()
                .await?;
            for row in captured {
                let known =
                    row.provider_ref.as_ref().is_some_and(|found| seen_refs.contains(found));
                if !known {
                    problems += 1;
                    self.open_exception(
                        tenant,
                        "missing_in_statement",
                        &format!("ledger.payment:{}", row.id),
                        json!({"payment_id": row.id, "provider": provider, "date": on}),
                        &format!("missing_in_statement:{}", row.id),
                    )
                    .await?;
                }
            }
        }
        let saved = Reconciliation {
            id: run,
            tenant_id: TenantKey::new(tenant.id()),
            provider: provider.to_owned(),
            on_date: on,
            status: "completed".to_owned(),
            lines: i64::try_from(lines.len()).unwrap_or(i64::MAX),
            matched,
            exceptions: problems,
            error: None,
            created_by: by,
            created_at: now(),
        };
        let transaction = db.begin_write().await?;
        transaction.insert(saved.clone()).exec().await?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// Khớp một dòng sao kê: (`matched` / `exception`, thanh toán liên quan).
    async fn match_line(
        &self,
        tenant: &TenantContext,
        provider: &str,
        line: &autoxide_kernel::unstable::payment::StatementLine,
    ) -> Result<(&'static str, Option<Uuid>), Error> {
        let subject_line = format!("ledger.statement_line:{provider}:{}", line.line_id);
        match line.kind {
            StatementKind::Payment => {
                let found = fresh(
                    tenant,
                    autoxide_kernel::db::Cond::all()
                        .with(PaymentRow::PROVIDER.eq(provider.to_owned()))
                        .with(PaymentRow::PROVIDER_REF.eq(Some(line.provider_ref.clone()))),
                )
                .await?;
                let Some(found) = found else {
                    self.open_exception(
                        tenant,
                        "unknown_in_statement",
                        &subject_line,
                        json!({"provider": provider, "provider_ref": line.provider_ref, "amount": line.amount}),
                        &format!("unknown_in_statement:{provider}:{}", line.line_id),
                    )
                    .await?;
                    return Ok(("exception", None));
                };
                self.charge_fee(tenant, provider, &found, line).await?;
                match found.status.as_str() {
                    "succeeded" if found.amount_minor == line.amount.minor() => {
                        Ok(("matched", Some(found.id)))
                    }
                    "pending" | "expired" | "failed" | "needs_review" | "succeeded" => {
                        // Webhook bị lạc: sao kê là bằng chứng đã thu.
                        self.capture(tenant, found.id, line.amount, "reconcile").await?;
                        let after = Self::fresh_payment(tenant, found.id).await?;
                        let ok = after.is_some_and(|row| {
                            row.status == "succeeded" && row.amount_minor == line.amount.minor()
                        });
                        if !ok && found.status == "succeeded" {
                            self.open_exception(
                                tenant,
                                "amount_mismatch",
                                &format!("ledger.payment:{}", found.id),
                                json!({"payment_id": found.id, "received": line.amount, "received_minor": line.amount.minor()}),
                                &format!("amount_mismatch:{}", found.id),
                            )
                            .await?;
                        }
                        Ok((if ok { "matched" } else { "exception" }, Some(found.id)))
                    }
                    _ => Ok(("exception", Some(found.id))),
                }
            }
            StatementKind::Refund => {
                let found = tenant
                    .db()
                    .read()
                    .find::<RefundRow>()
                    .filter(RefundRow::PROVIDER_REF.eq(Some(line.provider_ref.clone())))
                    .one()
                    .await?;
                Ok(match found {
                    Some(found) => ("matched", Some(found.payment_id)),
                    None => ("exception", None),
                })
            }
            StatementKind::Fee | StatementKind::Payout => Ok(("matched", None)),
        }
    }

    /// Phí đối tác trên dòng sao kê → bút toán phí (theo mã dòng, chạy lại không ghi trùng).
    async fn charge_fee(
        &self,
        tenant: &TenantContext,
        provider: &str,
        paid: &PaymentRow,
        line: &autoxide_kernel::unstable::payment::StatementLine,
    ) -> Result<(), Error> {
        if !line.fee.is_positive() {
            return Ok(());
        }
        let book = OrgId::from_uuid(paid.org_id);
        let clearing = AccountKey::new(book, "clearing.gateway", line.fee.currency())
            .with_counterparty(Counterparty::new("partner", provider.to_owned()));
        let fee = AccountKey::new(book, "expense.gateway_fee", line.fee.currency());
        let entry = NewEntry::new(
            book,
            "ledger",
            "gateway_fee",
            format!("fee:{provider}:{}", line.line_id),
            "Payment partner fee",
            vec![
                NewLine::debit(LineAccount::Key(fee), line.fee),
                NewLine::credit(LineAccount::Key(clearing), line.fee),
            ],
        )
        .source_id(paid.id.to_string())
        .on(line.booked_on);
        self.post(tenant, Actor::system(), entry).await.map(|_| ())
    }

    /// Lịch `ledger.reconcile`: đối soát hôm qua cho mọi khách có thanh toán trên database của `all`, với
    /// mọi cổng có sao kê. Lỗi của một khách không chặn khách khác.
    pub(crate) async fn reconcile_database(
        &self,
        all: autoxide_kernel::db::AllTenants<'_>,
    ) -> Result<u64, Error> {
        let Some(yesterday) = Timestamp::now().date_utc().pred() else {
            return Ok(0);
        };
        // Lịch chạy theo database, không theo khách: các cặp (khách, đối tác) có thanh toán của MỌI khách trên database
        // (handle quét mọi khách, có lý do); mỗi khách đối soát trong ngữ cảnh của chính nó. `GROUP BY` thay `DISTINCT`.
        let pairs: Vec<(TenantKey, String)> = all
            .read()
            .find::<PaymentRow>()
            .select((PaymentRow::TENANT_ID, PaymentRow::PROVIDER))
            .group_by(PaymentRow::TENANT_ID)
            .group_by(PaymentRow::PROVIDER)
            .all()
            .await?;
        let mut done = 0;
        for (tenant, provider) in pairs {
            let Ok(gateway) = self.gateway(Some(&provider)) else { continue };
            if !gateway.capabilities().statements {
                continue;
            }
            let tenant = self
                .tenants
                .open_other_tenant(TenantId::from_uuid(tenant.as_uuid()), &SWEEP_RECONCILE)
                .await?;
            let already = tenant
                .db()
                .read()
                .find::<Reconciliation>()
                .filter(Reconciliation::PROVIDER.eq(provider.clone()))
                .filter(Reconciliation::ON_DATE.eq(yesterday))
                .filter(Reconciliation::STATUS.eq("completed".to_owned()))
                .exists()
                .await?;
            if already {
                continue;
            }
            match self.reconcile(&tenant, &provider, yesterday, None).await {
                Ok(_) => done += 1,
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant.id(), provider, error = %error, "reconciliation failed");
                }
            }
        }
        Ok(done)
    }
}

/// Lịch `ledger.reconcile` (mỗi ngày, mọi database).
pub(crate) struct ReconcileJob(pub Arc<LedgerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ReconcileJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.reconcile_database(job.sweep_all_tenants(&SWEEP_RECONCILE)?).await.map(|_| ())
    }
}
