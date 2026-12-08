//! Tính tiền thuê bao SaaS (bước 35 mục 4): mỗi kỳ thanh toán thành một hoá đơn do khách vận
//! hành (nền tảng) lập cho khách thuê qua `dyn Invoices`, thu qua cổng thanh toán của khách vận hành
//! (`dyn Ledger::create_payment`), đánh dấu đã trả khi `ledger` báo đã thu.
//!
//! - Kỳ mở → job `plans.invoice_period` lập + phát hành hoá đơn (số không nhảy, thuế qua `TaxEngine`,
//!   ghi sổ — đều là việc của `invoices`). Khách vận hành chưa có ký hiệu hoá đơn thì bỏ qua (ghi log);
//!   kỳ vẫn trả được.
//! - `POST /billing-periods/{id}/pay` → lượt thu ở cổng của khách vận hành, trả `checkout_url`.
//! - Event `ledger.payment_succeeded` (`source_module = plans`, `source_id` = ID kỳ) → `mark_paid`.
//!   Event đến lại vô hại (kỳ đã trả thì bỏ qua). Số thực thu (`amount`) nhỏ hơn số của kỳ (hay
//!   khác loại tiền) thì kỳ vẫn mở.
//!
//! Giá của gói là số khách trả (đã gồm thuế). `plans` không tự đánh số, không tự tính thuế, không tự
//! ghi sổ.

use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_invoices::api::{Buyer, NewDocument, NewDocumentLine};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Executor, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::{TenantContext, TenantId, root_of};
use autoxide_ledger::api::NewPayment;

use crate::lifecycle::PeriodClaim;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{billing_period, plan};
use crate::permissions::BILLING_MANAGE;
use crate::service::{PlansService, now};

pub(crate) const INVOICE_PERIOD: &str = "plans.invoice_period";

/// Job lập hoá đơn cho một kỳ.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct InvoicePeriod {
    pub period_id: Uuid,
}

impl Job for InvoicePeriod {
    const KIND: &'static str = INVOICE_PERIOD;
}

/// A payment started for a billing period.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PayResponse {
    pub period_id: Uuid,
    pub payment_id: Uuid,
    /// `pending` until the partner reports the payment.
    pub status: String,
    pub amount: Money,
    /// The partner's page where you pay.
    pub checkout_url: Option<String>,
    /// QR payload, when the partner gives one.
    pub qr_payload: Option<String>,
    pub expires_at: Timestamp,
}

pub(crate) fn billing_profile_required() -> Error {
    Error::conflict(
        "plans.billing_profile_required",
        "Fill in the billing profile (name, email) before paying.",
    )
}

/// Thao tác cần hoá đơn / sổ (`invoices`, `ledger`) mà hai module đó đang tắt (`AUTOXIDE_MODULES`). Từ bước 71
/// G1 cả hai là module thử nghiệm, không bật mặc định, còn `plans` vẫn chính thức: `plans` giảm tính năng rõ ràng
/// thay vì lỗi lạ, và câu báo nói đúng cách bật.
// 409, không 503: đây là cấu hình lâu dài của máy chủ, gọi lại không giúp (agent hay thử lại khi gặp 503).
pub(crate) fn invoicing_unavailable() -> Error {
    Error::conflict(
        "plans.invoicing_unavailable",
        "Billing needs the `invoices` and `ledger` modules, which are turned off on this server; \
         retrying does not help. The operator turns them on by adding `tax,ledger,invoices` to \
         `AUTOXIDE_MODULES` and restarting; until then, pay by bank transfer as agreed with the \
         operator.",
    )
}

impl PlansService {
    /// Khách vận hành (bên bán thuê bao).
    pub(crate) fn operator(&self) -> Result<TenantContext, Error> {
        self.platform()
    }

    /// Xếp job xử lý hoá đơn của kỳ vừa huỷ (trong transaction huỷ kỳ): job `plans.invoice_period` thấy kỳ
    /// `void` có hoá đơn thì huỷ / điều chỉnh giảm nó; lỗi giữa chừng thì job thử lại. Khoá `void-invoice:<kỳ>`: một
    /// job.
    pub(crate) async fn enqueue_void_invoice<C: Executor>(
        &self,
        connection: &C,
        period_id: Uuid,
    ) -> Result<(), Error> {
        if self.invoices.is_none() {
            // `void_period` đã từ chối trước khi ghi; tới đây là lỗi lập trình — không bỏ qua hoá đơn trong im lặng.
            return Err(invoicing_unavailable());
        }
        self.jobs
            .enqueue_database(
                connection,
                &InvoicePeriod { period_id },
                EnqueueOptions::default().unique_key(format!("void-invoice:{period_id}")),
            )
            .await
            .map(|_| ())
    }

