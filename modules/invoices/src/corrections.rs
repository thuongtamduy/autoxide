//! Huỷ, điều chỉnh, thay thế chứng từ đã phát hành (tách khỏi `issue.rs` theo trách nhiệm; chỉ di chuyển code). Đã
//! chấp nhận: chỉ sửa bằng chứng từ điều chỉnh / thay thế, hay huỷ (NĐ 123/2020 Điều 19 sửa bởi NĐ 70/2025; từ
//! 01/7/2026 TT 91/2026/TT-BTC Điều 10 — do AI rà 03/12/2026).

use autoxide_kernel::time::Timestamp;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::einvoice::EInvoiceCancel;
use autoxide_kernel::unstable::reference::Submitted;
use uuid::Uuid;

use crate::api::{Buyer, Document, NewDocument, NewDocumentLine};
use crate::documents::{lock_document, saved_one};
use crate::entity::{document, series};
use crate::events;
use crate::permissions::CORRECT;
use crate::service::{InvoicesService, describe, describe_fresh, document_not_found, now};

pub(crate) fn not_correctable(status: &str) -> Error {
    Error::conflict(
        "invoices.not_correctable",
        "This document cannot be adjusted or replaced (it is `{status}`). Only an issued document can be; an adjusted \
         document takes further adjustments, not a replacement.",
    )
    .with_param("status", status)
}

/// Gốc gửi qua nhà cung cấp hoá đơn điện tử còn chờ gửi / chờ kết quả: lỗi tạm — gọi lại khi cơ quan thuế đã trả lời.
pub(crate) fn correction_pending(status: &str) -> Error {
    Error::conflict(
        "invoices.correction_pending",
        "This document is still being sent to the tax authority (it is `{status}`); adjust or replace it once the tax \
         authority has answered. Try again later.",
    )
    .with_param("status", status)
}

/// Điều chỉnh giảm vượt phần còn lại của chứng từ gốc (tổng gốc + điều chỉnh tăng − điều chỉnh giảm đã phát hành).
pub(crate) fn adjustment_exceeds_original(remaining: Money) -> Error {
    Error::conflict(
        "invoices.adjustment_exceeds_original",
        "A decrease adjustment cannot exceed what is left of the original document ({remaining}) after the \
         adjustments already issued.",
    )
    .with_param("remaining", remaining)
}

/// Trạng thái của chứng từ điều chỉnh đã phát hành (tính vào phần còn lại của gốc). `rejected` vẫn tính: nó được sửa
/// rồi gửi lại cùng số mà không qua kiểm trần lần nữa.
const EFFECTIVE: [&str; 5] = ["issued", "submitting", "accepted", "adjusted", "rejected"];

/// Điều chỉnh giảm tổng `total` (đơn vị nhỏ nhất) của chứng từ gốc `original` không vượt phần còn lại: tổng gốc +
/// các điều chỉnh tăng − các điều chỉnh giảm đã có hiệu lực, đọc trong `transaction` (gốc đã khoá khi phát hành). Một
/// hoá đơn điều chỉnh được nhiều lần (vd mỗi lần trả hàng một điều chỉnh), nên phải có trần cộng dồn: không thì doanh
/// thu, GTGT đầu ra, công nợ âm. Điều chỉnh tăng không có trần. `adjustment`: chính chứng từ điều chỉnh đang xét
/// (lúc phát hành nó đã mang trạng thái `issued` trong cùng transaction) — không tính nó hai lần. Mỗi điều chỉnh giảm
/// làm tròn thuế riêng (trả hàng từng phần), nên trần nới một đơn vị nhỏ nhất cho mỗi điều chỉnh giảm.
pub(crate) async fn check_decrease_within(
    transaction: &TenantTx,
    original: &document::Model,
    adjustment: Option<Uuid>,
    direction: &str,
    total: i64,
) -> Result<(), Error> {
    if direction != "decrease" {
        return Ok(());
    }
    let mut done = transaction
        .find::<document::Model>()
        .filter(document::Model::RELATED_DOCUMENT_ID.eq(Some(original.id)))
        .filter(document::Model::RELATION.eq(Some("adjustment".to_owned())))
        .filter(document::Model::STATUS.is_in(EFFECTIVE.map(str::to_owned)));
    if let Some(id) = adjustment {
        done = done.filter(document::Model::ID.ne(id));
    }
    let done: Vec<(String, i64)> =
        done.select((document::Model::DIRECTION, document::Model::TOTAL_MINOR)).all().await?;
    let remaining = done.iter().fold(original.total_minor, |left, (way, amount)| {
        if way == "decrease" { left.saturating_sub(*amount) } else { left.saturating_add(*amount) }
    });
    let decreases = done.iter().filter(|(way, _)| way == "decrease").count();
    let tolerance = i64::try_from(decreases).unwrap_or(i64::MAX).saturating_add(1);
    if total > remaining.saturating_add(tolerance) {
        let currency = Currency::parse(&original.currency)?;
        return Err(adjustment_exceeds_original(Money::new(remaining.max(0), currency)));
    }
    Ok(())
}

