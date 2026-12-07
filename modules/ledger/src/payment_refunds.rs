//! Hoàn tiền một thanh toán qua đối tác (`dyn Ledger::refund`, REST / MCP): giữ chỗ số hoàn, gọi đối tác,
//! ghi kết quả; lượt hoàn bị từ chối mở mục `refund_failed` ở hàng chờ đối soát. Tách khỏi `payments.rs`
//! theo trách nhiệm (chỉ di chuyển code).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Bounds, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::payment::{RefundIntent, RefundStatus};
use autoxide_kernel::unstable::reference::{self, Reference, Submitted};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{AccountKey, Counterparty, LineAccount, NewEntry, NewLine, NewRefund, Refund};
use crate::entity::{Exception, Payment as PaymentRow, Refund as RefundRow};
use crate::events;
use crate::payments::{
    collected, describe_refund, fresh, payment_not_found, payment_state, payment_subject,
    refund_exceeds,
};
use crate::permissions::REFUNDS_CREATE;
use crate::service::{LedgerService, money, now, submit_once};

/// Người vận hành giải mục `refund_unknown` (lệnh `settle-refund`): ghi vào mục cùng transaction đóng mục.
#[derive(Debug, Clone)]
pub(crate) struct Resolver {
    pub user: Uuid,
    pub note: Option<String>,
}

/// Mã lỗi "đối tác đã nhận lệnh hoàn này ở lần trước" (`autoxide_kernel::unstable::payment::refund_already_sent`).
const ALREADY_SENT: &str = "payment.refund_already_sent";

impl LedgerService {
    // ---- Hoàn tiền -----------------------------------------------------------------------------

