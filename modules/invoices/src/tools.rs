//! Tool MCP của `invoices`: cùng service, cùng permission với REST.

use autoxide_kernel::time::Date;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::unstable::decimal::{DecimalString, Rounding};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::RenderFormat;
use crate::api::{Buyer, Document, NewDocument, NewDocumentLine};
use crate::documents::DocumentFilter;
use crate::permissions::{EXPORT, ISSUE, READ, WRITE};
use crate::service::InvoicesService;

/// Which documents.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DocumentsInput {
    /// Only documents written by this unit.
    org_id: Option<Uuid>,
    /// Only documents of this kind (e.g. `invoice`, `credit_note`).
    kind: Option<String>,
    /// Only documents with this status (e.g. `draft`, `issued`).
    status: Option<String>,
    /// Module of the record the document was made from, e.g. `orders`.
    source_module: Option<String>,
    /// Id of the record the document was made from.
    source_id: Option<String>,
    /// Maximum number of documents, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// Which document.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DocumentId {
    /// Id of the invoice document.
    document_id: Uuid,
}

// Trường phẳng (client MCP không đọc `$ref`): dòng khai inline, tiền là chữ thập phân theo đơn vị
// chính trong `currency` của chứng từ.
/// One line of a draft.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LineInput {
    /// What is sold or bought, as printed on the line.
    description: String,
    /// Decimal string, default `"1"`.
    quantity: Option<String>,
    /// Decimal string in the document currency, e.g. `"150000"`.
    unit_price: String,
    /// Unit of measure printed on the line, e.g. `piece`.
    unit: Option<String>,
    /// Tax category, required on sales documents, e.g. `vat.standard`.
    tax_category: Option<String>,
}

/// A draft to write.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftInput {
    /// The unit; default the tenant's root.
    org_id: Option<Uuid>,
    /// e.g. `vat_invoice`, `sales_invoice`, `retail_receipt`.
    kind: String,
    /// e.g. `VND`.
    currency: String,
    /// `consumer` (default), `business` or `enterprise`.
    buyer_kind: Option<String>,
    /// Name of the buyer (person or company).
    buyer_name: Option<String>,
    /// Tax code of the buyer; needed for a company invoice.
    buyer_tax_code: Option<String>,
    /// Postal address of the buyer.
    buyer_address: Option<String>,
    /// Email address the invoice is sent to.
    buyer_email: Option<String>,
    #[schema(inline)]
    /// The lines of the document; at least one.
    lines: Vec<LineInput>,
    /// Your id of the draft: the same reference and content returns the same draft.
    reference: String,
}

fn decimal_problem(field: String) -> FieldError {
    FieldError::new(
        field,
        "decimal",
        "must be a decimal number such as `150000` or `12.5`, without commas, spaces or exponent",
    )
}