/// Chứng từ gốc `original` còn nhận chứng từ sửa sai loại `relation` (`adjustment` / `replacement`) không, đọc trong
/// `transaction`:
///
/// - `accepted`: được.
/// - `issued`: chỉ khi dãy số không gửi qua nhà cung cấp hoá đơn điện tử (chứng từ nội bộ — `issued` là trạng thái
///   cuối). Dãy có nhà cung cấp thì `issued` / `submitting` là đang chờ gửi / chờ kết quả: đánh dấu gốc `adjusted` /
///   `replaced` lúc đó làm job gửi bỏ qua gốc — gốc không bao giờ tới cơ quan thuế, hay không bao giờ có mã của cơ
///   quan thuế. Lỗi tạm `invoices.correction_pending` (khác `invoices.not_correctable`, vốn là vĩnh viễn): bên gọi
///   thử lại sau.
/// - `adjusted`: chỉ điều chỉnh tiếp (một hoá đơn điều chỉnh được nhiều lần — vd hai lần trả hàng của một đơn); hoá
///   đơn đã điều chỉnh không thay thế.
pub(crate) async fn check_correctable(
    transaction: &TenantTx,
    original: &document::Model,
    relation: &str,
) -> Result<(), Error> {
    let allowed = match original.status.as_str() {
        "accepted" => true,
        "adjusted" => relation == "adjustment",
        "issued" => match original.series_id {
            Some(id) => transaction
                .find::<series::Model>()
                .filter(series::Model::ID.eq(id))
                .one()
                .await?
                .is_none_or(|found| found.einvoice_provider.is_none()),
            None => true,
        },
        "submitting" => return Err(correction_pending(&original.status)),
        _ => false,
    };
    match (allowed, original.status.as_str()) {
        (true, _) => Ok(()),
        // Dãy có nhà cung cấp, chưa gửi: lỗi tạm như `submitting`.
        (false, "issued") => Err(correction_pending(&original.status)),
        (false, status) => Err(not_correctable(status)),
    }
}

impl InvoicesService {
    // ---- Huỷ, điều chỉnh, thay thế ---------------------------------------------------------------

