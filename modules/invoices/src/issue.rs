//! Phát hành chứng từ, gửi hoá đơn điện tử, ghi sổ, huỷ, điều chỉnh, thay thế.
//!
//! Phát hành trong một transaction: khoá dòng chứng từ (đã phát hành thì trả nguyên — gọi lại không
//! cấp số mới), kiểm ký hiệu và uỷ nhiệm, cấp số bằng `numbering::next` (rollback thì số không bị
//! tiêu → không nhảy số), đặt hạn lưu, event, xếp job gửi hoá đơn điện tử. Gọi nhà cung cấp trong job
//! (ngoài transaction). Ghi sổ sau khi commit, theo `reference` ổn định (gọi lại không ghi trùng).
//!
//! Bị từ chối: sửa người mua rồi phát hành lại → gửi lại **cùng số**. Đã chấp nhận: chỉ sửa bằng chứng
//! từ điều chỉnh / thay thế, hay huỷ (NĐ 123/2020 Điều 19 sửa bởi NĐ 70/2025; từ 01/7/2026 TT 91/2026/TT-BTC
//! Điều 10 — do AI rà 03/12/2026).

use autoxide_kernel::time::{Date, Timestamp};
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::unstable::einvoice::{
    EInvoice, EInvoiceCancel, EInvoiceFormat, EInvoiceKind, EInvoiceLine, EInvoiceStatus,
    EInvoiceTaxTotal, Party, RelatedInvoice, Relation,
};
use autoxide_kernel::unstable::numbering;
use autoxide_kernel::unstable::reference::Submitted;
use autoxide_ledger::api::{AccountKey, LineAccount, NewEntry, NewLine, NewReversal};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Buyer, Document, NewDocument, NewDocumentLine, is_sales_kind};
use crate::documents::{lock_document, saved_one};
use crate::entity::{document, line, series};
use crate::events;
use crate::permissions::{CORRECT, ISSUE, READ};
use crate::service::{
    InvoicesService, describe, describe_fresh, document_not_found, fresh, mandate_missing, money,
    no_active_series, now, retention_until, series_inactive, series_not_found,
};

pub(crate) const SUBMIT_EINVOICE: &str = "invoices.submit_einvoice";
pub(crate) const POLL_EINVOICES: &str = "invoices.poll_einvoice_status";

/// Job gửi một hoá đơn điện tử.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct SubmitEInvoice {
    pub document_id: Uuid,
}

impl Job for SubmitEInvoice {
    const KIND: &'static str = SUBMIT_EINVOICE;
}

fn einvoice_kind(kind: &str) -> Option<EInvoiceKind> {
    match kind {
        "vat_invoice" => Some(EInvoiceKind::Vat),
        "sales_invoice" | "retail_receipt" => Some(EInvoiceKind::Sales),
        "cash_register_invoice" => Some(EInvoiceKind::CashRegister),
        "withholding_certificate" => Some(EInvoiceKind::WithholdingCertificate),
        _ => None,
    }
}

