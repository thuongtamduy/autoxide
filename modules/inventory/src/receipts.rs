//! Phiếu nhập và trả hàng nhà cung cấp (bước 42 mục 6).
//!
//! - Phiếu nhập (`PN-…`): theo đơn đặt hàng (nhận một phần được, không quá số còn lại) hay nhập
//!   thẳng; `reference` chống trùng vĩnh viễn. Mỗi dòng ghi sổ `receipt` có giá vốn (tính
//!   lại giá vốn bình quân), kèm lô / serial khi biến thể theo dõi.
//! - Trả hàng nhà cung cấp (`TH-…`): ghi sổ `supplier_return`, không lấy hàng đã giữ cho đơn.
//! - Ghi sổ cái qua `dyn Ledger` (module `ledger`, không bắt buộc) bằng job xếp trong cùng
//!   transaction với phiếu: Nợ `inventory.stock` / Có `payable.supplier` (đối tượng nhà cung cấp);
//!   trả hàng đảo lại. Mã tham chiếu `inventory.receipt:<id>` / `inventory.supplier_return:<id>`:
//!   ledger chống trùng theo mã nên job chạy lại an toàn. Phiếu mang `ledger_status`
//!   (`pending` / `posted` / `failed` / `not_applicable`); phiếu `failed` ghi lại được.

use autoxide_kernel::time::Date;
use std::collections::HashMap;

use autoxide_catalog::api::VariantSnapshot;
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Bounds, Col, Handle, InTenant, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::reference::{self, Reference, Submitted};
use autoxide_ledger::api::{
    AccountKey, Counterparty, LineAccount, NewEntry, NewLine, OpenAccount, Side,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{
    level, purchase_order, purchase_order_line, receipt, receipt_line, supplier, supplier_return,
    supplier_return_line,
};
use crate::events;
use crate::permissions::{PURCHASING_MANAGE, PURCHASING_READ, READ, RECEIVE};
use crate::purchasing::{purchase_order_not_found, status as po_status, supplier_not_found};
use crate::service::{InventoryService, check_quantity, fail_if_any, now, readable, writable};
use crate::stock::{self, MovementKind, NewMovement, Touched};
use crate::transfers::document_number;
use autoxide_kernel::event::Change;

/// Job ghi phiếu nhập / trả hàng vào sổ cái.
pub(crate) const POST_RECEIPT: &str = "inventory.post_receipt_to_ledger";
pub(crate) const POST_SUPPLIER_RETURN: &str = "inventory.post_supplier_return_to_ledger";

/// Mục đích tài khoản hàng tồn kho trong `ledger` (riêng của module, bên thường Nợ).
pub(crate) const STOCK_ACCOUNT: &str = "inventory.stock";

/// Trạng thái ghi sổ của phiếu.
pub(crate) mod ledger_status {
    pub(crate) const PENDING: &str = "pending";
    pub(crate) const POSTED: &str = "posted";
    pub(crate) const FAILED: &str = "failed";
    pub(crate) const NOT_APPLICABLE: &str = "not_applicable";
}

/// Payload của job ghi sổ.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PostReceipt {
    pub id: Uuid,
}

impl Job for PostReceipt {
    const KIND: &'static str = POST_RECEIPT;
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PostSupplierReturn {
    pub id: Uuid,
}

impl Job for PostSupplierReturn {
    const KIND: &'static str = POST_SUPPLIER_RETURN;
}

/// Một dòng nhập.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ReceiptLineInput {
    pub variant_id: Uuid,
    pub quantity: i64,
    pub unit_cost: Money,
    pub lot_code: Option<String>,
    pub expires_on: Option<Date>,
    pub serials: Vec<String>,
}

/// Phiếu nhập mới.
#[derive(Debug, Clone)]
pub(crate) struct ReceiptInput {
    pub org_id: Uuid,
    pub supplier_id: Option<Uuid>,
    pub purchase_order_id: Option<Uuid>,
    pub reference: String,
    pub lines: Vec<ReceiptLineInput>,
}

/// Phiếu nhập (hay trả hàng) kèm dòng.
#[derive(Debug, Clone)]
pub(crate) struct Receipt {
    pub row: receipt::Model,
    pub lines: Vec<receipt_line::Model>,
}

#[derive(Debug, Clone)]
pub(crate) struct SupplierReturn {
    pub row: supplier_return::Model,
    pub lines: Vec<supplier_return_line::Model>,
}

/// Một dòng trả hàng nhà cung cấp; giá trống = giá vốn bình quân hiện tại.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ReturnLineInput {
    pub variant_id: Uuid,
    pub quantity: i64,
    pub unit_cost: Option<Money>,
    pub lot_code: Option<String>,
    pub serials: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ReturnInput {
    pub org_id: Uuid,
    pub supplier_id: Uuid,
    pub receipt_id: Option<Uuid>,
    pub reference: String,
    pub lines: Vec<ReturnLineInput>,
}

