//! Kiểm kê (bước 42 mục 3): mở phiếu ở một kho → nhập số đếm từng biến thể (REST hay CSV) → áp
//! dụng: chênh lệch thành dòng sổ `count` có lý do (danh sách `inventory.adjustment`).
//!
//! Kiểm kê khi đang bán: lúc nhập số đếm của một dòng, lưu `on_hand` lúc đó (`expected_at_count`);
//! khi áp dụng, chênh lệch = `counted − expected_at_count` cộng vào `on_hand` HIỆN TẠI — hàng bán xen
//! giữa lúc đếm và lúc áp dụng không bị tính lại, và không bao giờ ghi đè `on_hand` bằng số đếm.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Handle, InTenant, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::{count, count_line, level};
use crate::errors;
use crate::events;
use crate::levels::ADJUSTMENT_REASONS;
use crate::permissions::{ADJUST, COUNT, READ};
use crate::service::{InventoryService, MAX_QUANTITY, fail_if_any, now, readable, writable};
use crate::stock::{self, MovementKind, NewMovement, Touched};
use crate::transfers::{document_number, invalid_transition};
use autoxide_kernel::event::Change;

/// Số dòng tối đa mỗi lần nhập số đếm (REST hay CSV).
pub(crate) const MAX_LINES: usize = 5000;

/// Lý do mặc định của chênh lệch kiểm kê.
const DEFAULT_REASON: &str = "count_variance";

mod status {
    pub(crate) const OPEN: &str = "open";
    pub(crate) const APPLIED: &str = "applied";
    pub(crate) const CANCELLED: &str = "cancelled";
}

/// Một số đếm.
#[derive(Debug, Clone)]
pub(crate) struct CountedLine {
    pub variant_id: Uuid,
    pub counted: i64,
    pub reason_code: Option<String>,
}

/// Phiếu kiểm kê kèm dòng.
#[derive(Debug, Clone)]
pub(crate) struct Count {
    pub row: count::Model,
    pub lines: Vec<count_line::Model>,
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("inventory.count_not_found", "There is no stock count `{id}` in your scope.")
        .with_param("id", id)
}

async fn load<H: Handle<Access = InTenant>>(handle: &H, row: count::Model) -> Result<Count, Error> {
    let lines = handle
        .find::<count_line::Model>()
        .filter(count_line::Model::COUNT_ID.eq(row.id))
        .order_asc(count_line::Model::ID)
        .all()
        .await?;
    Ok(Count { row, lines })
}