    /// Hoàn (một phần) thanh toán (`dyn Ledger`).
    pub(crate) async fn refund(
        &self,
        tenant: &TenantContext,
        _actor: Actor,
        input: NewRefund,
    ) -> Result<Submitted<Refund>, Error> {
        let mut problems = Vec::new();
        let reference = Reference::checked(&input.reference, "reference", &mut problems);
        if !input.amount.is_positive() {
            problems.push(FieldError::new("amount", "range", "must be greater than zero"));
        }
        let reason = input.reason.trim().to_owned();
        if !(1..=200).contains(&reason.chars().count()) {
            problems.push(FieldError::new(
                "reason",
                "length",
                "must be 1 to 200 characters long (no personal data)",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let Some(reference) = reference else {
            return Err(Error::internal("a checked reference went missing"));
        };
        let found = Self::find_payment(&tenant.db().read(), input.payment)
            .await?
            .ok_or_else(payment_not_found)?;
        // Sai loại tiền là lỗi của chính yêu cầu: kiểm trước khả năng hoàn của cổng, để không mở `refund_failed` bảo
        // hoàn tay một số sai loại tiền (kiểm độc lập #698, N5).
        if input.amount.currency().code() != found.amount_currency {
            return Err(crate::service::currency_mixed());
        }
        // Không ai hoàn được khoản này qua đối tác (chưa cấu hình đối tác — vd khoản chuyển khoản —, đối tác
        // không hoàn / không hoàn một phần): tiền vẫn phải trả lại — mở `refund_failed` (rà #591 C2). Chỉ những
        // lỗi này: lỗi của chính yêu cầu (vượt số còn lại, sai tiền tệ, mã dùng lại) chỉ trả lỗi, không mở mục
        // bảo hoàn tay một số sai (rà #591 V-mới). Đối tác từ chối lúc gửi thì `fail_refund` mở mục.
        let gateway = match self.refund_gateway(&found, &input) {
            Ok(gateway) => gateway,
            Err(error) => {
                let details = json!({"payment_id": found.id, "reference": reference.as_str(),
                    "amount": input.amount, "reason": reason, "code": error.code()});
                self.refund_by_hand(tenant, found.id, &input, reference.as_str(), &details).await?;
                return Err(error);
            }
        };
        self.refund_found(tenant, &found, gateway, &input, &reference, &reason).await
    }

    /// Cổng hoàn được `input` cho thanh toán `found`, hay lỗi khi không đối tác nào hoàn được.
    fn refund_gateway(
        &self,
        found: &PaymentRow,
        input: &NewRefund,
    ) -> Result<std::sync::Arc<dyn autoxide_kernel::unstable::payment::PaymentGateway>, Error> {
        let gateway = self.gateway(Some(&found.provider))?;
        let capabilities = gateway.capabilities();
        if !capabilities.refunds
            || (!capabilities.partial_refunds && input.amount.minor() != found.amount_minor)
        {
            return Err(autoxide_kernel::unstable::payment::not_supported(gateway.provider()));
        }
        Ok(gateway)
    }

    /// Phần của [`LedgerService::refund`] sau khi đã tìm thấy thanh toán `found`.
    async fn refund_found(
        &self,
        tenant: &TenantContext,
        found: &PaymentRow,
        gateway: std::sync::Arc<dyn autoxide_kernel::unstable::payment::PaymentGateway>,
        input: &NewRefund,
        reference: &Reference,
        reason: &String,
    ) -> Result<Submitted<Refund>, Error> {
        let fingerprint = reference::fingerprint(&json!({
            "payment": input.payment, "amount": input.amount.minor(), "reason": reason,
        }))?;
        let db = tenant.db();
        let fingerprint = &fingerprint;
        let submitted = submit_once(&db, move || async move {
            let transaction = db.begin_write().await?;
            let stored = transaction
                .find::<RefundRow>()
                .filter(RefundRow::PAYMENT_ID.eq(input.payment))
                .filter(RefundRow::REFERENCE.eq(reference.as_str().to_owned()))
                .one()
                .await?
                .map(|row| {
                    let fingerprint = row.reference_fingerprint.clone();
                    (row, fingerprint)
                });
            if let Some(existing) = reference::replayed(stored, reference, fingerprint)? {
                return Ok(Submitted::Replayed(existing));
            }
            let row = transaction
                .find::<PaymentRow>()
                .filter(PaymentRow::ID.eq(input.payment))
                .for_update()
                .one()
                .await?
                .ok_or_else(payment_not_found)?;
            if row.status != "succeeded" {
                return Err(payment_state(&row.status));
            }
            // Giữ chỗ số hoàn trong một câu: hai lượt hoàn cùng lúc không vượt số đã thu.
            let changed = transaction
                .update::<PaymentRow>()
                .adjust(
                    PaymentRow::REFUNDED_MINOR,
                    input.amount.minor(),
                    Bounds::new(0, collected(&row)),
                )
                .filter(PaymentRow::ID.eq(row.id))
                .exec()
                .await?;
            if changed == 0 {
                let remaining = collected(&row).saturating_sub(row.refunded_minor);
                return Err(refund_exceeds(money(remaining, &row.amount_currency)?));
            }
            let at = now();
            let saved = RefundRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                payment_id: row.id,
                amount_minor: input.amount.minor(),
                amount_currency: row.amount_currency.clone(),
                status: "pending".to_owned(),
                provider_ref: None,
                reason: reason.clone(),
                reference: reference.as_str().to_owned(),
                reference_fingerprint: fingerprint.clone(),
                created_at: at,
                updated_at: at,
            };
            transaction.insert(saved.clone()).exec().await?;
            transaction.commit().await?;
            Ok(Submitted::Created(saved))
        })
        .await?;
        let created = matches!(submitted, Submitted::Created(_));
        // `Replayed`: lượt hoàn đã có từ một lần gọi trước — nếu còn `pending` thì đây là lần gửi lại.
        let row = self
            .send_refund(tenant, found, gateway.as_ref(), submitted.into_inner(), !created)
            .await?;
        let described = describe_refund(&row)?;
        Ok(if created { Submitted::Created(described) } else { Submitted::Replayed(described) })
    }

    /// Gửi lượt hoàn `row` (còn `pending`, chưa có mã của đối tác) tới đối tác và ghi kết quả; lượt đã có mã hay đã
    /// xong thì trả nguyên. Theo nhóm lỗi của `PaymentGateway::refund`:
    ///
    /// - "Đã gửi" (`payment.refund_already_sent`): `unknown` — giữ phần giữ chỗ, mục `refund_unknown`.
    /// - Từ chối dứt khoát (4xx trừ 409 / 429): chỉ tin ở lần gửi đầu (`resend` = `false`) → `failed`, trả phần giữ
    ///   chỗ, mở `refund_failed`. Ở lần gửi lại (`resend` = `true`, lần trước có thể đã tới đối tác mà phản hồi bị mất)
    ///   từ chối không chứng minh lần trước chưa chạy → `unknown` (kiểm độc lập #698, B1).
    /// - Lỗi tạm (409 khác, 429, 5xx): giữ `pending` — gửi lại cùng mã, hay lịch `ledger.retry_refunds` gửi lại tới khi
    ///   bỏ cuộc thành `unknown`.
    pub(crate) async fn send_refund(
        &self,
        tenant: &TenantContext,
        found: &PaymentRow,
        gateway: &dyn autoxide_kernel::unstable::payment::PaymentGateway,
        row: RefundRow,
        resend: bool,
    ) -> Result<RefundRow, Error> {
        if row.status != "pending" || row.provider_ref.is_some() {
            return Ok(row);
        }
        let provider_ref = found.provider_ref.clone().unwrap_or_default();
        let amount = money(row.amount_minor, &row.amount_currency)?;
        let intent = RefundIntent::new(row.id, provider_ref, amount, &row.reason);
        let answer = match gateway.refund(tenant.id(), &intent).await {
            Ok(answer) => answer,
            // Đối tác đã nhận lệnh hoàn này ở lần trước (phản hồi bị mất): gửi lại không bao giờ giúp, mà cũng chưa biết
            // kết quả — `unknown`, giữ phần giữ chỗ, mục `refund_unknown` (không mời hoàn tay).
            Err(error)
                if error.code() == ALREADY_SENT
                    || (resend && crate::api::refund_refused(&error)) =>
            {
                tracing::warn!(refund_id = %row.id, code = error.code(), resend, "refund result unknown; check it at the partner");
                self.mark_refund_unknown(tenant, row.id, error.code()).await?;
                return self.reload_refund(tenant, row.id).await;
            }
            Err(error) if crate::api::refund_refused(&error) => {
                self.fail_refund_with(tenant, row.id, false, None).await?;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        // Handle `tenant.db()` của kernel (luật raw-database): transaction ngắn, không gọi mạng bên trong.
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<RefundRow>()
            .set(RefundRow::PROVIDER_REF, Some(answer.provider_ref.clone()))
            .set(RefundRow::UPDATED_AT, now())
            .filter(RefundRow::ID.eq(row.id))
            .filter(RefundRow::PROVIDER_REF.is_null())
            .exec()
            .await?;
        transaction.commit().await?;
        match answer.status {
            RefundStatus::Succeeded => self.complete_refund(tenant, row.id).await?,
            RefundStatus::Failed => self.fail_refund(tenant, row.id).await?,
            RefundStatus::Pending => {}
        }
        self.reload_refund(tenant, row.id).await
    }

    /// Lượt hoàn `id` như vừa ghi (bản commit mới nhất, `read_latest()`).
    pub(crate) async fn reload_refund(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<RefundRow, Error> {
        fresh(tenant, RefundRow::ID.eq(id))
            .await?
            .ok_or_else(|| Error::internal("a refund vanished"))
    }

    /// `dyn Ledger::refund_by_reference`: lượt hoàn `reference` của thanh toán `payment`. Đọc bản commit mới nhất: bên gọi
    /// quyết gửi lại hay không theo trạng thái vừa ghi.
    pub(crate) async fn refund_by_reference(
        &self,
        tenant: &TenantContext,
        payment: Uuid,
        reference: &str,
    ) -> Result<Option<Refund>, Error> {
        let found = fresh(
            tenant,
            autoxide_kernel::db::Cond::all()
                .with(RefundRow::PAYMENT_ID.eq(payment))
                .with(RefundRow::REFERENCE.eq(reference.to_owned())),
        )
        .await?;
        found.as_ref().map(describe_refund).transpose()
    }

    /// Hoàn qua REST / MCP: cần `ledger.refunds_create` ở nút nhận tiền.
    pub(crate) async fn refund_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewRefund,
    ) -> Result<Submitted<Refund>, Error> {
        self.payment_for(tenant, principal, &REFUNDS_CREATE, input.payment).await?;
        self.refund(tenant, Actor::from(principal), input).await
    }

    /// Đối tác đã hoàn: ghi bút toán, `succeeded`, event. Gọi lại vô hại.
    pub(crate) async fn complete_refund(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        self.complete_refund_by(tenant, id, None).await
    }

    /// [`complete_refund`](Self::complete_refund), ghi người vận hành `resolver` lên mục `refund_unknown` khi đóng nó.
    pub(crate) async fn complete_refund_by(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        resolver: Option<Resolver>,
    ) -> Result<(), Error> {
        let Some(current) = fresh(tenant, RefundRow::ID.eq(id)).await? else {
            return Ok(());
        };
        if current.status == "failed" {
            // Đối tác báo đã hoàn lượt mà `ledger` đã ghi hỏng (phần giữ chỗ đã trả, có thể đã có người hoàn tay):
            // không tự sửa sổ, báo lên để người vận hành đối chiếu — không im lặng.
            return self.report_refund_conflict(tenant, &current).await;
        }
        if !matches!(current.status.as_str(), "pending" | "unknown") {
            return Ok(());
        }
        let paid =
            Self::fresh_payment(tenant, current.payment_id).await?.ok_or_else(payment_not_found)?;
        let amount = money(current.amount_minor, &current.amount_currency)?;
        let book_org = OrgId::from_uuid(paid.org_id);
        let clearing = AccountKey::new(book_org, "clearing.gateway", amount.currency())
            .with_counterparty(Counterparty::new("partner", paid.provider.clone()));
        let receivable = AccountKey::new(book_org, "receivable.customer", amount.currency());
        // Sổ, ngày và tỉ giá đọc TRƯỚC transaction ghi; bút toán ghi TRONG transaction, sau khi khoá và kiểm trạng thái
        // lượt hoàn (kiểm độc lập #698, M4): `fail_refund` thắng khoá thì không còn bút toán hoàn cho lượt `failed`.
        let book = self.ensure_book(tenant, book_org).await?;
        let day = self.today(tenant, book_org).await;
        let rate = if amount.currency().code() == book.base_currency {
            None
        } else {
            let base = autoxide_kernel::money::Currency::parse(&book.base_currency)?;
            self.exchange_rate(tenant, amount.currency(), base, day)
                .await?
                .map(|found| autoxide_kernel::unstable::decimal::from_column(&found.rate))
                .transpose()?
        };
        // Mượn (`&`) vào closure: `write_with_retry` có thể chạy closure nhiều lần, nên không được chuyển (move) giá trị.
        let (outbox, paid, book) = (&self.outbox, &paid, &book);
        let (clearing, receivable, resolver) = (&clearing, &receivable, &resolver);
        let db = tenant.db();
        db.write_with_retry(move || async move {
            // Transaction ghi của lớp `db` (`TenantTx`): bút toán ghi qua `posting::write_in` trong cùng transaction.
            let transaction = db.begin_write().await?;
            let Some(row) = transaction
                .find::<RefundRow>()
                .filter(RefundRow::ID.eq(id))
                .for_update()
                .one()
                .await?
            else {
                return Ok(());
            };
            if row.status == "failed" {
                // Đua: `fail_refund` (từ chối, hay người vận hành ghi "không hoàn") thắng khoá ngay trước — đối tác
                // vẫn báo đã hoàn: mục `refund_conflict` trong cùng transaction, sổ không tự đổi (kiểm độc lập #698,
                // vòng 5, N1).
                insert_conflict(&transaction, tenant, outbox, &row).await?;
                transaction.commit().await?;
                return Ok(());
            }
            if !matches!(row.status.as_str(), "pending" | "unknown") {
                return Ok(());
            }
            let entry = NewEntry::new(
                book_org,
                "ledger",
                "refund",
                format!("refund:{id}"),
                "Payment refunded by the partner",
                vec![
                    NewLine::debit(LineAccount::Key(receivable.clone()), amount),
                    NewLine::credit(LineAccount::Key(clearing.clone()), amount),
                ],
            )
            .source_id(paid.id.to_string());
            let draft = crate::posting::draft_for(entry, book.clone(), day, None, None, rate)?;
            crate::posting::write_in(&transaction, tenant, Actor::system(), &draft, outbox).await?;
            let was_unknown = row.status == "unknown";
            transaction
                .update::<RefundRow>()
                .set(RefundRow::STATUS, "succeeded".to_owned())
                .set(RefundRow::UPDATED_AT, now())
                .filter(RefundRow::ID.eq(row.id))
                .exec()
                .await?;
            if was_unknown {
                close_unknown_item(&transaction, tenant, outbox, row.id, "refunded", resolver)
                    .await?;
            }
            crate::reconcile::close_late_payment_if_refunded(&transaction, tenant, outbox, paid)
                .await?;
            let event = events::PaymentRefunded {
                payment_id: row.payment_id,
                org_id: paid.org_id,
                refund_id: row.id,
                amount: money(row.amount_minor, &row.amount_currency)?,
                source_module: paid.source_module.clone(),
                source_id: paid.source_id.clone(),
            };
            outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    payment_subject(row.payment_id),
                    &event,
                )
                .await?;
            transaction.commit().await?;
            Ok(())
        })
        .await
    }

    /// Đối tác từ chối hoàn: `failed`, trả lại số đã giữ chỗ, mở mục `refund_failed` ở hàng chờ đối soát.
    pub(crate) async fn fail_refund(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        self.fail_refund_with(tenant, id, true, None).await
    }

    /// [`fail_refund`](Self::fail_refund). `from_unknown` = `false`: chỉ đổi lượt còn `pending` — đường từ chối của lần
    /// gửi ĐẦU không bao giờ đè lên một lượt đã `unknown` (một lần gửi khác của cùng lượt có thể đang bay hay đã tới đối
    /// tác; kiểm độc lập #698 vòng 5, N2). `resolver`: người vận hành giải mục `refund_unknown`.
    pub(crate) async fn fail_refund_with(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        from_unknown: bool,
        resolver: Option<Resolver>,
    ) -> Result<(), Error> {
        let db = tenant.db();
        let (outbox, resolver) = (&self.outbox, &resolver);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let Some(row) = transaction
                .find::<RefundRow>()
                .filter(RefundRow::ID.eq(id))
                .for_update()
                .one()
                .await?
            else {
                return Ok(());
            };
            let allowed = row.status == "pending" || (from_unknown && row.status == "unknown");
            if !allowed {
                return Ok(());
            }
            if row.status == "unknown" {
                close_unknown_item(&transaction, tenant, outbox, row.id, "failed", resolver)
                    .await?;
            }
            transaction
                .update::<PaymentRow>()
                .adjust(PaymentRow::REFUNDED_MINOR, -row.amount_minor, Bounds::NON_NEGATIVE)
                .filter(PaymentRow::ID.eq(row.payment_id))
                .exec()
                .await?;
            let (refund_id, payment_id) = (row.id, row.payment_id);
            let amount = money(row.amount_minor, &row.amount_currency)?;
            let (reason, reference) = (row.reason.clone(), row.reference.clone());
            let changed = transaction
                .update::<RefundRow>()
                .set(RefundRow::STATUS, "failed".to_owned())
                .set(RefundRow::UPDATED_AT, now())
                .filter(RefundRow::ID.eq(refund_id))
                .exec()
                .await?;
            // Dòng đã khoá ở trên trong cùng transaction nên luôn có; không có thì huỷ cả transaction (như SeaORM báo
            // `RecordNotUpdated` trước đây) thay vì trả phần giữ chỗ mà lượt hoàn không đổi.
            if changed == 0 {
                return Err(Error::internal("a locked refund vanished"));
            }
            // Tiền vẫn ở đối tác mà lượt hoàn hỏng: người vận hành phải thấy (UT-6).
            let details = json!({"payment_id": payment_id, "refund_id": refund_id,
                    "reference": reference, "amount": amount, "reason": reason});
            open_refund_failed(&transaction, tenant, outbox, payment_id, &reference, &details)
                .await?;
            transaction.commit().await?;
            Ok(())
        })
        .await
    }

    /// Không đối tác nào hoàn được `input` (lượt hoàn bị từ chối trước khi có dòng hoàn): mở mục `refund_failed` để
    /// người vận hành hoàn tay — chỉ khi chính yêu cầu hợp lệ: thanh toán đã thu, số hoàn không vượt phần còn lại
    /// (số đã thu trừ số đã hoàn trừ các mục hoàn tay còn mở của thanh toán). Không kiểm thì một khoản chưa thu, hay
    /// nhiều mã hoàn cùng đủ số, đều mở mục bảo hoàn tay — trả người mua nhiều hơn số đã thu. Gửi lại cùng mã (mục của
    /// mã đó đã có) thì không kiểm lại, không mở thêm. Khoá dòng thanh toán: hai lệnh cùng lúc không cùng thấy còn đủ.
    async fn refund_by_hand(
        &self,
        tenant: &TenantContext,
        payment_id: Uuid,
        input: &NewRefund,
        reference: &str,
        details: &Value,
    ) -> Result<(), Error> {
        // Handle `tenant.db()` của kernel (luật raw-database); lỗi tạm thì bên gọi gửi lại cùng mã.
        let db = tenant.db();
        let outbox = &self.outbox;
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let row = transaction
                .find::<PaymentRow>()
                .filter(PaymentRow::ID.eq(payment_id))
                .for_update()
                .one()
                .await?
                .ok_or_else(payment_not_found)?;
            let replayed = transaction
                .find::<Exception>()
                .filter(
                    Exception::DEDUPE_KEY
                        .eq(crate::reconcile::refund_failed_key(payment_id, reference)),
                )
                .exists()
                .await?;
            if replayed {
                return Ok(());
            }
            if row.status != "succeeded" {
                return Err(payment_state(&row.status));
            }
            let promised = open_by_hand(&transaction, payment_id).await?;
            let remaining =
                collected(&row).saturating_sub(row.refunded_minor).saturating_sub(promised);
            if input.amount.minor() > remaining {
                return Err(refund_exceeds(money(remaining.max(0), &row.amount_currency)?));
            }
            open_refund_failed(&transaction, tenant, outbox, payment_id, reference, details)
                .await?;
            transaction.commit().await?;
            Ok(())
        })
        .await
    }
}

