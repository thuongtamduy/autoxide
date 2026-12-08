//! Thanh toán qua đối tác (bước 36 mục 5): tạo lượt thu, nhận webhook, ghi sổ khi đã thu, hoàn
//! tiền, hết hạn.
//!
//! Không gọi mạng trong transaction ghi: mỗi lệnh là transaction ngắn ghi trạng thái → commit →
//! gọi đối tác → transaction ngắn ghi kết quả. Lỗi mạng giữ trạng thái `pending`; gọi lại cùng
//! `reference` thì gọi lại đối tác với cùng ID (đối tác chống trùng theo mã đơn của merchant).
//!
//! Bút toán (chế độ tự thu; chế độ thu hộ / chia tại cổng ở mục 6): đã thu → Nợ `clearing.gateway`
//! / Có `receivable.customer`; hoàn → ngược lại. Doanh thu và thuế ghi lúc lập chứng từ (Nợ
//! `receivable.customer` / Có `revenue.*`, `tax.*`), không ở đây.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{
    AcceptedBy, Col, Cond, Handle, InTenant, Queries as _, Record, TenantKey,
};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::unstable::payment::{
    GatewayNotification, NotificationKind, PaymentGateway, PaymentIntent,
};
use autoxide_kernel::unstable::reference::{self, Reference, Submitted};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::api::{
    AccountKey, Counterparty, LineAccount, NewEntry, NewLine, NewPayment, Payment, Refund,
};
use crate::entity::{GatewayEvent, Payment as PaymentRow, Refund as RefundRow};
use crate::events;
use crate::permissions::{PAYMENTS_CREATE, READ};
use crate::service::{
    LedgerService, exchange_rate_missing, money, now, submit_once, valid_id, valid_name,
};

pub(crate) const PROCESS_GATEWAY_EVENT: &str = "ledger.process_gateway_event";
pub(crate) const EXPIRE_PAYMENTS: &str = "ledger.expire_payments";

// ---- Lỗi ----------------------------------------------------------------------------------------

pub(crate) fn gateway_not_configured(provider: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "ledger.gateway_not_configured",
        "The payment partner `{provider}` is not set up on this server.",
    )
    .with_param("provider", provider)
}

/// `via` của [`LedgerService::capture`] khi người đối soát xác nhận riêng số tiền thực thu.
pub(crate) const VIA_ACCEPTED: &str = "accepted";

pub(crate) fn payment_not_found() -> Error {
    Error::not_found("ledger.payment_not_found", "There is no such payment.")
}

pub(crate) fn payment_state(status: &str) -> Error {
    Error::conflict("ledger.payment_state", "The payment is `{status}`; this cannot be done now.")
        .with_param("status", status)
}

pub(crate) fn refund_exceeds(remaining: Money) -> Error {
    Error::new(
        ErrorKind::Validation,
        "ledger.refund_exceeds_payment",
        "The refund is more than what is left of the payment ({remaining}).",
    )
    .with_param("remaining_minor", remaining.minor())
    .with_param("remaining", remaining)
}

// ---- Mô tả ----------------------------------------------------------------------------------------