pub(crate) fn all(service: &Arc<InvoicesService>) -> Vec<Tool> {
    let (list, get, create, issue) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    let (print, export, status) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "documents",
            "List accounting documents (invoices, receipts, notes) in your scope with their lines.",
            move |tenant: TenantContext, principal: Principal, input: DocumentsInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, None).with_count(input.count.unwrap_or(false)).page()?;
                    let filter = DocumentFilter {
                        org: input.org_id.map(OrgId::from_uuid),
                        kind: input.kind,
                        status: input.status,
                        source_module: input.source_module,
                        source_id: input.source_id,
                    };
                    let found: Page<Document> = service.list_documents(&tenant, &principal, filter, &page).await?;
                    Ok::<_, Error>(found)
                }
            },
        )
        .requires(READ)
        .read_only(),
        Tool::new(
            "document",
            "An accounting document with its lines, status, number and e-invoice codes.",
            move |tenant: TenantContext, principal: Principal, input: DocumentId| {
                let service = get.clone();
                async move { service.document_detail(&tenant, &principal, input.document_id).await }
            },
        )
        .requires(READ)
        .read_only(),
        Tool::new(
            "create_draft",
            "Write a draft document; taxes are computed from the tax categories. A draft has no number \
             until it is issued.",
            move |tenant: TenantContext, principal: Principal, input: DraftInput| {
                let service = create.clone();
                async move {
                    // Gom mọi lỗi của đầu vào một lượt (kind, tiền tệ, từng dòng), không dừng ở lỗi đầu tiên.
                    let mut problems = Vec::new();
                    if !crate::api::KINDS.contains(&input.kind.as_str()) {
                        problems.push(
                            FieldError::new("kind", "invalid", "must be one of {values}")
                                .with_param("values", crate::api::KINDS.join(", ")),
                        );
                    }
                    let currency = Currency::parse(&input.currency).ok();
                    if currency.is_none() {
                        problems.push(FieldError::new(
                            "currency",
                            "unknown",
                            "must be an ISO 4217 currency code, e.g. `VND`",
                        ));
                    }
                    let mut parsed = Vec::with_capacity(input.lines.len());
                    for (index, item) in input.lines.into_iter().enumerate() {
                        let price = autoxide_kernel::unstable::decimal::parse(&item.unit_price);
                        if price.is_err() {
                            problems.push(decimal_problem(format!("lines[{index}].unit_price")));
                        }
                        let quantity = match &item.quantity {
                            Some(quantity) => autoxide_kernel::unstable::decimal::parse(quantity),
                            None => Ok(rust_decimal::Decimal::ONE),
                        };
                        if quantity.is_err() {
                            problems.push(decimal_problem(format!("lines[{index}].quantity")));
                        }
                        if let (Ok(price), Ok(quantity)) = (price, quantity) {
                            parsed.push((item, price, quantity));
                        }
                    }
                    let Some(currency) = currency.filter(|_| problems.is_empty()) else {
                        return Err(Error::validation(problems));
                    };
                    let mut lines = Vec::with_capacity(parsed.len());
                    for (item, price, quantity) in parsed {
                        let price = Money::from_decimal(price, currency, Rounding::HalfUp)?;
                        let mut line = NewDocumentLine::new(item.description, quantity, price);
                        line.quantity = Some(DecimalString(quantity));
                        line.unit = item.unit;
                        line.tax_category = item.tax_category;
                        lines.push(line);
                    }
                    let buyer = Buyer {
                        kind: input.buyer_kind.unwrap_or_else(|| "consumer".to_owned()),
                        name: input.buyer_name,
                        tax_code: input.buyer_tax_code,
                        address: input.buyer_address,
                        email: input.buyer_email,
                    };
                    let org = input.org_id.map_or_else(|| root_of(tenant.id()), OrgId::from_uuid);
                    let draft = NewDocument::new(org, input.kind, currency, buyer, lines, "invoices", input.reference);
                    let found = service.create_manual(&tenant, &principal, draft).await?.into_inner();
                    Ok::<_, Error>(found)
                }
            },
        )
        .requires(WRITE),
        Tool::new(
            "issue",
            "Issue a draft: gives it the next number of its series (no gaps), books the sale and sends \
             the e-invoice. Issuing again returns the same number.",
            move |tenant: TenantContext, principal: Principal, input: DocumentId| {
                let service = issue.clone();
                async move { service.issue_manual(&tenant, &principal, input.document_id).await }
            },
        )
        .open_world()
        .requires(ISSUE)
        .requires_approval_for_agent(),
        Tool::new(
            "print",
            "Print a document as HTML with its print template (the unit's, the tenant's or the built-in \
             one) in `en` or `vi`. For a PDF use `GET /api/v1/invoices/documents/{id}/render?format=pdf`.",
            move |tenant: TenantContext, principal: Principal, input: PrintInput| {
                let service = print.clone();
                async move {
                    let locale = input.locale.unwrap_or_else(|| "en".to_owned());
                    if !crate::templates::LOCALES.contains(&locale.as_str()) {
                        return Err(Error::validation(vec![autoxide_kernel::error::FieldError::new(
                            "locale",
                            "invalid",
                            "must be `en` or `vi`",
                        )]));
                    }
                    let rendered = service
                        .render_manual(&tenant, &principal, input.document_id, RenderFormat::Html, &locale)
                        .await?;
                    Ok::<_, Error>(PrintOutput { html: String::from_utf8_lossy(&rendered.body).into_owned() })
                }
            },
        )
        .requires(READ)
        .read_only(),
        Tool::new(
            "create_export",
            "Ask for an accounting export of a period (general journal or documents, CSV or XLSX) for \
             the accountant's software; a background job makes the file.",
            move |tenant: TenantContext, principal: Principal, input: ExportInput| {
                let service = export.clone();
                async move {
                    let request = crate::exports::ExportInput {
                        org: input.org_id.map(OrgId::from_uuid),
                        profile: input.profile,
                        format: input.format,
                        from: input.from,
                        to: input.to,
                    };
                    let row = service.request_export(&tenant, &principal, request).await?;
                    Ok::<_, Error>(ExportStatus::from(row))
                }
            },
        )
        .requires(EXPORT),
        Tool::new(
            "export",
            "The status of an accounting export; once `ready`, download it from \
             `GET /api/v1/invoices/exports/{id}/download`.",
            move |tenant: TenantContext, principal: Principal, input: ExportId| {
                let service = status.clone();
                async move { Ok::<_, Error>(ExportStatus::from(service.get_export(&tenant, &principal, input.export_id).await?)) }
            },
        )
        .requires(EXPORT)
        .read_only(),
    ]
}

/// Which document to print.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrintInput {
    /// Id of the invoice document.
    document_id: Uuid,
    /// `en` (default) or `vi`.
    locale: Option<String>,
}

/// A printed document.
#[derive(Debug, serde::Serialize, Schema)]
pub(crate) struct PrintOutput {
    html: String,
}

/// An export to make.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportInput {
    /// Only this unit's book or documents; omit for the whole tenant.
    org_id: Option<Uuid>,
    /// `generic_journal`, `vn_double_entry` or `generic_documents`.
    profile: String,
    /// `csv` or `xlsx`.
    format: String,
    /// First day, `YYYY-MM-DD`.
    from: Date,
    /// Last day, `YYYY-MM-DD`.
    to: Date,
}

/// Which export.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportId {
    /// Id of the export.
    export_id: Uuid,
}

/// Where an export is.
#[derive(Debug, serde::Serialize, Schema)]
pub(crate) struct ExportStatus {
    id: Uuid,
    profile: String,
    format: String,
    /// `pending`, `running`, `ready` or `failed`.
    status: String,
    row_count: Option<i64>,
    error: Option<String>,
}

impl From<crate::entity::export::Model> for ExportStatus {
    fn from(row: crate::entity::export::Model) -> Self {
        ExportStatus {
            id: row.id,
            profile: row.profile,
            format: row.format,
            status: row.status,
            row_count: row.row_count,
            error: row.error,
        }
    }
}