/// Tổng số tiền của các mục `refund_failed` còn mở của thanh toán `payment_id` (đã bảo người vận hành hoàn tay mà
/// chưa ghi xong), trong `transaction`. Mục không đọc được số tiền thì không tính.
async fn open_by_hand(transaction: &TenantTx, payment_id: Uuid) -> Result<i64, Error> {
    let open = transaction
        .find::<Exception>()
        .filter(Exception::STATUS.eq("open".to_owned()))
        .filter(Exception::SUBJECT.eq(format!("ledger.payment:{payment_id}")))
        .filter(Exception::KIND.eq(crate::reconcile::REFUND_FAILED.to_owned()))
        .all()
        .await?;
    Ok(open
        .iter()
        .map(|item| promised_amount(&item.details).unwrap_or(0))
        .fold(0, i64::saturating_add))
}

/// Số tiền (đơn vị nhỏ nhất) mục `refund_failed` bảo hoàn tay, đọc từ `details` (`amount` dạng `Money`).
pub(crate) fn promised_amount(details: &str) -> Option<i64> {
    let details: Value = serde_json::from_str(details).ok()?;
    let amount: autoxide_kernel::money::Money =
        serde_json::from_value(details.get("amount")?.clone()).ok()?;
    Some(amount.minor())
}