#[derive(Serialize)]
struct ReceiptFingerprint<'a> {
    org_id: Uuid,
    supplier_id: Option<Uuid>,
    purchase_order_id: Option<Uuid>,
    lines: &'a [ReceiptLineInput],
}

#[derive(Serialize)]
struct ReturnFingerprint<'a> {
    org_id: Uuid,
    supplier_id: Uuid,
    receipt_id: Option<Uuid>,
    lines: &'a [ReturnLineInput],
}

pub(crate) fn receipt_not_found(id: Uuid) -> Error {
    Error::not_found(
        "inventory.receipt_not_found",
        "There is no goods receipt `{id}` in your scope.",
    )
    .with_param("id", id)
}

fn over_receipt() -> Error {
    Error::conflict(
        "inventory.over_receipt",
        "More units would be received than were ordered or are in transit.",
    )
}

/// Khoá tài khoản công nợ phải trả của nhà cung cấp `row` (theo tiền của nhà cung cấp).
pub(crate) fn payable_key(row: &supplier::Model) -> Result<AccountKey, Error> {
    Ok(AccountKey::new(
        crate::purchasing::book_of(row),
        "payable.supplier",
        Currency::parse(&row.currency)?,
    )
    .with_counterparty(Counterparty::new("supplier", row.id.to_string())))
}

/// Tổng tiền các dòng (cùng một tiền tệ).
fn total(lines: impl Iterator<Item = (i64, Money)>, currency: Currency) -> Result<Money, Error> {
    let mut sum = Money::zero(currency);
    for (quantity, cost) in lines {
        sum = sum.checked_add(cost.checked_mul(quantity)?)?;
    }
    Ok(sum)
}

fn check_tracking(
    problems: &mut Vec<FieldError>,
    index: usize,
    variant: Option<&VariantSnapshot>,
    lot_code: Option<&str>,
    serials: &[String],
    quantity: i64,
    adding: bool,
) {
    let Some(variant) = variant else { return };
    if !variant.track_inventory {
        problems.push(FieldError::new(
            format!("lines[{index}].variant_id"),
            "not_tracked",
            "this variant does not track stock",
        ));
    }
    if adding && variant.lot_tracked && lot_code.is_none() {
        problems.push(FieldError::new(
            format!("lines[{index}].lot_code"),
            "required",
            "this variant tracks lots: give the lot of the units added",
        ));
    }
    if let Some(code) = lot_code {
        crate::lots::check_lot_code(problems, &format!("lines[{index}].lot_code"), code);
    }
    if variant.serial_tracked {
        crate::lots::check_serials(problems, &format!("lines[{index}].serials"), serials, quantity);
    }
}

async fn load_receipt<H: Handle<Access = InTenant>>(
    handle: &H,
    row: receipt::Model,
) -> Result<Receipt, Error> {
    let lines = handle
        .find::<receipt_line::Model>()
        .filter(receipt_line::Model::RECEIPT_ID.eq(row.id))
        .order_asc(receipt_line::Model::ID)
        .all()
        .await?;
    Ok(Receipt { row, lines })
}

async fn load_return<H: Handle<Access = InTenant>>(
    handle: &H,
    row: supplier_return::Model,
) -> Result<SupplierReturn, Error> {
    let lines = handle
        .find::<supplier_return_line::Model>()
        .filter(supplier_return_line::Model::SUPPLIER_RETURN_ID.eq(row.id))
        .order_asc(supplier_return_line::Model::ID)
        .all()
        .await?;
    Ok(SupplierReturn { row, lines })
}