    /// Huỷ chứng từ đã phát hành (`dyn Invoices`).
    pub(crate) async fn cancel(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        reason: String,
    ) -> Result<Document, Error> {
        let reason = reason.trim().to_owned();
        if !(1..=500).contains(&reason.chars().count()) {
            return Err(Error::validation(vec![FieldError::new(
                "reason",
                "length",
                "must be 1 to 500 characters long",
            )]));
        }
        let db = tenant.db();
        let row = db
            .read()
            .find::<document::Model>()
            .filter(document::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(document_not_found)?;
        match row.status.as_str() {
            "cancelled" => {
                // Lần trước đã ghi `cancelled` nhưng đảo bút toán (sau commit) có thể đã hỏng (lỗi tạm, kỳ sổ đã
                // khoá…): gọi lại mỗi lần — `ledger` trả lại theo `reference`, `already_reversed` là xong.
                self.reverse_posting(tenant, id, &format!("invoices:{id}:cancelled")).await?;
                return describe(&db.read(), row).await;
            }
            "issued" | "submitting" | "accepted" | "rejected" => {}
            _ => {
                return Err(Error::conflict(
                    "invoices.not_cancellable",
                    "A document in status `{status}` cannot be cancelled.",
                )
                .with_param("status", row.status));
            }
        }
        // Hoá đơn điện tử đã (hay sắp) gửi cơ quan thuế: luật của vùng thuế có thể cấm huỷ — Việt Nam từ
        // 01/6/2025 (NĐ 70/2025), từ 01/7/2026 TT 91/2026 Điều 10, chỉ điều chỉnh hay thay thế (LG-9). Bị cơ quan thuế từ chối thì chưa có hoá đơn
        // hợp lệ nào, huỷ ở đây không cần báo nhà cung cấp.
        let provider = match row.series_id {
            Some(series_id) => db
                .read()
                .find::<series::Model>()
                .filter(series::Model::ID.eq(series_id))
                .one()
                .await?
                .and_then(|found| found.einvoice_provider),
            None => None,
        };
        if let Some(name) = provider.filter(|_| row.status != "rejected") {
            let seller = OrgId::from_uuid(row.on_behalf_of_org_id.unwrap_or(row.org_id));
            // Luật áp ở thời điểm huỷ (chặt hơn: hoá đơn lập trước mốc vẫn không huỷ được sau mốc) — ngày
            // thuế của lúc này, theo múi giờ vùng thuế (TT 91/2026 Điều 24 khoản 2: hoá đơn lập theo NĐ 123 / 70
            // cũng chỉ điều chỉnh hay thay thế — do AI rà 03/12/2026).
            let on = self.tax.tax_date(tenant, seller, Timestamp::now()).await?;
            if let Some(basis) = self.tax.einvoice_cancel_forbidden(tenant, seller, on).await? {
                return Err(einvoice_not_cancellable(basis));
            }
            // Ngoài transaction: báo nhà cung cấp.
            if let Some(provider_ref) = &row.provider_ref {
                self.provider(&name)?
                    .cancel(tenant.id(), &EInvoiceCancel::new(provider_ref.clone(), reason.clone()))
                    .await
                    // Nhà cung cấp không có lệnh huỷ (SePay eInvoice): thường gặp khi người bán chưa có hồ sơ thuế
                    // nên quy tắc cấm huỷ của vùng thuế chưa áp — báo rõ đường điều chỉnh / thay thế (kiểm độc
                    // lập #575, N2) thay vì `einvoice.not_supported` khó hiểu.
                    .map_err(|error| provider_cancel_error(error, &name))?;
            }
        }
        let (outbox, seen) = (&self.outbox, &row.status);
        let saved = db
            .write_with_retry(move || async move {
                let transaction = db.begin_write().await?;
                let row = lock_document(&transaction, id).await?;
                if row.status == "cancelled" {
                    return Ok(row);
                }
                // Trạng thái đã đổi từ lúc kiểm (vd `rejected` vừa được gửi lại): quyết định ở trên không còn
                // đúng — từ chối, người gọi thử lại.
                if &row.status != seen {
                    return Err(Error::conflict(
                        "invoices.not_cancellable",
                        "A document in status `{status}` cannot be cancelled.",
                    )
                    .with_param("status", row.status));
                }
                let saved = saved_one(
                    transaction
                        .update::<document::Model>()
                        .set(document::Model::STATUS, "cancelled".to_owned())
                        .set(document::Model::UPDATED_AT, now())
                        .filter(document::Model::ID.eq(id))
                        .returning()
                        .await?,
                )?;
                let event = events::DocumentCancelled {
                    document_id: id,
                    org_id: saved.org_id,
                    source_module: saved.source_module.clone(),
                    source_id: saved.source_id.clone(),
                };
                outbox
                    .record(
                        &transaction,
                        tenant,
                        actor,
                        Some(format!("invoices.document:{id}")),
                        &event,
                    )
                    .await?;
                transaction.commit().await?;
                Ok(saved)
            })
            .await?;
        self.reverse_posting(tenant, id, &format!("invoices:{id}:cancelled")).await?;
        describe_fresh(tenant, saved).await
    }

    /// Huỷ qua REST / MCP: cần `invoices.correct`.
    pub(crate) async fn cancel_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reason: String,
    ) -> Result<Document, Error> {
        self.document_for(tenant, principal, &CORRECT, id).await?;
        self.cancel(tenant, Actor::from(principal), id, reason).await
    }

    /// Lập nháp điều chỉnh (`relation = adjustment`, `direction` tăng / giảm) hay thay thế chứng từ
    /// đã phát hành `id`. Phát hành nháp đó mới đổi chứng từ gốc.
    pub(crate) async fn correct(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        correction: Correction,
    ) -> Result<Submitted<Document>, Error> {
        let original = self.document_for(tenant, principal, &CORRECT, id).await?;
        self.correct_document(tenant, Actor::from(principal), original, correction).await
    }