/// Trong `transaction`: lượt hoàn mã `reference` của thanh toán `payment_id` bị từ chối — mở mục
/// `refund_failed` (một lần cho mỗi mã) để người vận hành hoàn tay. Không mở khi không còn gì để hoàn (đã hoàn
/// đủ), khi một lượt hoàn khác cùng mã đang chờ hay đã xong (mã dùng lại với nội dung khác), hay khi mục
/// `late_payment` của thanh toán còn mở (nó đã bảo hoàn tay — một mục cho một khoản tiền).
async fn open_refund_failed(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    payment_id: Uuid,
    reference: &str,
    details: &Value,
) -> Result<(), Error> {
    let Some(paid) = LedgerService::find_payment(transaction, payment_id).await? else {
        return Ok(());
    };
    if collected(&paid) <= paid.refunded_minor {
        return Ok(());
    }
    let live = transaction
        .find::<RefundRow>()
        .filter(RefundRow::PAYMENT_ID.eq(payment_id))
        .filter(RefundRow::REFERENCE.eq(reference.to_owned()))
        .filter(RefundRow::STATUS.ne("failed".to_owned()))
        .exists()
        .await?;
    let late_open = transaction
        .find::<Exception>()
        .filter(Exception::DEDUPE_KEY.eq(crate::reconcile::late_payment_key(payment_id)))
        .filter(Exception::STATUS.eq("open".to_owned()))
        .exists()
        .await?;
    if live || late_open {
        return Ok(());
    }
    crate::reconcile::insert_exception(
        transaction,
        tenant,
        outbox,
        crate::reconcile::REFUND_FAILED,
        &format!("ledger.payment:{payment_id}"),
        details,
        &crate::reconcile::refund_failed_key(payment_id, reference),
    )
    .await
}