impl InventoryService {
    /// Nhập hàng vào kho (xem đầu file). Chạy đúng một lần theo `reference`.
    pub(crate) async fn create_receipt(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: ReceiptInput,
    ) -> Result<Submitted<Receipt>, Error> {
        let mut problems = Vec::new();
        let reference = Reference::checked(&input.reference, "reference", &mut problems);
        if input.lines.is_empty() || input.lines.len() > crate::transfers::MAX_LINES {
            problems.push(
                FieldError::new("lines", "length", "must hold 1 to {max} lines")
                    .with_param("max", crate::transfers::MAX_LINES),
            );
        }
        let currency = input.lines.first().map_or(Currency::VND, |line| line.unit_cost.currency());
        let ids: Vec<Uuid> = input.lines.iter().map(|line| line.variant_id).collect();
        let variants = self.variants(tenant, &ids).await?;
        for (index, line) in input.lines.iter().enumerate() {
            check_quantity(
                &mut problems,
                &format!("lines[{index}].quantity"),
                line.quantity,
                false,
            );
            if line.unit_cost.is_negative() || line.unit_cost.currency() != currency {
                problems.push(FieldError::new(
                    format!("lines[{index}].unit_cost"),
                    "invalid",
                    "must not be negative and every line must use the same currency",
                ));
            }
            check_tracking(
                &mut problems,
                index,
                variants.get(&line.variant_id),
                line.lot_code.as_deref(),
                &line.serials,
                line.quantity,
                true,
            );
        }
        if input.purchase_order_id.is_some() && input.supplier_id.is_some() {
            problems.push(FieldError::new(
                "supplier_id",
                "not_allowed",
                "comes from the purchase order: leave it out",
            ));
        }
        fail_if_any(problems)?;
        let Some(reference) = reference else {
            return Err(Error::internal("reference checked without a problem"));
        };
        if input.supplier_id.is_some() || input.purchase_order_id.is_some() {
            self.require_feature(tenant, &crate::service::PURCHASING_FEATURE).await?;
        }
        // Nêu thẳng nhà cung cấp: không có `purchasing.read` ở đâu cả thì từ chối trước khi tra, để 403 / 404
        // không cho biết một ID nhà cung cấp có thật hay không.
        if input.supplier_id.is_some() {
            principal.may_attempt(&PURCHASING_READ)?;
        }
        self.ensure_warehouse(tenant, input.org_id).await?;
        let amount =
            total(input.lines.iter().map(|line| (line.quantity, line.unit_cost)), currency)?;
        let fingerprint = reference::fingerprint(&ReceiptFingerprint {
            org_id: input.org_id,
            supplier_id: input.supplier_id,
            purchase_order_id: input.purchase_order_id,
            lines: &input.lines,
        })?;
        let db = tenant.db();
        let (input, reference, fingerprint, variants) =
            (&input, &reference, &fingerprint, &variants);
        crate::service::submit_once(&db, move || async move {
            let transaction = db.begin_write().await?;
            writable(principal, &transaction, &RECEIVE, input.org_id).await?;
            let stored = transaction
                .find::<receipt::Model>()
                .filter(receipt::Model::REFERENCE.eq(reference.as_str().to_owned()))
                .one()
                .await?
                .map(|row| {
                    let print = row.reference_fingerprint.clone();
                    (row, print)
                });
            if let Some(row) = reference::replayed(stored, reference, fingerprint)? {
                return Ok(Submitted::Replayed(load_receipt(&transaction, row).await?));
            }
            // Nhà cung cấp: của đơn đặt hàng, hay nêu thẳng.
            let mut supplier_id = input.supplier_id;
            if let Some(order) = input.purchase_order_id {
                let po = transaction
                    .find::<purchase_order::Model>()
                    .filter(purchase_order::Model::ID.eq(order))
                    .for_update()
                    .one()
                    .await?
                    .ok_or_else(|| purchase_order_not_found(order))?;
                // Nhập theo đơn đặt hàng chỉ cần `inventory.receive` ở nút nhận: người nhập không chọn nhà cung
                // cấp, đơn phải cùng nút với phiếu (kiểm ngay dưới).
                // Đơn của nút khác như không có ở kho này (không lộ đơn của nhánh khác).
                if po.org_id != input.org_id {
                    return Err(purchase_order_not_found(order));
                }
                if !(po.status == po_status::ORDERED || po.status == po_status::PARTIALLY_RECEIVED)
                {
                    return Err(crate::transfers::invalid_transition(
                        &po.status,
                        po_status::RECEIVED,
                    ));
                }
                // Giá nhập phải cùng tiền tệ với đơn mua (P17): công nợ và giá vốn ghi theo tiền của phiếu.
                if po.currency != currency.code() {
                    return Err(crate::errors::purchase_order_currency_mismatch(
                        &po.currency,
                        currency,
                    ));
                }
                supplier_id = Some(po.supplier_id);
                let lines = crate::purchasing::load_order(&transaction, po.clone()).await?.lines;
                let mut received: HashMap<Uuid, i64> = HashMap::new();
                for line in &input.lines {
                    let po_line = lines
                        .iter()
                        .find(|po_line| po_line.variant_id == line.variant_id)
                        .ok_or_else(over_receipt)?;
                    let sum = received.entry(po_line.id).or_default();
                    *sum += line.quantity;
                    if *sum > po_line.quantity - po_line.received_quantity {
                        return Err(over_receipt());
                    }
                }
                let mut keyed = Vec::new();
                for po_line in &lines {
                    if let Some(quantity) = received.get(&po_line.id) {
                        keyed.push((
                            stock::level_id(&transaction, tenant, po.org_id, po_line.variant_id)
                                .await?,
                            po_line,
                            *quantity,
                        ));
                    }
                }
                keyed.sort_by_key(|(level, _, _)| *level);
                for (level, po_line, quantity) in &keyed {
                    stock::move_incoming(&transaction, *level, -quantity).await?;
                    transaction
                        .update::<purchase_order_line::Model>()
                        .set(
                            purchase_order_line::Model::RECEIVED_QUANTITY,
                            po_line.received_quantity + quantity,
                        )
                        .filter(purchase_order_line::Model::ID.eq(po_line.id))
                        .exec()
                        .await?;
                }
                let done = lines.iter().all(|po_line| {
                    po_line.received_quantity + received.get(&po_line.id).copied().unwrap_or(0)
                        >= po_line.quantity
                });
                let next = if done { po_status::RECEIVED } else { po_status::PARTIALLY_RECEIVED };
                transaction
                    .update::<purchase_order::Model>()
                    .set(purchase_order::Model::STATUS, next.to_owned())
                    .set(purchase_order::Model::UPDATED_AT, now())
                    .filter(purchase_order::Model::ID.eq(order))
                    .exec()
                    .await?;
            }
            if let Some(id) = supplier_id {
                let supplier = transaction
                    .find::<supplier::Model>()
                    .filter(supplier::Model::ID.eq(id))
                    // Khoá chia sẻ: đổi tiền tệ nhà cung cấp phải chờ chứng từ này (P17).
                    .for_share()
                    .one()
                    .await?
                    .ok_or_else(|| supplier_not_found(id))?;
                // Nhập trực tiếp nêu thẳng nhà cung cấp: người nhập phải được xem nhà cung cấp đó, như khi tạo đơn
                // đặt hàng. Ngoài phạm vi → 404 (không lộ có hay không); thiếu permission → 403.
                if input.purchase_order_id.is_none() {
                    readable(principal, &transaction, &PURCHASING_READ, supplier.org_id, || {
                        supplier_not_found(id)
                    })
                    .await?;
                }
                crate::purchasing::check_supplier_currency(&supplier, currency)?;
            }
            let posts = self.ledger.is_some() && supplier_id.is_some() && amount.is_positive();
            let stamp = now();
            let row = receipt::Model {
                id: Uuid::now_v7(),
                tenant_id: tenant.id().into(),
                number: document_number(&transaction, tenant, "PN").await?,
                org_id: input.org_id,
                supplier_id,
                purchase_order_id: input.purchase_order_id,
                reference: reference.as_str().to_owned(),
                reference_fingerprint: fingerprint.clone(),
                posted_at: stamp,
                total_minor: amount.minor(),
                currency: currency.code().to_owned(),
                ledger_status: if posts {
                    ledger_status::PENDING
                } else {
                    ledger_status::NOT_APPLICABLE
                }
                .to_owned(),
                ledger_entry_id: None,
                ledger_posted_at: None,
                ledger_error_code: None,
                created_by: Some(principal.user_id()),
            };
            transaction.insert(row.clone()).exec().await?;
            let mut ordered = Vec::with_capacity(input.lines.len());
            for line in &input.lines {
                ordered.push((
                    stock::level_id(&transaction, tenant, input.org_id, line.variant_id).await?,
                    line,
                ));
            }
            ordered.sort_by_key(|(level, _)| *level);
            let mut touched = Touched::default();
            for (_, line) in &ordered {
                let variant = variants.get(&line.variant_id);
                transaction
                    .insert(receipt_line::Model {
                        id: Uuid::now_v7(),
                        tenant_id: tenant.id().into(),
                        receipt_id: row.id,
                        variant_id: line.variant_id,
                        quantity: line.quantity,
                        unit_cost_minor: line.unit_cost.minor(),
                        unit_cost_currency: line.unit_cost.currency().code().to_owned(),
                        lot_code: line.lot_code.clone(),
                        expires_on: line.expires_on,
                        serials: serde_json::to_string(&line.serials).map_err(Error::internal)?,
                    })
                    .exec()
                    .await?;
                let new = NewMovement {
                    org: input.org_id,
                    variant: line.variant_id,
                    kind: MovementKind::Receipt,
                    quantity: line.quantity,
                    touches_available: true,
                    unit_cost: Some(line.unit_cost),
                    lot_id: None,
                    reason_code: None,
                    note: row.number.clone(),
                    source_type: "receipt",
                    source_id: row.id,
                    actor: Some(principal.user_id()),
                };
                let lot = line
                    .lot_code
                    .as_deref()
                    .filter(|_| variant.is_some_and(|v| v.lot_tracked))
                    .map(|code| (code, line.expires_on));
                let serials: &[String] =
                    if variant.is_some_and(|v| v.serial_tracked) { &line.serials } else { &[] };
                crate::lots::record_in(&transaction, tenant, &mut touched, new, lot, serials)
                    .await?;
            }
            if posts {
                JobQueue::new("inventory")
                    .enqueue(
                        &transaction,
                        tenant,
                        &PostReceipt { id: row.id },
                        EnqueueOptions::default().unique_key(format!("receipt:{}", row.id)),
                    )
                    .await?;
            }
            let receipt = load_receipt(&transaction, row).await?;
            let actor = Actor::from(principal);
            let after = events::ReceiptSnapshot {
                id: receipt.row.id,
                number: receipt.row.number.clone(),
                org_id: receipt.row.org_id,
                supplier_id: receipt.row.supplier_id,
                purchase_order_id: receipt.row.purchase_order_id,
                total: amount,
                lines: receipt
                    .lines
                    .iter()
                    .map(|line| events::ReceiptLineSnapshot {
                        variant_id: line.variant_id,
                        quantity: line.quantity,
                    })
                    .collect(),
            };
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    actor,
                    Some(format!("inventory.receipt:{}", receipt.row.id)),
                    &events::GoodsReceived(Change::created(after)),
                )
                .await?;
            stock::publish(&transaction, tenant, &self.outbox, &actor, touched).await?;
            transaction.commit().await?;
            Ok(Submitted::Created(receipt))
        })
        .await
    }

    pub(crate) async fn get_receipt(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Receipt, Error> {
        let db = tenant.db();
        let read = db.read();
        let row = read
            .find::<receipt::Model>()
            .filter(receipt::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| receipt_not_found(id))?;
        if readable(principal, &read, &RECEIVE, row.org_id, || receipt_not_found(id)).await.is_err()
        {
            readable(principal, &read, &READ, row.org_id, || receipt_not_found(id)).await?;
        }
        load_receipt(&read, row).await
    }

    pub(crate) async fn list_receipts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        supplier: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Receipt>, Error> {
        let scope =
            principal.scope(&RECEIVE, receipt::Model::ORG_ID, None::<Col<receipt::Model, Uuid>>)?;
        let db = tenant.db();
        let read = db.read();
        let mut select = read.find::<receipt::Model>().filter(scope);
        if let Some(supplier) = supplier {
            select = select.filter(receipt::Model::SUPPLIER_ID.eq(Some(supplier)));
        }
        let found = select.page(receipt::Model::ID, page).await?;
        let mut data = Vec::with_capacity(found.data.len());
        for row in found.data {
            data.push(load_receipt(&read, row).await?);
        }
        Ok(Page { data, pagination: found.pagination })
    }

    /// Ghi sổ lại phiếu nhập `ledger_status = failed`: về `pending` và xếp job lại.
    pub(crate) async fn retry_receipt_ledger(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Receipt, Error> {
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<receipt::Model>()
            .filter(receipt::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| receipt_not_found(id))?;
        readable(principal, &transaction, &PURCHASING_MANAGE, row.org_id, || receipt_not_found(id))
            .await?;
        writable(principal, &transaction, &PURCHASING_MANAGE, row.org_id).await?;
        if row.ledger_status != ledger_status::FAILED {
            return Err(crate::transfers::invalid_transition(
                &row.ledger_status,
                ledger_status::PENDING,
            ));
        }
        transaction
            .update::<receipt::Model>()
            .set(receipt::Model::LEDGER_STATUS, ledger_status::PENDING.to_owned())
            .set(receipt::Model::LEDGER_ERROR_CODE, None)
            .filter(receipt::Model::ID.eq(id))
            .filter(receipt::Model::LEDGER_STATUS.eq(ledger_status::FAILED.to_owned()))
            .exec()
            .await?;
        JobQueue::new("inventory")
            .enqueue(
                &transaction,
                tenant,
                &PostReceipt { id },
                EnqueueOptions::default()
                    .unique_key(format!("receipt:{id}:{}", now().as_unix_seconds())),
            )
            .await?;
        let row = transaction
            .find::<receipt::Model>()
            .filter(receipt::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| receipt_not_found(id))?;
        let receipt = load_receipt(&transaction, row).await?;
        transaction.commit().await?;
        Ok(receipt)
    }

    /// Trả hàng cho nhà cung cấp (xem đầu file). Chạy đúng một lần theo `reference`.
    pub(crate) async fn create_supplier_return(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: ReturnInput,
    ) -> Result<Submitted<SupplierReturn>, Error> {
        let mut problems = Vec::new();
        let reference = Reference::checked(&input.reference, "reference", &mut problems);
        if input.lines.is_empty() || input.lines.len() > crate::transfers::MAX_LINES {
            problems.push(
                FieldError::new("lines", "length", "must hold 1 to {max} lines")
                    .with_param("max", crate::transfers::MAX_LINES),
            );
        }
        let ids: Vec<Uuid> = input.lines.iter().map(|line| line.variant_id).collect();
        let variants = self.variants(tenant, &ids).await?;
        for (index, line) in input.lines.iter().enumerate() {
            check_quantity(
                &mut problems,
                &format!("lines[{index}].quantity"),
                line.quantity,
                false,
            );
            check_tracking(
                &mut problems,
                index,
                variants.get(&line.variant_id),
                line.lot_code.as_deref(),
                &line.serials,
                line.quantity,
                false,
            );
        }
        fail_if_any(problems)?;
        let Some(reference) = reference else {
            return Err(Error::internal("reference checked without a problem"));
        };
        self.require_feature(tenant, &crate::service::PURCHASING_FEATURE).await?;
        // Như phiếu nhập nêu thẳng nhà cung cấp: thiếu `purchasing.read` ở mọi nơi thì 403 trước khi tra.
        principal.may_attempt(&PURCHASING_READ)?;
        self.check_stock_unit(tenant, input.org_id).await?;
        let fingerprint = reference::fingerprint(&ReturnFingerprint {
            org_id: input.org_id,
            supplier_id: input.supplier_id,
            receipt_id: input.receipt_id,
            lines: &input.lines,
        })?;
        let db = tenant.db();
        let (input, reference, fingerprint, variants) =
            (&input, &reference, &fingerprint, &variants);
        crate::service::submit_once(&db, move || async move {
            let transaction = db.begin_write().await?;
            writable(principal, &transaction, &PURCHASING_MANAGE, input.org_id).await?;
            let stored = transaction
                .find::<supplier_return::Model>()
                .filter(supplier_return::Model::REFERENCE.eq(reference.as_str().to_owned()))
                .one()
                .await?
                .map(|row| {
                    let print = row.reference_fingerprint.clone();
                    (row, print)
                });
            if let Some(row) = reference::replayed(stored, reference, fingerprint)? {
                return Ok(Submitted::Replayed(load_return(&transaction, row).await?));
            }
            let supplier = transaction
                .find::<supplier::Model>()
                .filter(supplier::Model::ID.eq(input.supplier_id))
                // Khoá chia sẻ: đổi tiền tệ nhà cung cấp phải chờ chứng từ này (P17).
                .for_share()
                .one()
                .await?
                .ok_or_else(|| supplier_not_found(input.supplier_id))?;
            readable(principal, &transaction, &PURCHASING_READ, supplier.org_id, || {
                supplier_not_found(input.supplier_id)
            })
            .await?;
            // Phiếu nhập gốc (khi nêu): phải là phiếu của cùng kho và cùng nhà cung cấp.
            if let Some(receipt_id) = input.receipt_id {
                transaction
                    .find::<receipt::Model>()
                    .filter(receipt::Model::ID.eq(receipt_id))
                    .filter(receipt::Model::ORG_ID.eq(input.org_id))
                    .filter(receipt::Model::SUPPLIER_ID.eq(Some(supplier.id)))
                    .one()
                    .await?
                    .ok_or_else(|| receipt_not_found(receipt_id))?;
            }
            let mut ordered = Vec::with_capacity(input.lines.len());
            for (index, line) in input.lines.iter().enumerate() {
                ordered.push((
                    stock::level_id(&transaction, tenant, input.org_id, line.variant_id).await?,
                    index,
                    line,
                ));
            }
            ordered.sort_by_key(|(level, index, _)| (*level, *index));
            // Giá trả: giá nêu, hay giá vốn bình quân hiện tại của dòng tồn. Theo DÒNG, không theo biến thể: trả hai
            // lô cùng biến thể khác giá là hai dòng hợp lệ, mỗi dòng giữ giá của nó.
            let mut costs = HashMap::new();
            for (level_id, index, line) in &ordered {
                let cost = match line.unit_cost {
                    Some(cost) => cost,
                    None => {
                        let row = transaction
                            .find::<level::Model>()
                            .filter(level::Model::ID.eq(*level_id))
                            .one()
                            .await?;
                        let currency = row
                            .as_ref()
                            .and_then(|row| row.average_cost_currency.clone())
                            .unwrap_or_else(|| supplier.currency.clone());
                        Money::from_columns(row.map_or(0, |row| row.average_cost_minor), &currency)?
                    }
                };
                costs.insert(*index, cost);
            }
            let currency = costs.values().next().map_or(Currency::VND, |cost| cost.currency());
            if costs.values().any(|cost| cost.currency() != currency) {
                return Err(Error::validation(vec![FieldError::new(
                    "lines",
                    "currency",
                    "every line must use the same currency",
                )]));
            }
            crate::purchasing::check_supplier_currency(&supplier, currency)?;
            let amount = total(
                input.lines.iter().enumerate().map(|(index, line)| (line.quantity, costs[&index])),
                currency,
            )?;
            let posts = self.ledger.is_some() && amount.is_positive();
            let stamp = now();
            let row = supplier_return::Model {
                id: Uuid::now_v7(),
                tenant_id: tenant.id().into(),
                number: document_number(&transaction, tenant, "TH").await?,
                org_id: input.org_id,
                supplier_id: supplier.id,
                receipt_id: input.receipt_id,
                reference: reference.as_str().to_owned(),
                reference_fingerprint: fingerprint.clone(),
                posted_at: stamp,
                total_minor: amount.minor(),
                currency: currency.code().to_owned(),
                ledger_status: if posts {
                    ledger_status::PENDING
                } else {
                    ledger_status::NOT_APPLICABLE
                }
                .to_owned(),
                ledger_entry_id: None,
                ledger_posted_at: None,
                ledger_error_code: None,
                created_by: Some(principal.user_id()),
            };
            transaction.insert(row.clone()).exec().await?;
            let mut touched = Touched::default();
            let mut short = Vec::new();
            for (level_id, index, line) in &ordered {
                let cost = costs[index];
                transaction
                    .insert(supplier_return_line::Model {
                        id: Uuid::now_v7(),
                        tenant_id: tenant.id().into(),
                        supplier_return_id: row.id,
                        variant_id: line.variant_id,
                        quantity: line.quantity,
                        unit_cost_minor: cost.minor(),
                        unit_cost_currency: cost.currency().code().to_owned(),
                        lot_code: line.lot_code.clone(),
                        serials: serde_json::to_string(&line.serials).map_err(Error::internal)?,
                    })
                    .exec()
                    .await?;
                // Không lấy hàng đã giữ cho đơn.
                if !stock::move_available(
                    &transaction,
                    &mut touched,
                    *level_id,
                    -line.quantity,
                    Bounds::NON_NEGATIVE,
                )
                .await?
                {
                    short.push(format!("variant `{}`", line.variant_id));
                    continue;
                }
                let variant = variants.get(&line.variant_id);
                let tracking = crate::lots::Tracking {
                    lot_tracked: variant.is_some_and(|v| v.lot_tracked),
                    lot_code: line.lot_code.as_deref(),
                    serials: variant
                        .is_some_and(|v| v.serial_tracked)
                        .then_some(line.serials.as_slice()),
                    serial_status: "returned",
                    order: None,
                    allow_expired: false,
                };
                let new = NewMovement {
                    org: input.org_id,
                    variant: line.variant_id,
                    kind: MovementKind::SupplierReturn,
                    quantity: -line.quantity,
                    touches_available: false,
                    unit_cost: Some(cost),
                    lot_id: None,
                    reason_code: None,
                    note: row.number.clone(),
                    source_type: "supplier_return",
                    source_id: row.id,
                    actor: Some(principal.user_id()),
                };
                crate::lots::record_out(&transaction, tenant, &mut touched, new, &tracking).await?;
            }
            if !short.is_empty() {
                return Err(crate::errors::insufficient_stock(&short.join(", ")));
            }
            if posts {
                JobQueue::new("inventory")
                    .enqueue(
                        &transaction,
                        tenant,
                        &PostSupplierReturn { id: row.id },
                        EnqueueOptions::default().unique_key(format!("supplier_return:{}", row.id)),
                    )
                    .await?;
            }
            let found = load_return(&transaction, row).await?;
            let actor = Actor::from(principal);
            let after = events::SupplierReturnSnapshot {
                id: found.row.id,
                number: found.row.number.clone(),
                org_id: found.row.org_id,
                supplier_id: found.row.supplier_id,
                total: amount,
            };
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    actor,
                    Some(format!("inventory.supplier_return:{}", found.row.id)),
                    &events::SupplierReturned(Change::created(after)),
                )
                .await?;
            stock::publish(&transaction, tenant, &self.outbox, &actor, touched).await?;
            transaction.commit().await?;
            Ok(Submitted::Created(found))
        })
        .await
    }

    pub(crate) async fn get_supplier_return(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<SupplierReturn, Error> {
        let db = tenant.db();
        let read = db.read();
        let not_found = || {
            Error::not_found(
                "inventory.supplier_return_not_found",
                "There is no supplier return `{id}` in your scope.",
            )
            .with_param("id", id)
        };
        let row = read
            .find::<supplier_return::Model>()
            .filter(supplier_return::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(not_found)?;
        readable(principal, &read, &PURCHASING_READ, row.org_id, not_found).await?;
        load_return(&read, row).await
    }

    pub(crate) async fn list_supplier_returns(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<SupplierReturn>, Error> {
        let scope = principal.scope(
            &PURCHASING_READ,
            supplier_return::Model::ORG_ID,
            None::<Col<supplier_return::Model, Uuid>>,
        )?;
        let db = tenant.db();
        let read = db.read();
        let found = read
            .find::<supplier_return::Model>()
            .filter(scope)
            .page(supplier_return::Model::ID, page)
            .await?;
        let mut data = Vec::with_capacity(found.data.len());
        for row in found.data {
            data.push(load_return(&read, row).await?);
        }
        Ok(Page { data, pagination: found.pagination })
    }

    /// Tài khoản hàng tồn kho của sổ `book` (mục đích riêng `inventory.stock`, bên thường Nợ).
    async fn stock_account(
        &self,
        tenant: &TenantContext,
        book: autoxide_kernel::tenancy::OrgId,
        currency: Currency,
    ) -> Result<Uuid, Error> {
        let Some(ledger) = &self.ledger else {
            return Err(Error::internal("ledger is not installed"));
        };
        let key = AccountKey::new(book, STOCK_ACCOUNT, currency);
        ledger
            .open_account(tenant, OpenAccount::new(key).normal_side(Side::Debit).name("Inventory"))
            .await
    }

    /// Job: ghi phiếu nhập `id` vào sổ cái (Nợ hàng tồn kho / Có phải trả nhà cung cấp).
    pub(crate) async fn post_receipt(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let Some(row) = tenant
            .db()
            .read()
            .find::<receipt::Model>()
            .filter(receipt::Model::ID.eq(id))
            .one()
            .await?
        else {
            return Ok(());
        };
        if row.ledger_status != ledger_status::PENDING {
            return Ok(());
        }
        let Some(supplier_id) = row.supplier_id else { return Ok(()) };
        let reference = format!("inventory.receipt:{id}");
        let outcome = self
            .post_document(
                tenant,
                supplier_id,
                "receipt",
                id,
                &reference,
                row.total_minor,
                &row.currency,
                false,
            )
            .await;
        self.settle_posting(tenant, "receipt", id, outcome).await
    }

    /// Job: ghi trả hàng nhà cung cấp `id` vào sổ cái (đảo bút toán nhập).
    pub(crate) async fn post_supplier_return(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let Some(row) = tenant
            .db()
            .read()
            .find::<supplier_return::Model>()
            .filter(supplier_return::Model::ID.eq(id))
            .one()
            .await?
        else {
            return Ok(());
        };
        if row.ledger_status != ledger_status::PENDING {
            return Ok(());
        }
        let reference = format!("inventory.supplier_return:{id}");
        let outcome = self
            .post_document(
                tenant,
                row.supplier_id,
                "supplier_return",
                id,
                &reference,
                row.total_minor,
                &row.currency,
                true,
            )
            .await;
        self.settle_posting(tenant, "supplier_return", id, outcome).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn post_document(
        &self,
        tenant: &TenantContext,
        supplier_id: Uuid,
        kind: &str,
        id: Uuid,
        reference: &str,
        total_minor: i64,
        currency: &str,
        reverse: bool,
    ) -> Result<Uuid, Error> {
        let Some(ledger) = &self.ledger else {
            return Err(Error::internal("ledger is not installed"));
        };
        let supplier = tenant
            .db()
            .read()
            .find::<supplier::Model>()
            .filter(supplier::Model::ID.eq(supplier_id))
            .one()
            .await?
            .ok_or_else(|| supplier_not_found(supplier_id))?;
        let amount = Money::from_columns(total_minor, currency)?;
        let book = crate::purchasing::book_of(&supplier);
        let stock_account =
            LineAccount::Id(self.stock_account(tenant, book, amount.currency()).await?);
        let payable = LineAccount::Key(
            AccountKey::new(book, "payable.supplier", amount.currency())
                .with_counterparty(Counterparty::new("supplier", supplier.id.to_string())),
        );
        let lines = if reverse {
            vec![NewLine::debit(payable, amount), NewLine::credit(stock_account, amount)]
        } else {
            vec![NewLine::debit(stock_account, amount), NewLine::credit(payable, amount)]
        };
        let description = if reverse {
            "Return of goods to a supplier"
        } else {
            "Goods received from a supplier"
        };
        let entry = NewEntry::new(book, "inventory", kind, reference, description, lines)
            .source_id(id.to_string());
        Ok(ledger.post(tenant, Actor::system(), entry).await?.into_inner().id)
    }

    /// Ghi kết quả ghi sổ vào phiếu: thành công → `posted`; lỗi nghiệp vụ → `failed` + mã (ghi lại
    /// bằng tay); lỗi hệ thống → trả lỗi để job chạy lại.
    async fn settle_posting(
        &self,
        tenant: &TenantContext,
        kind: &str,
        id: Uuid,
        outcome: Result<Uuid, Error>,
    ) -> Result<(), Error> {
        let (status, entry, code) = match outcome {
            Ok(entry) => (ledger_status::POSTED, Some(entry), None),
            Err(error) if error.kind().status() < 500 => {
                (ledger_status::FAILED, None, Some(error.code().to_owned()))
            }
            Err(error) => return Err(error),
        };
        let posted_at = (status == ledger_status::POSTED).then(now);
        // Một câu `UPDATE` có điều kiện (`pending`): transaction ghi ngắn, như `Database::write()` trước đây.
        let transaction = tenant.db().begin_write().await?;
        if kind == "receipt" {
            use receipt::Model as Doc;
            transaction
                .update::<Doc>()
                .set(Doc::LEDGER_STATUS, status.to_owned())
                .set(Doc::LEDGER_ENTRY_ID, entry)
                .set(Doc::LEDGER_POSTED_AT, posted_at)
                .set(Doc::LEDGER_ERROR_CODE, code)
                .filter(Doc::ID.eq(id))
                .filter(Doc::LEDGER_STATUS.eq(ledger_status::PENDING.to_owned()))
                .exec()
                .await?;
        } else {
            use supplier_return::Model as Doc;
            transaction
                .update::<Doc>()
                .set(Doc::LEDGER_STATUS, status.to_owned())
                .set(Doc::LEDGER_ENTRY_ID, entry)
                .set(Doc::LEDGER_POSTED_AT, posted_at)
                .set(Doc::LEDGER_ERROR_CODE, code)
                .filter(Doc::ID.eq(id))
                .filter(Doc::LEDGER_STATUS.eq(ledger_status::PENDING.to_owned()))
                .exec()
                .await?;
        }
        transaction.commit().await
    }
}