    /// Lập nháp sửa sai của chứng từ `original` (đã kiểm quyền ở bên gọi): REST qua [`correct`],
    /// module khác qua `dyn Invoices::adjust`. Nháp kế thừa cờ `booked_by_source` của chứng từ gốc.
    pub(crate) async fn correct_document(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        original: document::Model,
        correction: Correction,
    ) -> Result<Submitted<Document>, Error> {
        let Correction { relation, direction, buyer, lines, reference } = correction;
        // Trạng thái của chứng từ gốc được kiểm trong transaction tạo nháp, SAU bước replay (`create_inner`):
        // gọi lại sau khi điều chỉnh đã phát hành (gốc thành `adjusted`) trả lại đúng điều chỉnh đó.
        let direction = direction.unwrap_or_else(|| "increase".to_owned());
        if relation == "adjustment" && !["increase", "decrease"].contains(&direction.as_str()) {
            return Err(Error::validation(vec![FieldError::new(
                "direction",
                "invalid",
                "must be `increase` or `decrease`",
            )]));
        }
        let buyer =
            buyer.unwrap_or_else(|| serde_json::from_str(&original.buyer).unwrap_or_default());
        let mut draft = NewDocument::new(
            OrgId::from_uuid(original.org_id),
            original.kind.clone(),
            Currency::parse(&original.currency)?,
            buyer,
            lines,
            "invoices",
            reference,
        )
        .source_id(original.id.to_string());
        draft.on_behalf_of = original.on_behalf_of_org_id.map(OrgId::from_uuid);
        // Giữ dãy số của chứng từ gốc; lúc phát hành, dãy khác năm lập thì tự chọn dãy của năm lập.
        draft.series = original.series_id;
        draft.prices_include_tax = original.prices_include_tax;
        draft.booked_by_source = original.booked_by_source;
        let direction = if relation == "replacement" { "increase".to_owned() } else { direction };
        self.create_inner(tenant, actor, draft, Some((original.id, relation, direction))).await
    }
}

/// Chứng từ sửa sai cần lập.
pub(crate) struct Correction {
    /// `adjustment` hay `replacement`.
    pub relation: &'static str,
    /// Chứng từ điều chỉnh: `increase` hay `decrease`.
    pub direction: Option<String>,
    pub buyer: Option<Buyer>,
    pub lines: Vec<NewDocumentLine>,
    pub reference: String,
}

/// Hoá đơn điện tử đã gửi cơ quan thuế mà luật của vùng thuế không cho huỷ (LG-9).
fn einvoice_not_cancellable(legal_basis: String) -> Error {
    Error::conflict(
        "invoices.einvoice_not_cancellable",
        "This e-invoice was sent (or is being sent) to the tax authority and the law of the seller's tax jurisdiction does not \
         allow cancelling it ({legal_basis}). Issue an adjustment instead (`POST .../documents/<id>/adjust`, \
         `direction` `decrease` to cancel the whole amount) or a replacement (`POST .../documents/<id>/replace`).",
    )
    .with_param("legal_basis", legal_basis)
}

/// Lỗi của `cancel` ở nhà cung cấp `provider`: không hỗ trợ huỷ → [`einvoice_cancel_unsupported`], còn lại giữ nguyên.
pub(crate) fn provider_cancel_error(error: Error, provider: &str) -> Error {
    if error.code() == "einvoice.not_supported" {
        einvoice_cancel_unsupported(provider)
    } else {
        error
    }
}

/// Nhà cung cấp hoá đơn điện tử không huỷ được hoá đơn đã gửi.
fn einvoice_cancel_unsupported(provider: &str) -> Error {
    Error::conflict(
        "invoices.einvoice_cancel_unsupported",
        "The e-invoice provider `{provider}` cannot cancel an invoice it has sent. Issue an adjustment instead \
         (`POST .../documents/<id>/adjust`, `direction` `decrease` to cancel the whole amount) or a replacement \
         (`POST .../documents/<id>/replace`), and give the seller a tax profile (`PUT /api/v1/tax/profiles/<org>`) \
         so the rules of its tax jurisdiction apply.",
    )
    .with_param("provider", provider)
}