pub(crate) fn describe_payment(row: &PaymentRow) -> Result<Payment, Error> {
    Ok(Payment {
        id: row.id,
        org_id: row.org_id,
        book_id: row.book_id,
        provider: row.provider.clone(),
        provider_ref: row.provider_ref.clone(),
        method: row.method.clone(),
        description: row.description.clone(),
        amount: money(row.amount_minor, &row.amount_currency)?,
        received: match row.captured_at {
            Some(_) => Some(money(collected(row), &row.amount_currency)?),
            None => None,
        },
        refunded: money(row.refunded_minor, &row.amount_currency)?,
        status: row.status.clone(),
        checkout_url: row.checkout_url.clone(),
        qr_payload: row.qr_payload.clone(),
        transfer_code: row.transfer_code.clone(),
        bank_account_id: row.bank_account_id,
        expires_at: row.expires_at,
        captured_at: row.captured_at,
        source_module: row.source_module.clone(),
        source_id: row.source_id.clone(),
        reference: row.reference.clone(),
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

pub(crate) fn describe_refund(row: &RefundRow) -> Result<Refund, Error> {
    Ok(Refund {
        id: row.id,
        payment_id: row.payment_id,
        amount: money(row.amount_minor, &row.amount_currency)?,
        status: row.status.clone(),
        provider_ref: row.provider_ref.clone(),
        reason: row.reason.clone(),
        reference: row.reference.clone(),
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

pub(crate) fn payment_subject(id: Uuid) -> Option<String> {
    Some(format!("ledger.payment:{id}"))
}

/// Thân của event thanh toán (chỉ ID, số tiền, trạng thái).
fn created_payload(row: &PaymentRow) -> Result<events::PaymentCreated, Error> {
    Ok(events::PaymentCreated {
        payment_id: row.id,
        org_id: row.org_id,
        provider: row.provider.clone(),
        provider_ref: row.provider_ref.clone(),
        amount: money(row.amount_minor, &row.amount_currency)?,
        source_module: row.source_module.clone(),
        source_id: row.source_id.clone(),
        reference: row.reference.clone(),
    })
}

/// Job xử lý một thông báo đã lưu.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ProcessGatewayEvent {
    pub event_id: Uuid,
}

impl Job for ProcessGatewayEvent {
    const KIND: &'static str = PROCESS_GATEWAY_EVENT;
}

/// Thông báo đã kiểm, lưu dạng JSON trong `ledger_gateway_events.notification`.
#[derive(Debug, Serialize, Deserialize)]
struct StoredNotification {
    kind: String,
    provider_ref: String,
    payment_id: Option<Uuid>,
    amount_minor: i64,
    currency: String,
    reason: Option<String>,
    refund_provider_ref: Option<String>,
    occurred_at: Timestamp,
}

impl StoredNotification {
    fn of(notification: &GatewayNotification) -> Self {
        let (kind, reason, refund_ref) = match &notification.kind {
            NotificationKind::PaymentSucceeded => ("payment_succeeded", None, None),
            NotificationKind::PaymentFailed { reason } => {
                ("payment_failed", Some(reason.clone()), None)
            }
            NotificationKind::RefundSucceeded { refund_provider_ref } => {
                ("refund_succeeded", None, Some(refund_provider_ref.clone()))
            }
            NotificationKind::RefundFailed { refund_provider_ref } => {
                ("refund_failed", None, Some(refund_provider_ref.clone()))
            }
        };
        StoredNotification {
            kind: kind.to_owned(),
            provider_ref: notification.provider_ref.clone(),
            payment_id: notification.payment_id,
            amount_minor: notification.amount.minor(),
            currency: notification.amount.currency().code().to_owned(),
            reason,
            refund_provider_ref: refund_ref,
            occurred_at: notification.occurred_at,
        }
    }
}

/// Bộ lọc danh sách thanh toán.
#[derive(Debug, Clone, Default)]
pub(crate) struct PaymentFilter {
    pub status: Option<String>,
    pub source_module: Option<String>,
    pub source_id: Option<String>,
    /// Số tiền (đơn vị nhỏ nhất), đã kiểm ở handler.
    pub amount_minor: Option<i64>,
    /// Mã tiền tệ ISO 4217, đã kiểm.
    pub currency: Option<String>,
    /// Đúng nút nhận tiền (không gồm nhánh dưới).
    pub org_id: Option<Uuid>,
}

/// Lý do xuyên khách của lịch `ledger.expire_payments`: lịch chạy theo database (không có khách), việc tới hạn nằm rải ở mọi khách trên
/// database đó — quét mọi khách để tìm, rồi làm từng việc trong ngữ cảnh của đúng khách (`open_other_tenant`, cùng lý do).
pub(crate) const SWEEP_EXPIRE: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "ledger.expire_payments",
        "Expire the pending payments of every tenant past their deadline.",
    );

impl LedgerService {
    // ---- Cổng ----------------------------------------------------------------------------------

    pub(crate) fn gateway(&self, provider: Option<&str>) -> Result<Arc<dyn PaymentGateway>, Error> {
        match provider {
            Some(name) => self
                .gateways
                .iter()
                .find(|gateway| gateway.provider() == name)
                .cloned()
                .ok_or_else(|| gateway_not_configured(name)),
            None => match self.gateways.as_slice() {
                [only] => Ok(only.clone()),
                [] => Err(gateway_not_configured("-")),
                _ => Err(Error::validation(vec![FieldError::new(
                    "provider",
                    "required",
                    "is required: this server has several payment partners and this shop has no \
                     default one (ledger.payments.default_provider)",
                )])),
            },
        }
    }

    /// Như [`gateway`](Self::gateway), nhưng khi không nêu `provider` mà có nhiều cổng thì dùng cổng
    /// mặc định của khách (`ledger.payments.default_provider`).
    pub(crate) async fn gateway_for(
        &self,
        tenant: &TenantContext,
        provider: Option<&str>,
    ) -> Result<Arc<dyn PaymentGateway>, Error> {
        if provider.is_none()
            && self.gateways.len() > 1
            && let Some(settings) = &self.settings
            && let Some(chosen) = settings.get(tenant, &crate::service::DEFAULT_PROVIDER).await?
        {
            let chosen = chosen.as_str().trim();
            if !chosen.is_empty() {
                return self.gateway(Some(chosen));
            }
        }
        self.gateway(provider)
    }

    // ---- Tạo thanh toán ------------------------------------------------------------------------

    /// Kiểm `return_url` như `create_payment` sẽ kiểm, không tạo gì: để bên nguồn từ chối sớm, trước khi ghi đơn.
    pub(crate) async fn check_return_url(
        &self,
        tenant: &TenantContext,
        url: &str,
    ) -> Result<(), Error> {
        match crate::return_url::check(
            tenant,
            url,
            self.domains.as_deref(),
            self.settings.as_deref(),
        )
        .await?
        {
            Ok(_) => Ok(()),
            Err(problem) => Err(Error::validation(vec![problem])),
        }
    }

    /// Tạo lượt thu (`dyn Ledger`).
    pub(crate) async fn create_payment(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        input: NewPayment,
    ) -> Result<Submitted<Payment>, Error> {
        let mut problems = Vec::new();
        let reference = Reference::checked(&input.reference, "reference", &mut problems);
        if !input.amount.is_positive() {
            problems.push(FieldError::new("amount", "range", "must be greater than zero"));
        }
        let description = input.description.trim().to_owned();
        if !(1..=140).contains(&description.chars().count()) {
            problems.push(FieldError::new(
                "description",
                "length",
                "must be 1 to 140 characters long (no personal data)",
            ));
        }
        if !valid_name(&input.source_module) {
            problems.push(FieldError::new("source_module", "format", "must be a module name"));
        }
        if input.source_id.as_deref().is_some_and(|id| !valid_id(id)) {
            problems.push(FieldError::new(
                "source_id",
                "format",
                "must be 1 to 100 visible ASCII characters",
            ));
        }
        // Kiểm và chuẩn hoá `return_url` (P-5): chuỗi lưu, đưa vào dấu vân tay và gửi cho đối tác là đúng chuỗi
        // đã kiểm (`Url::as_str`), không phải chuỗi gốc.
        let mut input = input;
        if let Some(url) = input.return_url.take() {
            match crate::return_url::check(
                tenant,
                &url,
                self.domains.as_deref(),
                self.settings.as_deref(),
            )
            .await?
            {
                Ok(normalized) => input.return_url = Some(normalized),
                Err(problem) => {
                    input.return_url = Some(url);
                    problems.push(problem);
                }
            }
        }
        let gateway = match self.gateway_for(tenant, input.provider.as_deref()).await {
            Ok(gateway) => Some(gateway),
            Err(error) if error.code() == "validation_failed" => {
                problems.extend(error.fields().iter().cloned());
                None
            }
            Err(error) => return Err(error),
        };
        if let Some(gateway) = &gateway
            && !gateway.capabilities().methods.contains(&input.method)
        {
            problems.push(
                FieldError::new("method", "unsupported", "must be one of {values}")
                    .with_param("values", gateway.capabilities().methods.join(", ")),
            );
        }
        let expiry = Duration::from_mins(self.config.payment_expiry_minutes);
        let deadline =
            crate::service::payment_deadline(now() + expiry, input.expires_by, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let (Some(reference), Some(gateway)) = (reference, gateway) else {
            return Err(Error::internal("checked payment input went missing"));
        };
        let book = self.ensure_book(tenant, input.org).await?;
        if book.base_currency != input.amount.currency().code() {
            let base = Currency::parse(&book.base_currency)?;
            let today = self.today(tenant, input.org).await;
            return Err(exchange_rate_missing(base, input.amount.currency(), today));
        }
        let fingerprint = reference::fingerprint(&json!({
            "org": input.org.as_uuid(), "provider": gateway.provider(), "method": input.method,
            "amount": input.amount.minor(), "currency": input.amount.currency().code(),
            "description": description, "source_id": input.source_id, "return_url": input.return_url,
        }))?;
        let (db, outbox) = (tenant.db(), &self.outbox);
        let (reference, fingerprint, input, book, description, provider) =
            (&reference, &fingerprint, &input, &book, &description, gateway.provider());
        let submitted = submit_once(&db, move || async move {
            let transaction = db.begin_write().await?;
            let stored = transaction
                .find::<PaymentRow>()
                .filter(PaymentRow::SOURCE_MODULE.eq(input.source_module.clone()))
                .filter(PaymentRow::REFERENCE.eq(reference.as_str().to_owned()))
                .one()
                .await?
                .map(|row| {
                    let fingerprint = row.reference_fingerprint.clone();
                    (row, fingerprint)
                });
            if let Some(existing) = reference::replayed(stored, reference, fingerprint)? {
                return Ok(Submitted::Replayed(existing));
            }
            let at = now();
            let row = PaymentRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: book.org_id,
                book_id: book.id,
                provider: provider.to_owned(),
                provider_ref: None,
                method: input.method.clone(),
                description: description.clone(),
                amount_minor: input.amount.minor(),
                amount_currency: input.amount.currency().code().to_owned(),
                refunded_minor: 0,
                status: "pending".to_owned(),
                checkout_url: None,
                qr_payload: None,
                return_url: input.return_url.clone(),
                expires_at: deadline,
                captured_at: None,
                source_module: input.source_module.clone(),
                source_id: input.source_id.clone(),
                reference: reference.as_str().to_owned(),
                reference_fingerprint: fingerprint.clone(),
                created_at: at,
                updated_at: at,
                transfer_code: None,
                bank_account_id: None,
                captured_minor: None,
                sandbox: tenant.is_sandbox(),
            };
            transaction.insert(row.clone()).exec().await?;
            let event = created_payload(&row)?;
            outbox.record(&transaction, tenant, actor, payment_subject(row.id), &event).await?;
            transaction.commit().await?;
            Ok(Submitted::Created(row))
        })
        .await?;
        let created = matches!(submitted, Submitted::Created(_));
        let mut row = submitted.into_inner();
        // Ngoài transaction: gọi đối tác (cả khi gửi lại mà lần trước đối tác chưa trả lời).
        if row.status == "pending" && row.provider_ref.is_none() {
            let amount = money(row.amount_minor, &row.amount_currency)?;
            let intent =
                PaymentIntent::new(row.id, amount, &row.method, &row.description, row.expires_at)
                    .return_url(row.return_url.clone());
            let answer = gateway.create_payment(tenant.id(), &intent).await?;
            // Transaction ngắn một câu (như câu tự commit trước đây); chỉ ghi khi chưa có mã của đối tác — hai lần gửi
            // cùng lúc thì lần ghi trước thắng — rồi đọc lại bản đã lưu trong cùng transaction (đường ghi).
            let transaction = db.begin_write().await?;
            transaction
                .update::<PaymentRow>()
                .set(PaymentRow::PROVIDER_REF, Some(answer.provider_ref.clone()))
                .set(PaymentRow::CHECKOUT_URL, answer.checkout_url.clone())
                .set(PaymentRow::QR_PAYLOAD, answer.qr_payload.clone())
                .set(PaymentRow::UPDATED_AT, now())
                .filter(PaymentRow::ID.eq(row.id))
                .filter(PaymentRow::PROVIDER_REF.is_null())
                .exec()
                .await?;
            let saved = Self::find_payment(&transaction, row.id).await?;
            transaction.commit().await?;
            row = saved.ok_or_else(payment_not_found)?;
        }
        let described = describe_payment(&row)?;
        Ok(if created { Submitted::Created(described) } else { Submitted::Replayed(described) })
    }

    /// Tạo lượt thu qua REST / MCP: cần `ledger.payments_create` ở nút nhận tiền.
    pub(crate) async fn create_payment_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewPayment,
    ) -> Result<Submitted<Payment>, Error> {
        principal.may_attempt(&PAYMENTS_CREATE)?;
        principal
            .require_at(&tenant.db().read(), &PAYMENTS_CREATE, OrgTarget::unowned(input.org))
            .await?;
        self.create_payment(tenant, Actor::from(principal), input).await
    }

    // ---- Đọc -----------------------------------------------------------------------------------

    /// Thanh toán `id` của khách qua `handle` (đọc, hay trong transaction ghi của bên gọi).
    pub(crate) async fn find_payment<H: Handle<Access = InTenant>>(
        handle: &H,
        id: Uuid,
    ) -> Result<Option<PaymentRow>, Error> {
        handle.find::<PaymentRow>().filter(PaymentRow::ID.eq(id)).one().await
    }

    /// Thanh toán `id` đọc bản commit mới nhất (bản vừa ghi; read replica có thể chưa thấy).
    pub(crate) async fn fresh_payment(
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<PaymentRow>, Error> {
        fresh(tenant, PaymentRow::ID.eq(id)).await
    }

    /// Thanh toán `id` cho người có `permission` ở nút nhận tiền; ngoài phạm vi: như không có.
    pub(crate) async fn payment_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::ScopedPermission,
        id: Uuid,
    ) -> Result<PaymentRow, Error> {
        principal.may_attempt(permission)?;
        let read = tenant.db().read();
        let found = Self::find_payment(&read, id).await?.ok_or_else(payment_not_found)?;
        principal
            .require_at(&read, permission, OrgTarget::unowned(OrgId::from_uuid(found.org_id)))
            .await
            .map_err(|error| {
                if error.code() == "org_out_of_scope" { payment_not_found() } else { error }
            })?;
        Ok(found)
    }

    pub(crate) async fn list_payments(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: PaymentFilter,
        page: &PageRequest,
    ) -> Result<Page<PaymentRow>, Error> {
        let condition =
            principal.scope(&READ, PaymentRow::ORG_ID, None::<Col<PaymentRow, Uuid>>)?;
        let read = tenant.db().read();
        let mut select = read.find::<PaymentRow>().filter(condition);
        if let Some(status) = filter.status {
            select = select.filter(PaymentRow::STATUS.eq(status));
        }
        if let Some(module) = filter.source_module {
            select = select.filter(PaymentRow::SOURCE_MODULE.eq(module));
        }
        if let Some(id) = filter.source_id {
            select = select.filter(PaymentRow::SOURCE_ID.eq(Some(id)));
        }
        if let Some(minor) = filter.amount_minor {
            select = select.filter(PaymentRow::AMOUNT_MINOR.eq(minor));
        }
        if let Some(currency) = filter.currency {
            select = select.filter(PaymentRow::AMOUNT_CURRENCY.eq(currency));
        }
        if let Some(org) = filter.org_id {
            select = select.filter(PaymentRow::ORG_ID.eq(org));
        }
        select.page(PaymentRow::ID, page).await
    }

    pub(crate) async fn refunds_of(
        &self,
        tenant: &TenantContext,
        payment_id: Uuid,
    ) -> Result<Vec<RefundRow>, Error> {
        tenant
            .db()
            .read()
            .find::<RefundRow>()
            .filter(RefundRow::PAYMENT_ID.eq(payment_id))
            .order_asc(RefundRow::ID)
            .all()
            .await
    }

    // ---- Webhook -------------------------------------------------------------------------------

    /// Nhận webhook của đối tác `provider`: kiểm chữ ký trên thân thô, lưu nguyên văn và xếp job
    /// trong một transaction. Sai chữ ký → 401, không lưu gì. Gửi lại cùng mã thông báo → không làm
    /// gì thêm.
    pub(crate) async fn receive_webhook(
        &self,
        tenant: &TenantContext,
        provider: &str,
        headers: &autoxide_kernel::http::Headers,
        body: &[u8],
    ) -> Result<(), Error> {
        let gateway = self.gateway(Some(provider))?;
        let notification = match gateway.verify_signed(tenant.id(), headers, body).await {
            Ok(notification) => notification,
            Err(error) => {
                metrics::counter!("ledger_webhook_rejected_total", "provider" => gateway.provider())
                    .increment(1);
                tracing::warn!(provider = gateway.provider(), "payment webhook rejected");
                return Err(error);
            }
        };
        let text = String::from_utf8_lossy(body).into_owned();
        self.record_notification(tenant, gateway.provider(), &notification, text).await?;
        Ok(())
    }

    /// Lưu thông báo đã kiểm của đối tác `provider` (`body`: nguyên văn) và xếp job xử lý, trong một
    /// transaction. Chung cho webhook thật và thông báo giả lập trong sandbox (`simulate.rs`): từ đây trở
    /// đi hai đường chạy cùng một code. Trả ID dòng đã lưu; cùng mã thông báo đã có → `None`.
    pub(crate) async fn record_notification(
        &self,
        tenant: &TenantContext,
        provider: &str,
        notification: &GatewayNotification,
        text: String,
    ) -> Result<Option<Uuid>, Error> {
        let stored = serde_json::to_string(&StoredNotification::of(notification))
            .map_err(Error::internal)?;
        let (db, jobs) = (tenant.db(), &self.jobs);
        db.write_with_retry(move || {
            let (stored, text) = (stored.clone(), text.clone());
            async move {
                let transaction = db.begin_write().await?;
                let id = Uuid::now_v7();
                // Unique (khách, đối tác, mã thông báo): gửi lại cùng mã thì không chèn gì (0 dòng), không xếp job.
                let inserted = transaction
                    .insert(GatewayEvent {
                        id,
                        tenant_id: TenantKey::new(tenant.id()),
                        provider: provider.to_owned(),
                        provider_event_id: notification.event_id.clone(),
                        kind: "payment".to_owned(),
                        body: text,
                        notification: stored,
                        status: "pending".to_owned(),
                        error: None,
                        received_at: now(),
                        processed_at: None,
                    })
                    .on_conflict_do_nothing([
                        GatewayEvent::TENANT_ID.key(),
                        GatewayEvent::PROVIDER.key(),
                        GatewayEvent::PROVIDER_EVENT_ID.key(),
                    ])
                    .exec()
                    .await?;
                if inserted == 1 {
                    jobs.enqueue(
                        &transaction,
                        tenant,
                        &ProcessGatewayEvent { event_id: id },
                        EnqueueOptions::default().unique_key(id.to_string()),
                    )
                    .await?;
                }
                transaction.commit().await?;
                Ok((inserted == 1).then_some(id))
            }
        })
        .await
    }

    /// Xử lý thông báo `event_id` đã lưu (job). Chạy lại vô hại.
    pub(crate) async fn process_gateway_event(
        &self,
        tenant: &TenantContext,
        event_id: Uuid,
    ) -> Result<(), Error> {
        let Some(stored) = fresh(tenant, GatewayEvent::ID.eq(event_id)).await? else {
            return Ok(());
        };
        if stored.status != "pending" {
            return Ok(());
        }
        let notice: StoredNotification =
            serde_json::from_str(&stored.notification).map_err(Error::internal)?;
        let amount = Money::from_columns(notice.amount_minor, &notice.currency)?;
        let outcome = match notice.kind.as_str() {
            "payment_succeeded" => {
                let found = self.payment_by_ref(tenant, &stored.provider, &notice).await?;
                match found {
                    Some(row) => {
                        self.capture(tenant, row.id, amount, "webhook").await?;
                        "processed"
                    }
                    None => {
                        self.open_exception(
                            tenant,
                            "unmatched_credit",
                            &format!("ledger.gateway_event:{}", stored.id),
                            json!({"provider": stored.provider, "provider_ref": notice.provider_ref, "amount": amount}),
                            &format!("unmatched_credit:{}:{}", stored.provider, notice.provider_ref),
                        )
                        .await?;
                        "ignored"
                    }
                }
            }
            "payment_failed" => {
                if let Some(row) = self.payment_by_ref(tenant, &stored.provider, &notice).await? {
                    let reason = notice.reason.clone().unwrap_or_else(|| "declined".to_owned());
                    self.fail_payment(tenant, row.id, &reason).await?;
                }
                "processed"
            }
            "refund_succeeded" | "refund_failed" => {
                // Chỉ lượt hoàn của thanh toán qua đúng đối tác gửi thông báo, và thông báo phải nêu
                // mã: mã rỗng / mã của đối tác khác không khớp lượt hoàn nào (rà soát bảo mật 2026-11).
                let reference = notice.refund_provider_ref.clone().unwrap_or_default();
                let found = if reference.is_empty() {
                    None
                } else {
                    fresh(tenant, RefundRow::PROVIDER_REF.eq(Some(reference.clone()))).await?
                };
                // Lượt hoàn chưa có mã của đối tác (phản hồi lúc gửi bị mất — `pending` / `unknown`): đối tác chống trùng
                // và báo theo id lượt hoàn của `ledger` (vd MoMo dùng nó làm mã lệnh hoàn) — khớp theo id, vẫn chỉ
                // lượt của thanh toán qua đúng đối tác này (kiểm ở dưới).
                let found = match (found, reference.parse::<Uuid>()) {
                    (None, Ok(refund_id)) => {
                        fresh(
                            tenant,
                            Cond::all()
                                .with(RefundRow::ID.eq(refund_id))
                                .with(RefundRow::PROVIDER_REF.is_null()),
                        )
                        .await?
                    }
                    (found, _) => found,
                };
                let found = match found {
                    Some(found) => Self::fresh_payment(tenant, found.payment_id)
                        .await?
                        .filter(|payment| payment.provider == stored.provider)
                        .map(|_| found),
                    None => None,
                };
                if let Some(found) = found {
                    if notice.kind == "refund_succeeded" {
                        self.complete_refund(tenant, found.id).await?;
                    } else {
                        self.fail_refund(tenant, found.id).await?;
                    }
                }
                "processed"
            }
            _ => "ignored",
        };
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<GatewayEvent>()
            .set(GatewayEvent::STATUS, outcome.to_owned())
            .set(GatewayEvent::PROCESSED_AT, Some(now()))
            .filter(GatewayEvent::ID.eq(stored.id))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn payment_by_ref(
        &self,
        tenant: &TenantContext,
        provider: &str,
        notice: &StoredNotification,
    ) -> Result<Option<PaymentRow>, Error> {
        let by_ref = fresh(
            tenant,
            Cond::all()
                .with(PaymentRow::PROVIDER.eq(provider.to_owned()))
                .with(PaymentRow::PROVIDER_REF.eq(Some(notice.provider_ref.clone()))),
        )
        .await?;
        if by_ref.is_some() {
            return Ok(by_ref);
        }
        match notice.payment_id {
            Some(id) => {
                Ok(Self::fresh_payment(tenant, id).await?.filter(|row| row.provider == provider))
            }
            None => Ok(None),
        }
    }

    /// Đối tác đã thu `received` cho thanh toán `id` (`via`: `webhook`, `reconcile`, `bank_feed`,
    /// `manual`, [`VIA_ACCEPTED`]). Đúng số tiền → ghi bút toán (theo `reference` ổn định, gọi lại
    /// không ghi trùng), chuyển `succeeded`, phát `ledger.payment_succeeded` mang số thực thu. Sai
    /// số → `needs_review` + hàng chờ; chỉ người đối soát xác nhận riêng ([`VIA_ACCEPTED`]) mới ghi
    /// được số lệch. Trả `true` khi tiền được ghi là về muộn (mục `late_payment` đã mở).
    pub(crate) async fn capture(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        received: Money,
        via: &str,
    ) -> Result<bool, Error> {
        self.capture_for(tenant, id, received, via, None).await
    }

    /// Như [`capture`](Self::capture); `claim`: mục chờ đã nhận việc khớp thanh toán này — đánh dấu mục "chính lệnh
    /// này đã ghi thu" (`claim_captured`) CÙNG transaction chuyển thanh toán `succeeded`, để bên hoàn tất mục biết
    /// tiền của mục đã vào sổ hay thanh toán được thu bằng đường khác.
    pub(crate) async fn capture_for(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        received: Money,
        via: &str,
        claim: Option<Uuid>,
    ) -> Result<bool, Error> {
        let current = Self::fresh_payment(tenant, id).await?.ok_or_else(payment_not_found)?;
        if current.status == "succeeded" {
            return Ok(false);
        }
        let expected = money(current.amount_minor, &current.amount_currency)?;
        if received != expected && via != VIA_ACCEPTED {
            self.mark_needs_review(tenant, &current, received).await?;
            return Ok(false);
        }
        // Bút toán trước (gọi lại an toàn), trạng thái sau: lỗi giữa chừng thì job chạy lại.
        let book = OrgId::from_uuid(current.org_id);
        // Chuyển khoản VietQR: tiền đã vào thẳng tài khoản ngân hàng của nút (tự thu); qua cổng:
        // tiền nằm ở đối tác (`clearing.gateway`).
        let clearing = match current.bank_account_id {
            Some(account) => AccountKey::new(book, "cash.bank", received.currency())
                .with_counterparty(Counterparty::new("bank_account", account.to_string())),
            None => AccountKey::new(book, "clearing.gateway", received.currency())
                .with_counterparty(Counterparty::new("partner", current.provider.clone())),
        };
        let receivable = AccountKey::new(book, "receivable.customer", received.currency());
        let entry = NewEntry::new(
            book,
            "ledger",
            "payment",
            format!("payment:{id}:captured"),
            "Payment collected by the partner",
            vec![
                NewLine::debit(LineAccount::Key(clearing), received),
                NewLine::credit(LineAccount::Key(receivable), received),
            ],
        )
        .source_id(id.to_string());
        self.post(tenant, Actor::system(), entry).await?;
        // Một mốc thời gian cho cả lần đọc và lần kiểm sau khoá: hạn trôi qua giữa hai lần không làm job hỏng
        // (rà #591 N3) — chỉ trạng thái đổi (vừa báo hỏng / hết hạn) mới bắt chạy lại.
        let read_at = now();
        let late = arrived_late(&current, read_at);
        if late {
            // Tiền về sau khi đã hết hạn / đã hỏng: vẫn ghi (tiền đã ở đối tác), mở hàng chờ để người
            // quyết giữ hay hoàn. Mở TRƯỚC khi chuyển `succeeded` (event tới module nguồn): lượt hoàn tự
            // động của module nguồn xong sau đó thì tự đóng mục (`close_late_payment_if_refunded`).
            self.open_exception(
                tenant,
                crate::reconcile::LATE_PAYMENT,
                &format!("ledger.payment:{id}"),
                json!({"payment_id": id, "amount": received}),
                &crate::reconcile::late_payment_key(id),
            )
            .await?;
        }
        let (db, outbox) = (tenant.db(), &self.outbox);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let Some(row) = transaction
                .find::<PaymentRow>()
                .filter(PaymentRow::ID.eq(id))
                .for_update()
                .one()
                .await?
            else {
                return Err(payment_not_found());
            };
            if row.status == "succeeded" {
                return Ok(());
            }
            // Trạng thái đổi giữa lần đọc trên và lúc khoá (vd vừa báo hỏng): chưa mở mục mà giờ phải
            // mở thì dừng — job chạy lại, đọc lại, mở mục rồi mới ghi thu.
            if !late && arrived_late(&row, read_at) {
                return Err(payment_state(&row.status));
            }
            let at = now();
            let saved = transaction
                .update::<PaymentRow>()
                .set(PaymentRow::STATUS, "succeeded".to_owned())
                .set(PaymentRow::CAPTURED_AT, Some(at))
                // Số thực thu (có thể nhỏ hơn số phải thu khi người duyệt nhận số đã nhận): trần hoàn.
                .set(PaymentRow::CAPTURED_MINOR, Some(received.minor()))
                .set(PaymentRow::UPDATED_AT, at)
                .filter(PaymentRow::ID.eq(row.id))
                .returning()
                .await?
                .pop()
                .ok_or_else(payment_not_found)?;
            // Số thực thu, không phải số phải thu: bên nghe cộng đúng tiền đã vào.
            let event = events::PaymentSucceeded {
                payment_id: saved.id,
                org_id: saved.org_id,
                provider: saved.provider.clone(),
                provider_ref: saved.provider_ref.clone(),
                amount: received,
                source_module: saved.source_module.clone(),
                source_id: saved.source_id.clone(),
                reference: saved.reference.clone(),
            };
            outbox
                .record(&transaction, tenant, Actor::system(), payment_subject(id), &event)
                .await?;
            if let Some(claim) = claim {
                transaction
                    .update::<crate::entity::Exception>()
                    .set(crate::entity::Exception::CLAIM_CAPTURED, true)
                    .filter(crate::entity::Exception::ID.eq(claim))
                    .filter(
                        crate::entity::Exception::STATUS.eq(crate::reconcile::RESOLVING.to_owned()),
                    )
                    .filter(crate::entity::Exception::CLAIMED_PAYMENT_ID.eq(Some(id)))
                    .exec()
                    .await?;
            }
            transaction.commit().await?;
            Ok(())
        })
        .await?;
        Ok(late)
    }

    async fn mark_needs_review(
        &self,
        tenant: &TenantContext,
        current: &PaymentRow,
        received: Money,
    ) -> Result<(), Error> {
        // Cập nhật có điều kiện (chỉ từ `pending` / `expired`), một câu trong transaction ngắn.
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<PaymentRow>()
            .set(PaymentRow::STATUS, "needs_review".to_owned())
            .set(PaymentRow::UPDATED_AT, now())
            .filter(PaymentRow::ID.eq(current.id))
            .filter(PaymentRow::STATUS.is_in(["pending".to_owned(), "expired".to_owned()]))
            .exec()
            .await?;
        transaction.commit().await?;
        self.open_exception(
            tenant,
            "amount_mismatch",
            &format!("ledger.payment:{}", current.id),
            json!({
                "payment_id": current.id,
                "expected": money(current.amount_minor, &current.amount_currency)?,
                "received": received, "received_minor": received.minor(),
            }),
            &format!("amount_mismatch:{}", current.id),
        )
        .await
    }

    async fn fail_payment(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        reason: &str,
    ) -> Result<(), Error> {
        let (db, outbox) = (tenant.db(), &self.outbox);
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let Some(row) = transaction
                .find::<PaymentRow>()
                .filter(PaymentRow::ID.eq(id))
                .for_update()
                .one()
                .await?
            else {
                return Ok(());
            };
            // Chỉ đi tới, không lùi: đã thu thì thông báo "thất bại" đến muộn bị bỏ qua.
            if row.status != "pending" {
                return Ok(());
            }
            let status = if reason == "expired" { "expired" } else { "failed" };
            let saved = transaction
                .update::<PaymentRow>()
                .set(PaymentRow::STATUS, status.to_owned())
                .set(PaymentRow::UPDATED_AT, now())
                .filter(PaymentRow::ID.eq(row.id))
                .returning()
                .await?
                .pop()
                .ok_or_else(payment_not_found)?;
            let event = events::PaymentFailed {
                payment_id: saved.id,
                org_id: saved.org_id,
                provider: saved.provider.clone(),
                provider_ref: saved.provider_ref.clone(),
                amount: money(saved.amount_minor, &saved.amount_currency)?,
                source_module: saved.source_module.clone(),
                source_id: saved.source_id.clone(),
                reference: saved.reference.clone(),
                reason: reason.to_owned(),
            };
            outbox
                .record(&transaction, tenant, Actor::system(), payment_subject(id), &event)
                .await?;
            transaction.commit().await?;
            Ok(())
        })
        .await
    }

    /// `dyn Ledger::cancel_payments`: mọi lượt thu `pending` của nguồn (`source_module`, `source_id`) → `failed` (lý do
    /// `reason`), qua đúng đường của thông báo "hỏng" (khoá dòng, chỉ đi tới, event `ledger.payment_failed`). Tiền
    /// vẫn về sau đó thì là tiền về muộn: mục `late_payment` mở, module nguồn hoàn.
    pub(crate) async fn cancel_payments(
        &self,
        tenant: &TenantContext,
        source_module: &str,
        source_id: &str,
        reason: &str,
    ) -> Result<(), Error> {
        let reason: String = reason.chars().take(64).collect();
        // Lặp theo trang (theo id), không bỏ sót khi nguồn có nhiều lượt; đọc qua handle `tenant.db()`. Lượt vừa tạo mà
        // read replica chưa thấy vẫn được bắt: tiền về cho nó sau đó đi đường "không được tính" của module nguồn.
        let mut after: Option<Uuid> = None;
        loop {
            let read = tenant.db().read();
            let mut select = read
                .find::<PaymentRow>()
                .filter(PaymentRow::SOURCE_MODULE.eq(source_module.to_owned()))
                .filter(PaymentRow::SOURCE_ID.eq(Some(source_id.to_owned())))
                .filter(PaymentRow::STATUS.eq("pending".to_owned()));
            if let Some(last) = after {
                select = select.filter(PaymentRow::ID.gt(last));
            }
            let page: Vec<Uuid> = select
                .select((PaymentRow::ID,))
                .order_asc(PaymentRow::ID)
                .limit(200)
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id)
                .collect();
            for id in &page {
                self.fail_payment(tenant, *id, &reason).await?;
            }
            match page.last() {
                Some(last) if page.len() == 200 => after = Some(*last),
                _ => return Ok(()),
            }
        }
    }

    /// `dyn Ledger::cancel_at_partner`: lượt thu đã `failed` / `expired` → bảo đối tác đóng lượt thu của nó. Gọi
    /// đối tác ngoài transaction. Đối tác không có lệnh huỷ (`payment.not_supported`) thì xong, không phải lỗi.
    pub(crate) async fn cancel_at_partner(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let Some(row) = Self::find_payment(&tenant.db().read(), id).await? else {
            return Err(payment_not_found());
        };
        if !matches!(row.status.as_str(), "failed" | "expired") {
            return Ok(());
        }
        let Some(provider_ref) = row.provider_ref.as_deref() else {
            return Ok(());
        };
        let gateway = self.gateway(Some(&row.provider))?;
        match gateway.cancel_payment(tenant.id(), provider_ref).await {
            Err(error) if error.code() == "payment.not_supported" => Ok(()),
            other => other,
        }
    }

    /// Thanh toán `pending` quá hạn trên database của `all` → `expired` (job mỗi phút). Trả số đã đổi.
    pub(crate) async fn expire_payments(
        &self,
        all: autoxide_kernel::db::AllTenants<'_>,
    ) -> Result<u64, Error> {
        // Job chạy theo database, không theo khách: tìm lượt thu quá hạn của MỌI khách trên database (handle quét mọi
        // khách, có lý do), rồi đổi từng lượt trong ngữ cảnh của đúng khách đó.
        let due: Vec<(TenantKey, Uuid)> = all
            .read()
            .find::<PaymentRow>()
            .filter(PaymentRow::STATUS.eq("pending".to_owned()))
            .filter(PaymentRow::EXPIRES_AT.lt(Timestamp::now()))
            .select((PaymentRow::TENANT_ID, PaymentRow::ID))
            .limit(500)
            .all()
            .await?;
        let mut expired = 0;
        for (tenant, id) in due {
            let tenant = self
                .tenants
                .open_other_tenant(TenantId::from_uuid(tenant.as_uuid()), &SWEEP_EXPIRE)
                .await?;
            self.fail_payment(&tenant, id, "expired").await?;
            expired += 1;
        }
        Ok(expired)
    }
}