impl InventoryService {
    pub(crate) async fn open_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        note: Option<String>,
    ) -> Result<Count, Error> {
        if note.as_deref().is_some_and(|note| note.chars().count() > 500) {
            return Err(Error::validation(vec![FieldError::new(
                "note",
                "length",
                "must be at most 500 characters",
            )]));
        }
        self.check_stock_unit(tenant, org).await?;
        let transaction = tenant.db().begin_write().await?;
        writable(principal, &transaction, &COUNT, org).await?;
        let stamp = now();
        let row = count::Model {
            id: Uuid::now_v7(),
            tenant_id: tenant.id().into(),
            number: document_number(&transaction, tenant, "KK").await?,
            org_id: org,
            status: status::OPEN.to_owned(),
            note: note.unwrap_or_default(),
            applied_at: None,
            created_by: Some(principal.user_id()),
            created_at: stamp,
            updated_at: stamp,
        };
        transaction.insert(row.clone()).exec().await?;
        transaction.commit().await?;
        Ok(Count { row, lines: Vec::new() })
    }

    pub(crate) async fn get_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Count, Error> {
        let db = tenant.db();
        let read = db.read();
        let row = read
            .find::<count::Model>()
            .filter(count::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        if readable(principal, &read, &READ, row.org_id, || not_found(id)).await.is_err() {
            readable(principal, &read, &COUNT, row.org_id, || not_found(id)).await?;
        }
        load(&read, row).await
    }

    pub(crate) async fn list_counts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        status: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Count>, Error> {
        let scope =
            principal.scope(&COUNT, count::Model::ORG_ID, None::<Col<count::Model, Uuid>>)?;
        let db = tenant.db();
        let read = db.read();
        let mut select = read.find::<count::Model>().filter(scope);
        if let Some(org) = org {
            select = select.filter(count::Model::ORG_ID.eq(org));
        }
        if let Some(status) = status {
            select = select.filter(count::Model::STATUS.eq(status.to_owned()));
        }
        let found = select.page(count::Model::ID, page).await?;
        let mut data = Vec::with_capacity(found.data.len());
        for row in found.data {
            data.push(load(&read, row).await?);
        }
        Ok(Page { data, pagination: found.pagination })
    }

    async fn lock_count(
        &self,
        transaction: &TenantTx,
        principal: &Principal,
        id: Uuid,
        permission: &autoxide_kernel::access::ScopedPermission,
    ) -> Result<count::Model, Error> {
        let row = transaction
            .find::<count::Model>()
            .filter(count::Model::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        readable(principal, transaction, &COUNT, row.org_id, || not_found(id)).await?;
        writable(principal, transaction, permission, row.org_id).await?;
        Ok(row)
    }

    /// Nhập (hay sửa) số đếm của các biến thể; mỗi dòng lưu `on_hand` lúc này làm số kỳ vọng.
    pub(crate) async fn record_counts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        lines: Vec<CountedLine>,
    ) -> Result<Count, Error> {
        let mut problems = Vec::new();
        if lines.is_empty() || lines.len() > MAX_LINES {
            problems.push(
                FieldError::new("lines", "length", "must hold 1 to {max} lines")
                    .with_param("max", MAX_LINES),
            );
        }
        for (index, line) in lines.iter().enumerate() {
            if !(0..=MAX_QUANTITY).contains(&line.counted) {
                problems.push(
                    FieldError::new(
                        format!("lines[{index}].counted"),
                        "range",
                        "must be a whole number from 0 to {max}",
                    )
                    .with_param("max", MAX_QUANTITY),
                );
            }
        }
        fail_if_any(problems)?;
        let mut codes: Vec<&str> =
            lines.iter().filter_map(|line| line.reason_code.as_deref()).collect();
        codes.sort_unstable();
        codes.dedup();
        for code in codes {
            self.reasons.ensure(tenant, ADJUSTMENT_REASONS, code).await?;
        }
        let ids: Vec<Uuid> = lines.iter().map(|line| line.variant_id).collect();
        let variants = self.variants(tenant, &ids).await?;
        if let Some(line) = lines
            .iter()
            .find(|line| variants.get(&line.variant_id).is_some_and(|v| !v.track_inventory))
        {
            return Err(errors::not_tracked(line.variant_id));
        }
        let db = tenant.db();
        let lines = &lines;
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let row = self.lock_count(&transaction, principal, id, &COUNT).await?;
            if row.status != status::OPEN {
                return Err(invalid_transition(&row.status, status::OPEN));
            }
            let stamp = now();
            for line in lines {
                let expected = transaction
                    .find::<level::Model>()
                    .filter(level::Model::ORG_ID.eq(row.org_id))
                    .filter(level::Model::VARIANT_ID.eq(line.variant_id))
                    .one()
                    .await?
                    .map_or(0, |level| level.on_hand);
                use count_line::Model as Line;
                transaction
                    .insert(Line {
                        id: Uuid::now_v7(),
                        tenant_id: tenant.id().into(),
                        count_id: row.id,
                        variant_id: line.variant_id,
                        counted: line.counted,
                        expected_at_count: expected,
                        counted_at: stamp,
                        reason_code: line.reason_code.clone(),
                    })
                    .on_conflict_update(
                        [Line::TENANT_ID.key(), Line::COUNT_ID.key(), Line::VARIANT_ID.key()],
                        [
                            Line::COUNTED.updated(),
                            Line::EXPECTED_AT_COUNT.updated(),
                            Line::COUNTED_AT.updated(),
                            Line::REASON_CODE.updated(),
                        ],
                    )
                    .exec()
                    .await?;
            }
            transaction
                .update::<count::Model>()
                .set(count::Model::UPDATED_AT, stamp)
                .filter(count::Model::ID.eq(id))
                .exec()
                .await?;
            let count = load(&transaction, row).await?;
            transaction.commit().await?;
            Ok(count)
        })
        .await
    }

    /// Nhập số đếm từ CSV: cột `sku` (hay mã vạch), `counted`, `reason_code` (tuỳ chọn); dòng đầu là
    /// tiêu đề. Lỗi gom theo dòng, báo một lần.
    pub(crate) async fn import_counts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        csv: &str,
    ) -> Result<Count, Error> {
        let rows = autoxide_kernel::unstable::csv::read(csv, MAX_LINES + 1).map_err(|error| {
            Error::validation(vec![
                FieldError::new("csv", "format", "is not a valid CSV file: {problem}")
                    .with_param("problem", error.to_string()),
            ])
        })?;
        let Some((header, body)) = rows.split_first() else {
            return Err(Error::validation(vec![FieldError::new("csv", "required", "has no rows")]));
        };
        let column =
            |name: &str| header.iter().position(|cell| cell.trim().eq_ignore_ascii_case(name));
        let (Some(code_at), Some(counted_at)) = (column("sku"), column("counted")) else {
            return Err(Error::validation(vec![FieldError::new(
                "csv",
                "header",
                "needs the columns `sku` and `counted` (and optionally `reason_code`)",
            )]));
        };
        let reason_at = column("reason_code");
        let mut problems = Vec::new();
        let mut lines = Vec::with_capacity(body.len());
        for (index, row) in body.iter().enumerate() {
            let line_number = index + 2;
            let cell = |at: usize| row.get(at).map(|cell| cell.trim()).unwrap_or_default();
            let Ok(counted) = cell(counted_at).parse::<i64>() else {
                problems.push(FieldError::new(
                    format!("csv[{line_number}].counted"),
                    "format",
                    "must be a whole number",
                ));
                continue;
            };
            match self.catalog.variant_by_code(tenant, cell(code_at), None).await? {
                Some(variant) => lines.push(CountedLine {
                    variant_id: variant.variant_id,
                    counted,
                    reason_code: reason_at
                        .map(|at| cell(at).to_owned())
                        .filter(|code| !code.is_empty()),
                }),
                None => problems.push(FieldError::new(
                    format!("csv[{line_number}].sku"),
                    "not_found",
                    "no variant has this SKU or barcode",
                )),
            }
        }
        fail_if_any(problems)?;
        self.record_counts(tenant, principal, id, lines).await
    }

    /// Áp dụng phiếu: mỗi dòng lệch thành một dòng sổ `count` (lý do của dòng, mặc định
    /// `count_variance`) cộng vào `on_hand` hiện tại. Cần `inventory.adjust` ở kho.
    pub(crate) async fn apply_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Count, Error> {
        self.reasons.ensure(tenant, ADJUSTMENT_REASONS, DEFAULT_REASON).await?;
        // Cờ lô của các biến thể đã đếm: hỏi `Catalog` TRƯỚC transaction.
        let ids: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<count_line::Model>()
            .filter(count_line::Model::COUNT_ID.eq(id))
            .all()
            .await?
            .into_iter()
            .map(|line| line.variant_id)
            .collect();
        let lot_tracked: Vec<Uuid> = if ids.is_empty() {
            Vec::new()
        } else {
            self.variants(tenant, &ids)
                .await?
                .into_values()
                .filter(|variant| variant.lot_tracked)
                .map(|variant| variant.variant_id)
                .collect()
        };
        let lot_tracked = &lot_tracked;
        let db = tenant.db();
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let row = self.lock_count(&transaction, principal, id, &ADJUST).await?;
            if row.status != status::OPEN {
                return Err(invalid_transition(&row.status, status::APPLIED));
            }
            let lines = load(&transaction, row.clone()).await?.lines;
            let mut keyed = Vec::new();
            for line in &lines {
                let difference = line.counted - line.expected_at_count;
                if difference != 0 {
                    keyed.push((
                        stock::level_id(&transaction, tenant, row.org_id, line.variant_id).await?,
                        line,
                        difference,
                    ));
                }
            }
            keyed.sort_by_key(|(level, _, _)| *level);
            let mut touched = Touched::default();
            for (_, line, difference) in &keyed {
                let new = NewMovement {
                    org: row.org_id,
                    variant: line.variant_id,
                    kind: MovementKind::Count,
                    quantity: *difference,
                    touches_available: true,
                    unit_cost: None,
                    lot_id: None,
                    reason_code: Some(
                        line.reason_code.clone().unwrap_or_else(|| DEFAULT_REASON.to_owned()),
                    ),
                    note: row.number.clone(),
                    source_type: "count",
                    source_id: row.id,
                    actor: Some(principal.user_id()),
                };
                if *difference < 0 {
                    // Thiếu: trừ lô hết hạn trước (biến thể theo dõi lô), giữ tổng lô ≤ `on_hand`.
                    let tracking = crate::lots::Tracking {
                        lot_tracked: lot_tracked.contains(&line.variant_id),
                        serial_status: "written_off",
                        ..crate::lots::Tracking::default()
                    };
                    crate::lots::record_out(&transaction, tenant, &mut touched, new, &tracking)
                        .await?;
                } else {
                    // Thừa: thành hàng không gắn lô (không biết lô của hàng đếm thừa).
                    stock::record(&transaction, tenant, &mut touched, new).await?;
                }
            }
            let stamp = now();
            let row = transaction
                .update::<count::Model>()
                .set(count::Model::STATUS, status::APPLIED.to_owned())
                .set(count::Model::APPLIED_AT, Some(stamp))
                .set(count::Model::UPDATED_AT, stamp)
                .filter(count::Model::ID.eq(id))
                .returning()
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| not_found(id))?;
            let count = load(&transaction, row).await?;
            let actor = Actor::from(principal);
            let after = events::CountSnapshot {
                id: count.row.id,
                number: count.row.number.clone(),
                org_id: count.row.org_id,
                differences: keyed
                    .iter()
                    .map(|(_, line, difference)| events::CountDifference {
                        variant_id: line.variant_id,
                        difference: *difference,
                    })
                    .collect(),
            };
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    actor,
                    Some(format!("inventory.count:{id}")),
                    &events::CountApplied(Change::created(after)),
                )
                .await?;
            stock::publish(&transaction, tenant, &self.outbox, &actor, touched).await?;
            transaction.commit().await?;
            Ok(count)
        })
        .await
    }

    pub(crate) async fn cancel_count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Count, Error> {
        let transaction = tenant.db().begin_write().await?;
        let row = self.lock_count(&transaction, principal, id, &COUNT).await?;
        if row.status != status::OPEN {
            return Err(invalid_transition(&row.status, status::CANCELLED));
        }
        let row = transaction
            .update::<count::Model>()
            .set(count::Model::STATUS, status::CANCELLED.to_owned())
            .set(count::Model::UPDATED_AT, now())
            .filter(count::Model::ID.eq(id))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| not_found(id))?;
        let count = load(&transaction, row).await?;
        transaction.commit().await?;
        Ok(count)
    }
}