    /// Xếp job lập hoá đơn cho kỳ `period_id` (trong transaction mở kỳ).
    pub(crate) async fn enqueue_invoice<C: Executor>(
        &self,
        connection: &C,
        period_id: Uuid,
    ) -> Result<(), Error> {
        if self.invoices.is_none() {
            return Ok(());
        }
        self.jobs
            .enqueue_database(
                connection,
                &InvoicePeriod { period_id },
                EnqueueOptions::default().unique_key(format!("invoice:{period_id}")),
            )
            .await
            .map(|_| ())
    }

    /// Lập và phát hành hoá đơn cho kỳ `period_id` (job). Chạy lại vô hại: `reference` của chứng từ
    /// là `plans:{period_id}`, phát hành lại trả cùng số.
    pub(crate) async fn invoice_period(&self, period_id: Uuid) -> Result<(), Error> {
        let every = self.every(&crate::cross_tenant::INVOICING)?;
        // Bản commit mới nhất (`read_latest()`): kỳ vừa mở hay vừa huỷ.
        let period = every
            .read_latest()
            .find::<billing_period::Model>()
            .filter(billing_period::Model::ID.eq(period_id))
            .one()
            .await?;
        let Some(period) = period else {
            return Ok(());
        };
        let to_cancel = period.status == "void" && period.invoice_id.is_some();
        let to_issue =
            period.invoice_id.is_none() && period.status != "void" && period.amount_minor > 0;
        if !to_cancel && !to_issue {
            return Ok(());
        }
        // Job xếp lúc `invoices` còn bật mà nay tắt: báo lỗi để job thử lại rồi vào dead-letter — không bao giờ coi là
        // xong khi hoá đơn chưa lập hay chưa huỷ.
        let Some(invoices) = &self.invoices else { return Err(invoicing_unavailable()) };
        if to_cancel {
            // Lượt trước gắn hoá đơn vào kỳ vừa bị huỷ nhưng chưa huỷ xong hoá đơn (lỗi giữa
            // chừng): huỷ lại — `cancel` của `invoices` gọi lại vô hại.
            return self.cancel_invoice(&period).await;
        }
        if period.invoice_id.is_some() || period.status == "void" || period.amount_minor <= 0 {
            return Ok(());
        }
        let found = self
            .control
            .read()
            .find::<plan::Model>()
            .filter(plan::Model::ID.eq(period.plan_id))
            .one()
            .await?;
        let name = found.as_ref().map_or("Subscription", |found| found.name.as_str());
        let tenant = TenantId::from_uuid(period.tenant_id.as_uuid());
        let buyer = match self.billing_profile(tenant).await? {
            Some(profile) => {
                let mut buyer = match &profile.tax_code {
                    Some(code) => Buyer::business(profile.legal_name.clone(), code.clone()),
                    None => Buyer::consumer(Some(profile.legal_name.clone())),
                };
                buyer.email = Some(profile.email.clone());
                let parts: Vec<&str> = [
                    profile.address_line.as_deref(),
                    profile.address_commune_name.as_deref(),
                    profile.address_province_name.as_deref(),
                ]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect();
                buyer.address = (!parts.is_empty()).then(|| parts.join(", "));
                buyer
            }
            None => {
                let name = self
                    .open(tenant, &crate::cross_tenant::INVOICING)
                    .await
                    .map(|found| found.name().to_owned())
                    .ok();
                Buyer::consumer(name)
            }
        };
        let price = Money::from_columns(period.amount_minor, &period.amount_currency)?;
        let description = format!(
            "{name} ({} – {})",
            period.period_start.format("%Y-%m-%d"),
            period.period_end.format("%Y-%m-%d")
        );
        let line = NewDocumentLine::new(description, rust_decimal::Decimal::ONE, price)
            .service()
            .unit("period")
            .tax_category(self.tax_category.clone());
        let operator = self.operator()?;
        let draft = NewDocument::new(
            root_of(operator.id()),
            "vat_invoice",
            price.currency(),
            buyer,
            vec![line],
            "plans",
            format!("plans:{period_id}"),
        )
        .source_id(period_id.to_string())
        .prices_include_tax();
        let document =
            invoices.create_document(&operator, Actor::system(), draft).await?.into_inner();
        let issued = match invoices.issue(&operator, Actor::system(), document.id).await {
            Ok(issued) => issued,
            Err(error)
                if matches!(
                    error.code(),
                    "invoices.series_not_found" | "invoices.no_active_series"
                ) =>
            {
                tracing::warn!(
                    period_id = %period_id,
                    "no invoice series for subscription invoices; create one with POST /api/v1/invoices/series"
                );
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let number = match (&issued.symbol, issued.number) {
            (Some(symbol), Some(number)) => Some(format!("{symbol}-{number:07}")),
            _ => None,
        };
        // Hoá đơn phát hành ngoài transaction (có thể gọi nhà cung cấp): kỳ có thể vừa bị huỷ trong
        // lúc đó, và `void_period` đã đọc `invoice_id` trống nên không huỷ hoá đơn nào. Khoá kỳ
        // (cùng khoá với `void_period`) rồi gắn hoá đơn; kỳ đã huỷ thì huỷ luôn hoá đơn vừa
        // phát hành — kỳ huỷ không bao giờ còn hoá đơn GTGT hiệu lực (cả hai DB).
        let transaction = every.begin_write().await?;
        let Some(current) = transaction
            .find::<billing_period::Model>()
            .for_update()
            .filter(billing_period::Model::ID.eq(period_id))
            .one()
            .await?
        else {
            return Ok(());
        };
        let attached = transaction
            .update::<billing_period::Model>()
            .set(billing_period::Model::INVOICE_ID, Some(issued.id))
            .set(billing_period::Model::INVOICE_NUMBER, number)
            .set(billing_period::Model::UPDATED_AT, now())
            .filter(billing_period::Model::ID.eq(current.id))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| crate::lifecycle::billing_period_not_found(period_id))?;
        transaction.commit().await?;
        if attached.status == "void" {
            self.cancel_invoice(&attached).await?;
        }
        Ok(())
    }

    /// Khách trả kỳ `id` qua cổng thanh toán của khách vận hành.
    pub(crate) async fn pay(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        method: Option<String>,
        return_url: Option<String>,
    ) -> Result<PayResponse, Error> {
        principal.require(&BILLING_MANAGE)?;
        let period = self.billing_period(Some(tenant.id()), id).await?;
        if period.status != "open" {
            return Err(crate::lifecycle::billing_period_not_payable());
        }
        // Thu tiền cần `ledger`, và tiền thu phải có hoá đơn (`invoices`): thiếu một trong hai thì không nhận tiền.
        let (Some(ledger), Some(_)) = (&self.ledger, &self.invoices) else {
            return Err(invoicing_unavailable());
        };
        let profile =
            self.billing_profile(tenant.id()).await?.ok_or_else(billing_profile_required)?;
        if profile.legal_name.trim().is_empty() || profile.email.trim().is_empty() {
            return Err(billing_profile_required());
        }
        let amount = Money::from_columns(period.amount_minor, &period.amount_currency)?;
        let method = method.unwrap_or_else(|| "card".to_owned());
        if method.is_empty() || method.len() > 32 {
            return Err(Error::validation(vec![FieldError::new(
                "method",
                "length",
                "must be 1 to 32 characters",
            )]));
        }
        let operator = self.operator()?;
        // Lượt thu đã hết hạn / thất bại thì lập lượt mới (hậu tố tăng dần); lượt còn chờ thì trả lại.
        for attempt in 1..=20 {
            let reference = format!("plans:{id}:{attempt}");
            let mut payment = NewPayment::new(
                root_of(operator.id()),
                method.clone(),
                amount,
                "Subscription",
                "plans",
                reference,
            )
            .source_id(id.to_string());
            if let Some(url) = &return_url {
                payment = payment.return_url(url.clone());
            }
            let found =
                match ledger.create_payment(&operator, Actor::from(principal), payment).await {
                    Ok(found) => found.into_inner(),
                    // Gửi lại với nội dung khác (vd phương thức khác) → lượt kế tiếp.
                    Err(error) if error.code() == "reference_reused" => continue,
                    Err(error) => return Err(error),
                };
            if ["failed", "expired"].contains(&found.status.as_str()) {
                continue;
            }
            return Ok(PayResponse {
                period_id: id,
                payment_id: found.id,
                status: found.status,
                amount: found.amount,
                checkout_url: found.checkout_url,
                qr_payload: found.qr_payload,
                expires_at: found.expires_at,
            });
        }
        Err(Error::conflict(
            "plans.too_many_payment_attempts",
            "This billing period has had too many payment attempts. Contact the operator.",
        ))
    }

    /// Huỷ hoá đơn của kỳ vừa huỷ (nếu có).
    pub(crate) async fn cancel_invoice(&self, period: &billing_period::Model) -> Result<(), Error> {
        let Some(document) = period.invoice_id else { return Ok(()) };
        // Kỳ có hoá đơn mà `invoices` tắt: lỗi (job thử lại), không bỏ hoá đơn còn hiệu lực.
        let Some(invoices) = &self.invoices else { return Err(invoicing_unavailable()) };
        let operator = self.operator()?;
        match invoices
            .cancel(&operator, Actor::system(), document, "Billing period voided".to_owned())
            .await
        {
            Ok(_) => Ok(()),
            // Hoá đơn điện tử đã gửi cơ quan thuế mà luật không cho huỷ (Việt Nam từ 01/6/2025): lập điều
            // chỉnh giảm toàn bộ. `reference` cố định nên job chạy lại không lập hai lần.
            // Lượt trước đã điều chỉnh xong (gốc thành `adjusted`): đi lại đường điều chỉnh — cùng `reference`
            // nên trả lại đúng điều chỉnh đó, phát hành lại trả cùng số.
            Err(error)
                if matches!(
                    error.code(),
                    "invoices.einvoice_not_cancellable"
                        | "invoices.einvoice_cancel_unsupported"
                        | "invoices.not_cancellable"
                ) =>
            {
                let Some(original) = invoices.document(&operator, document).await? else {
                    return Ok(());
                };
                // `not_cancellable` khi gốc còn ở trạng thái huỷ được: trạng thái vừa đổi giữa lúc đọc và lúc khoá
                // (vd `issued` → `submitting`) — lỗi tạm, để job thử lại (kiểm độc lập #575, N1).
                if error.code() == "invoices.not_cancellable"
                    && ["issued", "submitting", "accepted", "rejected"]
                        .contains(&original.status.as_str())
                {
                    return Err(error);
                }
                // Gốc đã thay thế (hay ở trạng thái khác không huỷ, không điều chỉnh được): chạy lại không đổi được
                // gì — lỗi vĩnh viễn, báo người vận hành qua log thay vì thử lại tới dead-letter queue.
                if error.code() == "invoices.not_cancellable" && original.status != "adjusted" {
                    tracing::warn!(
                        period_id = %period.id,
                        document_id = %document,
                        status = original.status.as_str(),
                        "voided period: its invoice can be neither cancelled nor adjusted; correct it by hand"
                    );
                    return Ok(());
                }
                // Dòng ghi chú (`note`) không có tiền: không điều chỉnh.
                let lines = original
                    .lines
                    .iter()
                    .filter(|line| line.kind != "note")
                    .map(|line| {
                        let quantity = line
                            .quantity
                            .parse::<rust_decimal::Decimal>()
                            .map_err(|_| Error::internal("an invoice line has a bad quantity"))?;
                        let mut back = NewDocumentLine::new(
                            line.description.clone(),
                            quantity,
                            line.unit_price,
                        );
                        if line.kind == "service" {
                            back = back.service();
                        }
                        if let Some(category) = &line.tax_category {
                            back = back.tax_category(category.clone());
                        }
                        if let Some(unit) = &line.unit {
                            back = back.unit(unit.clone());
                        }
                        if let Some(item) = &line.item_ref {
                            back = back.item_ref(item.clone());
                        }
                        if line.discount.is_positive() {
                            back.discount = Some(line.discount);
                        }
                        // Điều chỉnh giảm toàn bộ: dòng giữ đúng chế độ giá và thuế cố định của dòng gốc.
                        if let Some(include) = line.prices_include_tax {
                            back = back.prices_include_tax(include);
                        }
                        if let Some(tax) = line.fixed_tax {
                            back = back.fixed_tax(tax);
                        }
                        Ok(back)
                    })
                    .collect::<Result<Vec<_>, Error>>()?;
                let reference = format!("plans:{}:void", period.id);
                let adjustment = match invoices
                    .adjust(&operator, Actor::system(), document, "decrease", lines, reference)
                    .await
                {
                    Ok(adjustment) => adjustment.into_inner(),
                    // Gốc đã được điều chỉnh bằng một chứng từ khác (không phải của lần chạy trước — lần đó cùng
                    // `reference` nên được trả lại ở trên): không tự điều chỉnh thêm, báo người vận hành. Gồm cả
                    // gốc đã giảm một phần, không còn đủ để giảm toàn bộ (`adjustment_exceeds_original`): thử lại
                    // không bao giờ khác đi.
                    Err(error)
                        if matches!(
                            error.code(),
                            "invoices.not_correctable" | "invoices.adjustment_exceeds_original"
                        ) =>
                    {
                        tracing::warn!(
                            period_id = %period.id,
                            document_id = %document,
                            "voided period: its invoice was already corrected by another document; check it by hand"
                        );
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
                invoices.issue(&operator, Actor::system(), adjustment.id).await.map(|_| ())
            }
            Err(error) => Err(error),
        }
    }
}

/// Job `plans.invoice_period`.
pub(crate) struct InvoicePeriodJob(pub Arc<PlansService>);

#[autoxide_kernel::async_trait]
impl JobHandler for InvoicePeriodJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: InvoicePeriod =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.invoice_period(payload.period_id).await
    }
}

/// Nghe `ledger.payment_succeeded`: kỳ của `plans` đã được thu.
pub(crate) struct PaymentListener(pub Arc<PlansService>);

#[autoxide_kernel::async_trait]
impl EventHandler for PaymentListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Kỳ thuê bao chỉ được thu ở khách vận hành (`operator`): event của khách khác — kể cả sandbox,
        // nơi `ledger` giả lập được thông báo của đối tác (UT-4) — không bao giờ đánh dấu kỳ đã trả.
        if event.payload["source_module"] != "plans" || event.tenant.id() != self.0.operator()?.id()
        {
            return Ok(());
        }
        let Some(period) =
            event.payload["source_id"].as_str().and_then(|id| id.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        let reference = event.payload["provider_ref"]
            .as_str()
            .or_else(|| event.payload["payment_id"].as_str())
            .unwrap_or("payment")
            .to_owned();
        // Số thực thu (`ledger` ghi cả khoản thiếu khi đối soát `accept_received`). Event không
        // mang số (bản cũ) thì coi như thu đủ — như trước.
        let received = match event.payload.get("amount") {
            Some(amount) if !amount.is_null() => {
                Some(serde_json::from_value::<Money>(amount.clone()).map_err(Error::internal)?)
            }
            _ => None,
        };
        let payment = event.payload["payment_id"].as_str().and_then(|id| id.parse::<Uuid>().ok());
        let outcome = match self
            .0
            .mark_paid(
                &crate::cross_tenant::PAYMENTS,
                Actor::system(),
                period,
                reference.clone(),
                None,
                received,
                payment,
            )
            .await
        {
            Ok(_) => PeriodClaim::Counted,
            // Thu thiếu: `ledger` chỉ báo số thiếu sau khi người đối soát chấp nhận (`accept_received`), nên không tự
            // hoàn trái quyết định của người đó; kỳ vẫn mở và khoản hiện ở hàng chờ đối soát (`late_payment`) để người
            // vận hành ghi tay hay hoàn.
            Err(error) if error.code() == "plans.billing_period_underpaid" => {
                PeriodClaim::Review("underpaid")
            }
            Err(error) if error.code() == "plans.billing_period_not_payable" => {
                self.0.claim_closed_period(period, payment, &reference, received).await?
            }
            Err(error) if error.code() == "plans.billing_period_not_found" => {
                PeriodClaim::Unclaimed("period_not_found")
            }
            Err(error) => return Err(error),
        };
        let (Some(ledger), Some(payment)) = (&self.0.ledger, payment) else {
            return Ok(());
        };
        match outcome {
            // Một luật "muộn" như `orders` (rà #591 C1): `plans` đã tính khoản vào kỳ thì báo `ledger` giữ — mục
            // `late_payment` (tiền về sau hạn của lượt thu, hay sau khi đối tác báo hỏng) đóng `kept`. Lỗi thì event
            // thử lại.
            PeriodClaim::Counted => ledger.keep_late_payment(&event.tenant, payment).await,
            PeriodClaim::Review(why) => {
                tracing::warn!(billing_period_id = %period, payment_id = %payment, reason = why, "payment not counted; left to reconciliation");
                ledger.report_unclaimed(&event.tenant, payment, why).await
            }
            PeriodClaim::Unclaimed(why) => {
                tracing::warn!(billing_period_id = %period, payment_id = %payment, reason = why, "payment not counted; refunding it");
                autoxide_ledger::api::refund_unclaimed(
                    ledger.as_ref(),
                    &event.tenant,
                    payment,
                    received,
                    "Subscription payment not counted",
                    format!("plans:{period}:unclaimed:{payment}"),
                )
                .await
            }
        }
    }
}
