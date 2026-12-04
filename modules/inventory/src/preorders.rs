//! Hàng đặt trước (bước 42 mục 7).
//!
//! - Suất: biến thể `sale_mode = preorder` có `preorder_limit` (của `catalog`) thì tổng đang giữ / đã
//!   xác nhận không vượt giới hạn. Tăng `reserved` của `inventory_preorder_counters` bằng MỘT câu
//!   `UPDATE … WHERE reserved + q <= limit` (`adjust` của `db` với trần là giới hạn) — không đọc rồi ghi,
//!   nên 100 người đặt cùng lúc giới hạn 10 thì đúng 10 người được (`inventory.preorder_sold_out`).
//!   Trả chỗ thì trừ lại.
//! - Hàng về (nhập, chuyển đến, trả về, điều chỉnh tăng): job `inventory.allocate_preorders` chia
//!   tồn mới cho các dòng đặt trước của dòng tồn đó **theo thứ tự đặt** (ID dòng UUIDv7), cộng
//!   `allocated_quantity` và phát `inventory.preorder_allocated` từng phần để `orders` chuyển đơn sang
//!   chuẩn bị hàng. Job tính lại từ trạng thái nên chạy lại (event nhập kho đến lại) không chia hai lần.

use std::sync::Arc;

use autoxide_kernel::db::{Bounds, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::ReservationStatus;
use crate::entity::{level, preorder_counter, reservation, reservation_line};
use crate::events;
use crate::service::{InventoryService, now};
use autoxide_kernel::event::Change;

pub(crate) const ALLOCATE_PREORDERS: &str = "inventory.allocate_preorders";

/// Payload của job chia hàng về cho một dòng tồn.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct AllocatePreorders {
    pub level_id: Uuid,
}

impl Job for AllocatePreorders {
    const KIND: &'static str = ALLOCATE_PREORDERS;
}

/// Lỗi `inventory.preorder_sold_out`.
pub(crate) fn sold_out(variant: Uuid) -> Error {
    Error::conflict(
        "inventory.preorder_sold_out",
        "The pre-order places of variant `{variant_id}` are all taken.",
    )
    .with_param("variant_id", variant)
}

/// Lấy `quantity` suất đặt trước của biến thể `variant` (giới hạn `limit`, chép từ `catalog` mỗi
/// lần). Hết suất → `inventory.preorder_sold_out`.
pub(crate) async fn take(
    transaction: &TenantTx,
    tenant: &TenantContext,
    variant: Uuid,
    limit: i64,
    quantity: i64,
) -> Result<(), Error> {
    use preorder_counter::Model as Counter;
    transaction
        .insert(Counter {
            id: Uuid::now_v7(),
            tenant_id: tenant.id().into(),
            variant_id: variant,
            reserved: 0,
            preorder_limit: limit,
            updated_at: now(),
        })
        .on_conflict_do_nothing([Counter::TENANT_ID.key(), Counter::VARIANT_ID.key()])
        .exec()
        .await?;
    transaction
        .update::<Counter>()
        .set(Counter::PREORDER_LIMIT, limit)
        .set(Counter::UPDATED_AT, now())
        .filter(Counter::VARIANT_ID.eq(variant))
        .exec()
        .await?;
    let changed = transaction
        .update::<Counter>()
        .adjust(Counter::RESERVED, quantity, Bounds::new(0, limit.max(0)))
        .filter(Counter::VARIANT_ID.eq(variant))
        .exec()
        .await?;
    if changed == 0 {
        return Err(sold_out(variant));
    }
    Ok(())
}

/// Trả `quantity` suất (huỷ, hết hạn). Biến thể không giới hạn suất thì không có bộ đếm: không làm gì.
pub(crate) async fn give_back(
    transaction: &TenantTx,
    variant: Uuid,
    quantity: i64,
) -> Result<(), Error> {
    use preorder_counter::Model as Counter;
    transaction
        .update::<Counter>()
        .adjust(Counter::RESERVED, -quantity, Bounds::NON_NEGATIVE)
        .filter(Counter::VARIANT_ID.eq(variant))
        .exec()
        .await?;
    Ok(())
}