/// Đóng mục `refund_unknown` của lượt hoàn `refund` (nếu đang mở) khi đối tác đã báo kết quả, trong `transaction`.
async fn close_unknown_item(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    refund: Uuid,
    resolution: &str,
    resolver: &Option<Resolver>,
) -> Result<(), Error> {
    let open = transaction
        .find::<Exception>()
        .filter(Exception::DEDUPE_KEY.eq(crate::reconcile::refund_unknown_key(refund)))
        .filter(Exception::STATUS.eq("open".to_owned()))
        .all()
        .await?;
    let ids: Vec<Uuid> = open.iter().map(|item| item.id).collect();
    let note = match resolver {
        Some(_) => "a person checked the refund at the partner",
        None => "the partner reported the result of the refund",
    };
    crate::reconcile::close_items(transaction, tenant, outbox, open, resolution, note).await?;
    // Người vận hành giải mục: người kiểm và ghi chú của họ, cùng transaction đóng mục.
    if let Some(resolver) = resolver {
        let mut update = transaction
            .update::<Exception>()
            .set(Exception::RESOLVED_BY, Some(resolver.user))
            .filter(Exception::ID.is_in(ids));
        if let Some(note) = &resolver.note {
            update = update.set(Exception::NOTE, Some(note.clone()));
        }
        update.exec().await?;
    }
    Ok(())
}

/// Mục `refund_conflict` của lượt hoàn `row` (đối tác báo đã hoàn một lượt đã ghi `failed`), trong `transaction`.
pub(crate) async fn insert_conflict(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    row: &RefundRow,
) -> Result<(), Error> {
    tracing::error!(refund_id = %row.id, "the partner reports a refund succeeded that the ledger recorded as failed");
    let details = json!({
        "payment_id": row.payment_id, "refund_id": row.id, "reference": row.reference,
        "amount": money(row.amount_minor, &row.amount_currency)?,
        "action": "the partner reports this refund succeeded although it was recorded as failed: check whether \
                   the buyer was also refunded by hand",
    });
    crate::reconcile::insert_exception(
        transaction,
        tenant,
        outbox,
        crate::reconcile::REFUND_CONFLICT,
        &format!("ledger.payment:{}", row.payment_id),
        &details,
        &crate::reconcile::refund_conflict_key(row.id),
    )
    .await
}