/// Job `ledger.process_gateway_event`.
pub(crate) struct ProcessGatewayEventJob(pub Arc<LedgerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ProcessGatewayEventJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: ProcessGatewayEvent =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("ledger.process_gateway_event needs a tenant"))?;
        self.0.process_gateway_event(tenant, payload.event_id).await
    }
}

/// Job `ledger.expire_payments` (mỗi phút, mọi database).
pub(crate) struct ExpirePaymentsJob(pub Arc<LedgerService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ExpirePaymentsJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.expire_payments(job.sweep_all_tenants(&SWEEP_EXPIRE)?).await.map(|_| ())
    }
}

/// Số đã thu của thanh toán: số thực thu lúc ghi thu, thanh toán ghi thu trước m0012 thì số phải thu.
/// Trần của tổng số hoàn — nhận thiếu rồi hoàn theo số phải thu là trả ra nhiều hơn đã vào (rà soát
/// bảo mật 2026-11).
/// Tiền về muộn (UT-6): sau hạn của lượt thu, hay sau khi đối tác đã báo hỏng (thông báo sai thứ tự) —
/// module nguồn có thể đã huỷ chứng từ hay mở lượt thu khác, người vận hành phải thấy (`late_payment`).
fn arrived_late(row: &PaymentRow, at: Timestamp) -> bool {
    matches!(row.status.as_str(), "expired" | "failed") || row.expires_at <= at
}

pub(crate) fn collected(row: &PaymentRow) -> i64 {
    row.captured_minor.unwrap_or(row.amount_minor)
}

/// Bản ghi khớp `condition` đọc bản commit mới nhất (`read_latest()`): thấy bản vừa commit mà read replica có thể chưa
/// thấy, không mở transaction ghi. Không khoá dòng.
pub(crate) async fn fresh<R: Record>(
    tenant: &TenantContext,
    condition: Cond<R>,
) -> Result<Option<R>, Error>
where
    R::Scope: AcceptedBy<InTenant>,
{
    tenant.db().read_latest().find::<R>().filter(condition).one().await
}