/// Xếp job chia hàng về cho dòng tồn `level` khi nó có dòng đặt trước đang chờ (gọi trong transaction
/// của biến động làm tăng `on_hand`). Job tính lại từ trạng thái nên xếp thừa cũng không sao.
pub(crate) async fn schedule(
    transaction: &TenantTx,
    tenant: &TenantContext,
    level: Uuid,
) -> Result<(), Error> {
    use reservation_line::Model as Line;
    let waiting = transaction
        .find::<Line>()
        .filter(Line::LEVEL_ID.eq(level))
        .filter(Line::PREORDERED.eq(true))
        .filter(
            Line::ALLOCATED_QUANTITY
                .expr()
                .lt(Line::QUANTITY.expr() - Line::RELEASED_QUANTITY.expr()),
        )
        .one()
        .await?;
    if waiting.is_some() {
        JobQueue::new("inventory")
            .enqueue(
                transaction,
                tenant,
                &AllocatePreorders { level_id: level },
                EnqueueOptions::default(),
            )
            .await?;
    }
    Ok(())
}

impl InventoryService {
    /// Chia hàng hiện có của dòng tồn `level_id` cho các dòng đặt trước đang chờ, theo thứ tự đặt.
    /// Trả số đơn vị vừa chia.
    pub(crate) async fn allocate_preorders(
        &self,
        tenant: &TenantContext,
        level_id: Uuid,
    ) -> Result<i64, Error> {
        let db = tenant.db();
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let Some(level) = transaction
                .find::<level::Model>()
                .filter(level::Model::ID.eq(level_id))
                .for_update()
                .one()
                .await?
            else {
                return Ok(0);
            };
            let open: Vec<Uuid> = transaction
                .find::<reservation::Model>()
                .filter(reservation::Model::STATUS.is_in([
                    ReservationStatus::Held.as_str().to_owned(),
                    ReservationStatus::Confirmed.as_str().to_owned(),
                ]))
                .all()
                .await?
                .into_iter()
                .map(|row| row.id)
                .collect();
            let lines = transaction
                .find::<reservation_line::Model>()
                .filter(reservation_line::Model::LEVEL_ID.eq(level_id))
                .filter(reservation_line::Model::RESERVATION_ID.is_in(open))
                .order_asc(reservation_line::Model::ID)
                .all()
                .await?;
            let remaining = |line: &reservation_line::Model| {
                line.quantity - line.fulfilled_quantity - line.released_quantity
            };
            // Hàng trong kho đã dành cho dòng thường và cho phần đặt trước đã chia mà chưa xuất.
            let committed: i64 = lines
                .iter()
                .map(|line| {
                    if line.preordered {
                        (line.allocated_quantity - line.fulfilled_quantity).max(0)
                    } else {
                        remaining(line)
                    }
                })
                .sum();
            let mut free = level.on_hand - committed;
            let mut given = 0;
            for line in lines.iter().filter(|line| line.preordered) {
                if free <= 0 {
                    break;
                }
                let open_allocated = (line.allocated_quantity - line.fulfilled_quantity).max(0);
                let need = remaining(line) - open_allocated;
                if need <= 0 {
                    continue;
                }
                let part = need.min(free);
                free -= part;
                given += part;
                transaction
                    .update::<reservation_line::Model>()
                    .set(
                        reservation_line::Model::ALLOCATED_QUANTITY,
                        line.allocated_quantity + part,
                    )
                    .filter(reservation_line::Model::ID.eq(line.id))
                    .exec()
                    .await?;
                let reservation = transaction
                    .find::<reservation::Model>()
                    .filter(reservation::Model::ID.eq(line.reservation_id))
                    .one()
                    .await?;
                let order = reservation.as_ref().map(|row| row.order_id);
                // Đơn vị bán, như mọi event giữ hàng của đơn: luật của nhánh bán thấy hàng đặt trước đã về;
                // kho (nhánh khác) không nhận dữ liệu đơn của nhánh bán.
                let selling = reservation.map(|row| row.selling_org_id);
                let after = events::PreorderSnapshot {
                    reservation_id: line.reservation_id,
                    order_id: order,
                    line_key: line.line_key.clone(),
                    variant_id: line.variant_id,
                    org_id: selling,
                    warehouse_org_id: line.org_id,
                    quantity: part,
                    allocated_quantity: line.allocated_quantity + part,
                };
                self.outbox
                    .record(
                        &transaction,
                        tenant,
                        Actor::system(),
                        Some(format!("inventory.reservation:{}", line.reservation_id)),
                        &events::PreorderAllocated(Change::created(after)),
                    )
                    .await?;
            }
            transaction.commit().await?;
            Ok(given)
        })
        .await
    }
}

pub(crate) struct Allocate(pub Arc<InventoryService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Allocate {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant =
            job.tenant.as_ref().ok_or_else(|| Error::internal("pre-order job without a tenant"))?;
        let payload: AllocatePreorders =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.allocate_preorders(tenant, payload.level_id).await.map(|_| ())
    }
}