/// Một dòng địa chỉ từ JSON `Address` của hồ sơ thuế.
fn address_line(address: &Value) -> Option<String> {
    let parts: Vec<&str> = ["line", "commune_name", "province_name"]
        .iter()
        .filter_map(|key| address[key].as_str())
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn document_payload(
    row: &document::Model,
    symbol: Option<&str>,
) -> Result<events::DocumentIssued, Error> {
    Ok(events::DocumentIssued {
        document_id: row.id,
        org_id: row.org_id,
        kind: row.kind.clone(),
        symbol: symbol.map(str::to_owned),
        number: row.number,
        total: money(row.total_minor, &row.currency)?,
        source_module: row.source_module.clone(),
        source_id: row.source_id.clone(),
    })
}

/// Ảnh chụp tỉ giá của một chứng từ ngoại tệ.
pub(crate) struct FxSnapshot {
    pub rate: autoxide_kernel::unstable::decimal::Decimal,
    pub rate_id: Uuid,
    /// Tổng tiền của chứng từ quy ra tiền của sổ.
    pub base_total: Money,
}

/// Trạng thái của chứng từ còn thay thế / điều chỉnh được.
pub(crate) const CORRECTABLE: [&str; 3] = ["issued", "submitting", "accepted"];

pub(crate) fn not_correctable(status: &str) -> Error {
    Error::conflict(
        "invoices.not_correctable",
        "Only an issued document can be adjusted or replaced (this one is `{status}`).",
    )
    .with_param("status", status)
}

fn rate_missing(base: Currency, quote: Currency, on: Date) -> Error {
    Error::new(
        autoxide_kernel::error::ErrorKind::Validation,
        "invoices.rate_missing",
        "There is no {base}/{quote} exchange rate for {date}. Record the rate before issuing.",
    )
    .with_param("base", base.code())
    .with_param("quote", quote.code())
    .with_param("date", on.format("%Y-%m-%d").to_string())
}

impl InvoicesService {
    /// Tỉ giá cho chứng từ `row` lập ngày `on` khi tiền của chứng từ khác tiền của sổ người bán
    /// (Luật Kế toán 88/2015 Điều 11: ngoại tệ quy đổi ra đồng Việt Nam). Không có tỉ giá →
    /// `invoices.rate_missing`.
    async fn fx_snapshot(
        &self,
        tenant: &TenantContext,
        row: &document::Model,
        seller: OrgId,
        on: Date,
    ) -> Result<Option<FxSnapshot>, Error> {
        let currency = Currency::parse(&row.currency)?;
        let base = self.ledger.book_currency(tenant, seller).await?;
        if base == currency {
            return Ok(None);
        }
        let Some(found) = self.ledger.exchange_rate(tenant, currency, base, on).await? else {
            return Err(rate_missing(currency, base, on));
        };
        let rate = found.rate.0;
        let base_total = Money::new(row.total_minor, currency).convert(
            rate,
            base,
            autoxide_kernel::unstable::decimal::Rounding::HalfUp,
        )?;
        Ok(Some(FxSnapshot { rate, rate_id: found.id, base_total }))
    }

    /// Ảnh chụp người bán (hồ sơ thuế gần nhất trên cây).
    async fn seller_snapshot(&self, tenant: &TenantContext, seller: OrgId) -> Result<Value, Error> {
        Ok(match self.tax.profile(tenant, seller).await? {
            Some(profile) => json!({
                "org_id": seller.as_uuid(), "legal_name": profile.legal_name,
                "tax_code": profile.tax_code, "regime": profile.regime,
                "address": profile.address.as_ref().and_then(address_line),
            }),
            None => json!({"org_id": seller.as_uuid()}),
        })
    }

    /// Phát hành chứng từ `id` (`dyn Invoices`). Đã phát hành → trả nguyên; bị từ chối → gửi lại
    /// cùng số.
    pub(crate) async fn issue(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<Document, Error> {
        self.issue_inner(tenant, actor, id, None).await
    }

    /// Phát hành qua REST / MCP: cần `invoices.issue` ở nút lập.
    pub(crate) async fn issue_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Document, Error> {
        self.document_for(tenant, principal, &ISSUE, id).await?;
        self.issue_inner(tenant, Actor::from(principal), id, Some(principal)).await
    }

    /// Tính lại thuế của nháp `row` theo ngày lập `on` khi ảnh chụp thuế của nó mang ngày thuế khác
    /// (`tax_point`); `None`: không cần (cùng ngày, hay chứng từ không tính thuế).
    async fn recompute_for(
        &self,
        tenant: &TenantContext,
        row: &document::Model,
        seller: OrgId,
        on: Date,
    ) -> Result<Option<crate::documents::Computed>, Error> {
        let snapshot: Value = serde_json::from_str(&row.tax_snapshot).unwrap_or_default();
        let Some(tax_point) = snapshot["tax_point"].as_str() else { return Ok(None) };
        if *tax_point == *on.format("%Y-%m-%d").to_string() {
            return Ok(None);
        }
        let lines = self.stored_lines(tenant, row.id).await?;
        let buyer: crate::api::Buyer = serde_json::from_str(&row.buyer).unwrap_or_default();
        let spec = crate::documents::Spec {
            seller,
            kind: &row.kind,
            prices_include_tax: row.prices_include_tax,
            currency: Currency::parse(&row.currency)?,
            buyer: &buyer,
            on,
            lines: &lines,
        };
        Ok(Some(self.compute(tenant, &spec).await?))
    }

    async fn issue_inner(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        guard: Option<&Principal>,
    ) -> Result<Document, Error> {
        let db = tenant.db();
        // Bản commit mới nhất (`fresh`), không qua read replica: `version_seen` lấy từ đây, replica trễ sẽ cho
        // `draft_changed` giả ngay sau một PATCH (hay sau `adjust` / `create_document` của job).
        let current =
            fresh(tenant, document::Model::ID.eq(id)).await?.ok_or_else(document_not_found)?;
        let seller_org = OrgId::from_uuid(current.on_behalf_of_org_id.unwrap_or(current.org_id));
        // Ngoài transaction: ảnh chụp người bán (đọc database điều khiển qua `TaxEngine`).
        let seller = if current.status == "draft" {
            self.seller_snapshot(tenant, seller_org).await?
        } else {
            Value::Null
        };
        // Ngày lập theo múi giờ của vùng thuế người bán (giờ Việt Nam), không theo UTC (LG-2).
        let today = self.tax.tax_date(tenant, seller_org, Timestamp::now()).await?;
        // Nháp tính thuế theo ngày tạo hay sửa cuối; lập vào ngày khác (vd tạo 31/12/2026, lập 02/01/2027)
        // thì tính lại theo ngày lập — thuế suất là của ngày lập, không của ngày tạo nháp. Ngoài transaction:
        // `TaxEngine` đọc database điều khiển.
        let mut current = current;
        let recomputed = if current.status == "draft" {
            // Điều chỉnh / thay thế: thuế theo ngày của chứng từ gốc, không theo ngày lập. Bản commit mới nhất như
            // `current`: replica trễ chưa có gốc vừa lập thì điều chỉnh sẽ tính theo thuế suất hôm nay.
            let original = match current.related_document_id {
                Some(original) => fresh(tenant, document::Model::ID.eq(original))
                    .await?
                    .and_then(|row| row.issue_date),
                None => None,
            };
            let on = original.or(current.issue_date).unwrap_or(today);
            self.recompute_for(tenant, &current, seller_org, on).await?
        } else {
            None
        };
        if let Some(computed) = &recomputed {
            current.total_minor = computed.total.minor();
        }
        // Chứng từ ngoại tệ: chụp tỉ giá ngày lập (đọc `ledger` NGOÀI transaction ghi).
        let fx = if current.status == "draft" {
            self.fx_snapshot(tenant, &current, seller_org, current.issue_date.unwrap_or(today))
                .await?
        } else {
            None
        };
        // Phiên bản của nháp lúc tính lại (như `If-Match`): ảnh chụp thuế không chứa số tiền nên không đủ.
        let version_seen = current.updated_at;
        let (outbox, jobs, seller, fx, recomputed) =
            (&self.outbox, &self.jobs, &seller, &fx, &recomputed);
        let issued = db
            .write_with_retry(move || async move {
                let transaction = db.begin_write().await?;
                let row = lock_document(&transaction, id).await?;
                // Nháp bị sửa sau khi đọc (thuế tính lại, tỉ giá chụp, ngày lập — mọi thứ quyết ngoài transaction
                // theo bản đọc): kết quả không còn khớp nháp đang lưu. Kiểm ngay sau khi khoá, trước khi cấp số.
                if row.status == "draft" && row.updated_at != version_seen {
                    return Err(draft_changed());
                }
                if let Some(principal) = guard {
                    let target = OrgTarget::new(OrgId::from_uuid(row.org_id), None);
                    principal.require_write_at(&transaction, &ISSUE, target).await?;
                }
                match row.status.as_str() {
                    "draft" => {}
                    "rejected" => {
                        // Gửi lại cùng số.
                        let saved = saved_one(
                            transaction
                                .update::<document::Model>()
                                .set(document::Model::STATUS, "issued".to_owned())
                                .set(document::Model::REJECTION_REASON, None)
                                .set(document::Model::UPDATED_AT, now())
                                .filter(document::Model::ID.eq(id))
                                .returning()
                                .await?,
                        )?;
                        jobs.enqueue(
                            &transaction,
                            tenant,
                            &SubmitEInvoice { document_id: id },
                            EnqueueOptions::default().unique_key(format!("{id}:{}", saved.updated_at.as_unix_micros())),
                        )
                        .await?;
                        transaction.commit().await?;
                        return Ok(saved);
                    }
                    _ => return Ok(row),
                }
                let issue_date = row.issue_date.unwrap_or(today);
                let pinned = match row.series_id {
                    Some(series_id) => Some(
                        transaction
                            .find::<series::Model>()
                            .filter(series::Model::ID.eq(series_id))
                            .one()
                            .await?
                            .ok_or_else(series_not_found)?,
                    ),
                    None => None,
                };
                // Điều chỉnh / thay thế mang dãy số của gốc: gốc năm trước thì dãy đó khác năm lập — chọn dãy
                // đang hoạt động cùng nút, loại, năm lập như chứng từ không ghim dãy (kiểm độc lập #575).
                let pinned = pinned.filter(|found| {
                    row.related_document_id.is_none() || found.year == i32::from(issue_date.year())
                });
                let symbol_row = match pinned {
                    Some(found) => found,
                    None => {
                        let found = transaction
                            .find::<series::Model>()
                            .filter(series::Model::ORG_ID.eq(row.org_id))
                            .filter(series::Model::KIND.eq(row.kind.clone()))
                            .filter(series::Model::YEAR.eq(i32::from(issue_date.year())))
                            .filter(series::Model::STATUS.eq("active".to_owned()))
                            .limit(2)
                            .all()
                            .await?;
                        match found.as_slice() {
                            [only] => only.clone(),
                            [] => return Err(no_active_series(issue_date.year())),
                            _ => {
                                return Err(Error::validation(vec![FieldError::new(
                                    "series_id",
                                    "required",
                                    "is required: the unit has several series for this kind and year",
                                )]));
                            }
                        }
                    }
                };
                if symbol_row.status != "active" {
                    return Err(series_inactive(&symbol_row.symbol));
                }
                if symbol_row.org_id != row.org_id
                    || symbol_row.kind != row.kind
                    || symbol_row.year != i32::from(issue_date.year())
                {
                    return Err(Error::validation(vec![FieldError::new(
                        "series_id",
                        "mismatch",
                        "must be a series of the same unit, kind and year as the document",
                    )]));
                }
                if let Some(principal_org) = row.on_behalf_of_org_id
                    && !Self::has_mandate(&transaction, principal_org, row.org_id, &row.kind, issue_date).await?
                {
                    return Err(mandate_missing());
                }
                let number = numbering::next(&transaction, tenant.id(), &format!("invoices:{}", symbol_row.id)).await?;
                let at = now();
                // Chỉ ghi các cột đổi (như các `Set` của `ActiveModel` trước đây).
                let mut update = transaction.update::<document::Model>();
                if let Some(computed) = recomputed {
                    update = update
                        .set(document::Model::SUBTOTAL_MINOR, computed.subtotal.minor())
                        .set(document::Model::TAX_MINOR, computed.tax.minor())
                        .set(document::Model::TOTAL_MINOR, computed.total.minor())
                        .set(document::Model::TAX_SNAPSHOT, computed.snapshot.to_string());
                    Self::write_lines(&transaction, tenant, id, computed).await?;
                }
                update = update
                    .set(document::Model::SERIES_ID, Some(symbol_row.id))
                    .set(document::Model::NUMBER, Some(number))
                    .set(document::Model::STATUS, "issued".to_owned())
                    .set(document::Model::ISSUE_DATE, Some(issue_date))
                    .set(document::Model::RETENTION_UNTIL, Some(retention_until(issue_date)))
                    .set(document::Model::SELLER, seller.to_string());
                if let Some(fx) = fx {
                    // Quy đổi từ đúng tổng sẽ lưu (tính lại, hay tổng đang khoá), không từ tổng đọc ngoài
                    // transaction — một lần sửa nháp xen giữa không làm sai tổng quy đổi.
                    let total = recomputed.as_ref().map_or(row.total_minor, |computed| computed.total.minor());
                    let base_total = Money::new(total, Currency::parse(&row.currency)?).convert(
                        fx.rate,
                        fx.base_total.currency(),
                        autoxide_kernel::unstable::decimal::Rounding::HalfUp,
                    )?;
                    update = update
                        .set(document::Model::EXCHANGE_RATE, Some(autoxide_kernel::unstable::decimal::to_column(fx.rate)))
                        .set(document::Model::EXCHANGE_RATE_ID, Some(fx.rate_id))
                        .set(document::Model::BASE_CURRENCY, Some(base_total.currency().code().to_owned()))
                        .set(document::Model::BASE_TOTAL_MINOR, Some(base_total.minor()));
                }
                let saved = saved_one(
                    update
                        .set(document::Model::ISSUED_BY, actor.user_id)
                        .set(document::Model::ISSUED_AT, Some(at))
                        .set(document::Model::UPDATED_AT, at)
                        .filter(document::Model::ID.eq(id))
                        .returning()
                        .await?,
                )?;
                // Chứng từ sửa sai: đánh dấu chứng từ gốc.
                if let (Some(original), Some(relation)) = (saved.related_document_id, saved.relation.as_deref()) {
                    let status = if relation == "replacement" { "replaced" } else { "adjusted" };
                    // Chỉ đánh dấu khi gốc còn sửa được: hai nháp thay thế cùng một chứng
                    // từ, hay thay thế đua với huỷ, thì bên sau thấy gốc đã `replaced` /
                    // `cancelled` và không phát hành — không thì doanh thu bị ghi hai lần. Câu
                    // `UPDATE` có điều kiện khoá dòng gốc trên Postgres: bên sau chờ bên trước
                    // commit rồi xét lại điều kiện.
                    let corrected = transaction
                        .update::<document::Model>()
                        .set(document::Model::STATUS, status.to_owned())
                        .set(document::Model::UPDATED_AT, at)
                        .filter(document::Model::ID.eq(original))
                        .filter(document::Model::STATUS.is_in(CORRECTABLE.map(str::to_owned)))
                        .exec()
                        .await?;
                    if corrected == 0 {
                        let now_status = transaction
                            .find::<document::Model>()
                            .filter(document::Model::ID.eq(original))
                            .one()
                            .await?
                            .map(|row| row.status)
                            .unwrap_or_default();
                        return Err(not_correctable(&now_status));
                    }
                    let event = events::DocumentCorrected {
                        document_id: original,
                        org_id: saved.org_id,
                        relation: relation.to_owned(),
                        by_document_id: saved.id,
                    };
                    outbox.record(&transaction, tenant, actor, Some(format!("invoices.document:{original}")), &event).await?;
                }
                let event = document_payload(&saved, Some(&symbol_row.symbol))?;
                outbox.record(&transaction, tenant, actor, Some(format!("invoices.document:{id}")), &event).await?;
                if symbol_row.einvoice_provider.is_some() {
                    jobs.enqueue(
                        &transaction,
                        tenant,
                        &SubmitEInvoice { document_id: id },
                        EnqueueOptions::default().unique_key(id.to_string()),
                    )
                    .await?;
                }
                transaction.commit().await?;
                Ok(saved)
            })
            .await?;
        self.post_issue(tenant, &issued).await?;
        describe_fresh(tenant, issued).await
    }

    /// Ghi sổ cho chứng từ bán hàng đã phát hành (gọi lại không ghi trùng). Chứng từ thay thế đảo
    /// bút toán của chứng từ gốc trước.
    async fn post_issue(&self, tenant: &TenantContext, row: &document::Model) -> Result<(), Error> {
        if row.relation.as_deref() == Some("replacement")
            && let Some(original) = row.related_document_id
        {
            self.reverse_posting(tenant, original, &format!("invoices:{original}:replaced"))
                .await?;
        }
        if let Some(entry) = issue_entry(row)? {
            self.ledger.post(tenant, Actor::system(), entry).await?;
        }
        Ok(())
    }

    /// Đảo bút toán phát hành của chứng từ `original` (huỷ, thay thế).
    async fn reverse_posting(
        &self,
        tenant: &TenantContext,
        original: Uuid,
        reference: &str,
    ) -> Result<(), Error> {
        let found = tenant
            .db()
            .read()
            .find::<document::Model>()
            .filter(document::Model::ID.eq(original))
            .one()
            .await?
            .ok_or_else(document_not_found)?;
        // Cùng `reference` + cùng nội dung → `dyn Ledger::post` trả lại bút toán đã ghi (không ghi
        // thêm): lấy ID bút toán gốc mà không đọc bảng của `ledger`.
        let Some(entry) = issue_entry(&found)? else { return Ok(()) };
        let posted = self.ledger.post(tenant, Actor::system(), entry).await?;
        let entry = match posted {
            Submitted::Created(entry) | Submitted::Replayed(entry) => entry.id,
        };
        match self
            .ledger
            .reverse(tenant, Actor::system(), entry, NewReversal::new("invoices", reference))
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if error.code() == "ledger.already_reversed" => Ok(()),
            Err(error) => Err(error),
        }
    }

    // ---- Hoá đơn điện tử ------------------------------------------------------------------------

    /// Dựng hoá đơn điện tử từ chứng từ đã phát hành.
    async fn einvoice_of(
        &self,
        tenant: &TenantContext,
        row: &document::Model,
        symbol: &str,
    ) -> Result<EInvoice, Error> {
        let Some(kind) = einvoice_kind(&row.kind) else {
            return Err(Error::internal("this document kind has no e-invoice"));
        };
        let read = tenant.db().read();
        let currency = Currency::parse(&row.currency)?;
        let seller: Value = serde_json::from_str(&row.seller).unwrap_or_default();
        let party = |value: &Value| {
            Party::new(value["legal_name"].as_str().unwrap_or_default())
                .tax_code(value["tax_code"].as_str().map(str::to_owned))
                .address(value["address"].as_str().map(str::to_owned))
        };
        let buyer: Buyer = serde_json::from_str(&row.buyer).unwrap_or_default();
        let buyer = Party::new(buyer.name.unwrap_or_default())
            .tax_code(buyer.tax_code)
            .address(buyer.address)
            .email(buyer.email);
        let lines =
            read.find::<line::Model>().filter(line::Model::DOCUMENT_ID.eq(row.id)).all().await?;
        let mut items = Vec::with_capacity(lines.len());
        let mut totals: Vec<EInvoiceTaxTotal> = Vec::new();
        for item in lines.iter().filter(|item| item.kind != "note") {
            let net = Money::new(item.net_minor, currency);
            let tax = Money::new(item.tax_minor, currency);
            // Đơn giá gửi đi là giá chưa thuế, kể cả khi dòng nhập giá gồm thuế (kiểm độc lập #733).
            let unit_price = crate::line_tax::invoiced_unit_price(
                Money::new(item.unit_price_minor, currency),
                autoxide_kernel::unstable::decimal::from_column(&item.quantity)?,
                Money::new(item.discount_minor, currency),
                net,
                Money::new(item.total_minor, currency),
                item.tax_inclusive.unwrap_or(row.prices_include_tax),
            )?;
            items.push(
                EInvoiceLine::new(
                    item.line_no,
                    &item.description,
                    &item.quantity,
                    unit_price,
                    net,
                    tax,
                )
                .unit(item.unit.clone())
                .rate_percent(item.rate_percent.clone())
                .not_declared(item.vat_not_declared),
            );
            // Tổng theo thuế suất: dòng "không kê khai" (KKKNT) tách khỏi dòng không chịu thuế (KCT) dù cả hai không có
            // thuế suất.
            match totals.iter_mut().find(|total| {
                total.rate_percent == item.rate_percent
                    && total.not_declared == item.vat_not_declared
            }) {
                Some(total) => {
                    total.net = total.net.checked_add(net)?;
                    total.tax = total.tax.checked_add(tax)?;
                }
                None => totals.push(
                    EInvoiceTaxTotal::new(item.rate_percent.clone(), net, tax)
                        .not_declared(item.vat_not_declared),
                ),
            }
        }
        let (seller_party, on_behalf_of) = match row.on_behalf_of_org_id {
            // Lập thay: bên lập là nút lập (sàn); người bán là bên uỷ nhiệm.
            Some(_) => {
                let agent = self.seller_snapshot(tenant, OrgId::from_uuid(row.org_id)).await?;
                (party(&agent), Some(party(&seller)))
            }
            None => (party(&seller), None),
        };
        let related = match (row.related_document_id, row.relation.as_deref()) {
            (Some(original), Some(relation)) => {
                let found = read
                    .find::<document::Model>()
                    .filter(document::Model::ID.eq(original))
                    .one()
                    .await?;
                match found {
                    Some(found) => {
                        let symbol = match found.series_id {
                            Some(id) => read
                                .find::<series::Model>()
                                .filter(series::Model::ID.eq(id))
                                .one()
                                .await?
                                .map(|row| row.symbol),
                            None => None,
                        };
                        let relation = if relation == "replacement" {
                            Relation::Replacement
                        } else {
                            Relation::Adjustment
                        };
                        Some(
                            RelatedInvoice::new(
                                relation,
                                symbol.unwrap_or_default(),
                                found.number.unwrap_or_default(),
                                found.issue_date.unwrap_or_default(),
                            )
                            .provider_ref(found.provider_ref),
                        )
                    }
                    None => None,
                }
            }
            _ => None,
        };
        Ok(EInvoice::new(
            row.id,
            kind,
            seller_party,
            buyer,
            row.issue_date.unwrap_or_default(),
            currency,
        )
        .series(symbol, row.number)
        .lines(items, totals)
        .on_behalf_of(on_behalf_of)
        .related(related))
    }

    /// Gửi hoá đơn điện tử của chứng từ `id` (job), rồi hỏi trạng thái ngay một lần.
    pub(crate) async fn submit_einvoice(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let Some(row) = fresh(tenant, document::Model::ID.eq(id)).await? else {
            return Ok(());
        };
        if row.status != "issued" {
            return Ok(());
        }
        let Some(found) = (match row.series_id {
            Some(series_id) => {
                tenant
                    .db()
                    .read()
                    .find::<series::Model>()
                    .filter(series::Model::ID.eq(series_id))
                    .one()
                    .await?
            }
            None => None,
        }) else {
            return Ok(());
        };
        let Some(name) = &found.einvoice_provider else { return Ok(()) };
        let provider = self.provider(name)?;
        let invoice = self.einvoice_of(tenant, &row, &found.symbol).await?;
        let answer = provider.issue(tenant.id(), &invoice).await?;
        // Câu `UPDATE` có điều kiện trạng thái, trong transaction ghi ngắn (trước đây chạy autocommit); gọi nhà
        // cung cấp ở trên, ngoài transaction.
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<document::Model>()
            .set(document::Model::STATUS, "submitting".to_owned())
            .set(document::Model::PROVIDER_REF, Some(answer.provider_ref.clone()))
            .set(document::Model::PROVIDER_NUMBER, answer.number)
            .set(document::Model::LOOKUP_CODE, answer.lookup_code.clone())
            .set(document::Model::AUTHORITY_CODE, answer.authority_code.clone())
            .set(document::Model::UPDATED_AT, now())
            .filter(document::Model::ID.eq(id))
            .filter(document::Model::STATUS.eq("issued".to_owned()))
            .exec()
            .await?;
        transaction.commit().await?;
        self.check_status(tenant, id).await
    }

    /// Hỏi nhà cung cấp ngay (REST, `invoices.issue`) thay vì chờ lịch hỏi định kỳ. Chứng từ không ở
    /// `submitting` thì trả nguyên — không có gì để hỏi.
    pub(crate) async fn refresh_manual(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Document, Error> {
        self.document_for(tenant, principal, &ISSUE, id).await?;
        self.check_status(tenant, id).await?;
        self.document_detail(tenant, principal, id).await
    }

    /// Hỏi nhà cung cấp trạng thái của chứng từ `submitting` `id`.
    pub(crate) async fn check_status(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let Some(row) = fresh(tenant, document::Model::ID.eq(id)).await? else {
            return Ok(());
        };
        let (Some(provider_ref), Some(series_id)) = (row.provider_ref.clone(), row.series_id)
        else {
            return Ok(());
        };
        if row.status != "submitting" {
            return Ok(());
        }
        let Some(found) = tenant
            .db()
            .read()
            .find::<series::Model>()
            .filter(series::Model::ID.eq(series_id))
            .one()
            .await?
        else {
            return Ok(());
        };
        let Some(name) = found.einvoice_provider else { return Ok(()) };
        let status = self.provider(&name)?.status(tenant.id(), &provider_ref).await?;
        let (next, authority, reason, number) = match status {
            EInvoiceStatus::Pending => return Ok(()),
            EInvoiceStatus::Accepted { authority_code, number } => {
                ("accepted", authority_code, None, number)
            }
            EInvoiceStatus::Rejected { reason } => ("rejected", None, Some(reason), None),
        };
        let outbox = &self.outbox;
        let (authority, reason) = (&authority, &reason);
        let db = tenant.db();
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let Some(row) = transaction
                .find::<document::Model>()
                .for_update()
                .filter(document::Model::ID.eq(id))
                .one()
                .await?
            else {
                return Ok(());
            };
            if row.status != "submitting" {
                return Ok(());
            }
            let mut update = transaction
                .update::<document::Model>()
                .set(document::Model::STATUS, next.to_owned());
            if authority.is_some() {
                update = update.set(document::Model::AUTHORITY_CODE, authority.clone());
            }
            // Số do nhà cung cấp cấp lúc chấp nhận (số hợp lệ về thuế) — giữ số đã có nếu nhà
            // cung cấp không trả.
            if number.is_some() {
                update = update.set(document::Model::PROVIDER_NUMBER, number);
            }
            saved_one(
                update
                    .set(document::Model::REJECTION_REASON, reason.clone())
                    .set(document::Model::UPDATED_AT, now())
                    .filter(document::Model::ID.eq(id))
                    .returning()
                    .await?,
            )?;
            let subject = Some(format!("invoices.document:{id}"));
            if next == "accepted" {
                let event = events::DocumentAccepted {
                    document_id: id,
                    org_id: row.org_id,
                    authority_code: authority.clone(),
                };
                outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
            } else {
                // Nhánh `rejected` luôn mang lý do (trạng thái `Rejected` của nhà cung cấp có `reason`).
                let event = events::DocumentRejected {
                    document_id: id,
                    org_id: row.org_id,
                    reason: reason
                        .clone()
                        .ok_or_else(|| Error::internal("rejected e-invoice without a reason"))?,
                };
                outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
            }
            transaction.commit().await?;
            Ok(())
        })
        .await
    }

    /// Lịch: hỏi trạng thái mọi chứng từ `submitting` trên database của `job`.
    pub(crate) async fn poll_einvoices(&self, job: &JobContext) -> Result<u64, Error> {
        let pending = job
            .all_tenants("poll e-invoices being submitted")
            .read()
            .find::<document::Model>()
            .filter(document::Model::STATUS.eq("submitting".to_owned()))
            .select((document::Model::TENANT_ID, document::Model::ID))
            .limit(200)
            .all()
            .await?;
        let mut checked = 0;
        for (tenant, id) in pending {
            let tenant = self.databases.tenant(TenantId::from_uuid(tenant.as_uuid())).await?;
            if let Err(error) = self.check_status(&tenant, id).await {
                tracing::warn!(document_id = %id, error = %error, "e-invoice status check failed");
            }
            checked += 1;
        }
        Ok(checked)
    }

    /// Tải hoá đơn điện tử (XML / PDF) từ nhà cung cấp.
    pub(crate) async fn download_einvoice(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        format: EInvoiceFormat,
    ) -> Result<bytes::Bytes, Error> {
        let row = self.document_for(tenant, principal, &READ, id).await?;
        let (Some(provider_ref), Some(series_id)) = (row.provider_ref, row.series_id) else {
            return Err(Error::conflict(
                "invoices.einvoice_not_ready",
                "The e-invoice is not sent yet (status `{status}`).",
            )
            .with_param("status", row.status));
        };
        let found = tenant
            .db()
            .read()
            .find::<series::Model>()
            .filter(series::Model::ID.eq(series_id))
            .one()
            .await?
            .ok_or_else(series_not_found)?;
        let name = found.einvoice_provider.unwrap_or_default();
        self.provider(&name)?.download(tenant.id(), &provider_ref, format).await
    }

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

/// Bút toán phát hành của chứng từ bán hàng `row`: Nợ `receivable.customer` / Có `revenue.sales`,
/// `tax.vat_output` (chứng từ điều chỉnh giảm thì ngược lại), vào sổ của người bán. `None`: chứng từ
/// không ghi sổ (không phải chứng từ bán hàng, chưa phát hành, tổng 0).
fn issue_entry(row: &document::Model) -> Result<Option<NewEntry>, Error> {
    // Bên lập (vd `orders`) đã tự ghi doanh thu theo nghiệp vụ của nó: chứng từ không ghi lần hai.
    if row.booked_by_source
        || !is_sales_kind(&row.kind)
        || row.number.is_none()
        || row.total_minor <= 0
    {
        return Ok(None);
    }
    let currency = Currency::parse(&row.currency)?;
    let (subtotal, tax, total) = (
        Money::new(row.subtotal_minor, currency),
        Money::new(row.tax_minor, currency),
        Money::new(row.total_minor, currency),
    );
    let book = OrgId::from_uuid(row.on_behalf_of_org_id.unwrap_or(row.org_id));
    let account = |purpose: &str| LineAccount::Key(AccountKey::new(book, purpose, currency));
    let decrease = row.direction == "decrease";
    let side = |debit: bool, account: LineAccount, amount: Money| {
        if debit != decrease {
            NewLine::debit(account, amount)
        } else {
            NewLine::credit(account, amount)
        }
    };
    let mut lines = vec![side(true, account("receivable.customer"), total)];
    if subtotal.is_positive() {
        lines.push(side(false, account("revenue.sales"), subtotal));
    }
    if tax.is_positive() {
        lines.push(side(false, account("tax.vat_output"), tax));
    }
    let mut entry = NewEntry::new(
        book,
        "invoices",
        "document",
        format!("invoices:{}:issued", row.id),
        "Sales document issued",
        lines,
    )
    .source_id(row.id.to_string());
    if let Some(day) = row.issue_date {
        entry = entry.on(day);
    }
    // Chứng từ ngoại tệ: bút toán quy đổi bằng đúng tỉ giá đã chụp trên chứng từ.
    if let Some(rate) = row.exchange_rate.as_deref() {
        entry = entry.exchange_rate(autoxide_kernel::unstable::decimal::from_column(rate)?);
    }
    Ok(Some(entry))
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

/// Job `invoices.submit_einvoice`.
pub(crate) struct SubmitJob(pub Arc<InvoicesService>);

#[autoxide_kernel::async_trait]
impl JobHandler for SubmitJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: SubmitEInvoice =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("invoices.submit_einvoice needs a tenant"))?;
        self.0.submit_einvoice(tenant, payload.document_id).await
    }
}

/// Lịch `invoices.poll_einvoice_status` (5 phút, mọi database).
pub(crate) struct PollJob(pub Arc<InvoicesService>);

#[autoxide_kernel::async_trait]
impl JobHandler for PollJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        self.0.poll_einvoices(job).await.map(|_| ())
    }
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

/// Nháp bị sửa trong lúc phát hành.
fn draft_changed() -> Error {
    Error::conflict(
        "invoices.draft_changed",
        "The draft changed while it was being issued; issue it again.",
    )
}
