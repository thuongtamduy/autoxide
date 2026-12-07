//! Chia kiện và tách vận đơn (giao một phần) — chỉ khi vận đơn còn `pending` (chưa đặt hãng).

use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::Money;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::api::{ShipmentStatus, events as names};
use crate::entity::{ParcelRow, ShipmentItemRow, ShipmentRow};
use crate::errors;
use crate::permissions::SHIPMENTS_MANAGE;
use crate::service::{ShippingService, now};
use crate::settings::writable;
use crate::shipments::{
    ParcelInput, ShipmentView, Source, StatusUpdate, invalid, lock_shipment, status_of,
};

impl ShippingService {
    /// Chia lại kiện (chỉ khi `pending`): mỗi kiện cân nặng, kích thước và các dòng nằm trong nó.
    pub(crate) async fn put_parcels(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        parcels: Vec<ParcelInput>,
    ) -> Result<ShipmentView, Error> {
        let mut problems = Vec::new();
        if parcels.is_empty() {
            problems.push(FieldError::new("parcels", "required", "list at least one parcel"));
        }
        for (index, input) in parcels.iter().enumerate() {
            if input.weight_grams <= 0 {
                problems.push(FieldError::new(
                    format!("parcels[{index}].weight_grams"),
                    "range",
                    "must be more than 0",
                ));
            } else if input.weight_grams > crate::api::MAX_PARCEL_WEIGHT_GRAMS {
                problems.push(
                    FieldError::new(
                        format!("parcels[{index}].weight_grams"),
                        "range",
                        "must be 1 to {max}",
                    )
                    .with_param("max", crate::api::MAX_PARCEL_WEIGHT_GRAMS),
                );
            }
            crate::limits::check_sides(
                &mut problems,
                &format!("parcels[{index}]"),
                [input.length_mm, input.width_mm, input.height_mm],
            );
        }
        // Mọi kiện cộng lại cũng không vượt trần một lần giao: hãng nhận tổng không tràn.
        if problems.is_empty() {
            let total = parcels.iter().map(|input| i128::from(input.weight_grams)).sum();
            crate::limits::within_load(total)?;
        }
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let row = lock_shipment(&transaction, id).await?;
        writable(principal, &transaction, &SHIPMENTS_MANAGE, row.org_id, || {
            errors::shipment_not_found(id)
        })
        .await?;
        if status_of(&row) != ShipmentStatus::Pending {
            return Err(errors::already_booked());
        }
        let items = transaction
            .find::<ShipmentItemRow>()
            .filter(ShipmentItemRow::SHIPMENT_ID.eq(id))
            .all()
            .await?;
        let mut placed: BTreeMap<String, Uuid> = BTreeMap::new();
        transaction.delete::<ParcelRow>().filter(ParcelRow::SHIPMENT_ID.eq(id)).exec().await?;
        let mut first = None;
        for (index, input) in parcels.iter().enumerate() {
            let parcel_id = Uuid::now_v7();
            first.get_or_insert(parcel_id);
            transaction
                .insert(ParcelRow {
                    id: parcel_id,
                    tenant_id: TenantKey::new(tenant.id()),
                    shipment_id: id,
                    position: i32::try_from(index + 1).unwrap_or(i32::MAX),
                    weight_grams: input.weight_grams,
                    length_mm: input.length_mm,
                    width_mm: input.width_mm,
                    height_mm: input.height_mm,
                    tracking_number: None,
                })
                .exec()
                .await?;
            for key in &input.items {
                placed.insert(key.clone(), parcel_id);
            }
        }
        for item in items {
            let parcel = placed.get(&item.order_line_key).copied().or(first);
            transaction
                .update::<ShipmentItemRow>()
                .set(ShipmentItemRow::PARCEL_ID, parcel)
                .filter(ShipmentItemRow::ID.eq(item.id))
                .exec()
                .await?;
        }
        let view = self.view_of(&transaction, row).await?;
        transaction.commit().await?;
        Ok(view)
    }

    /// Tách các dòng `lines` (khoá dòng → số lượng) của vận đơn `pending` sang vận đơn mới (giao
    /// một phần). Vận đơn mới có `request_key` = `<khoá cũ>/split-<n>`.
    pub(crate) async fn split(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        lines: BTreeMap<String, i64>,
    ) -> Result<ShipmentView, Error> {
        let transaction = tenant.db().begin_write().await?;
        let row = lock_shipment(&transaction, id).await?;
        writable(principal, &transaction, &SHIPMENTS_MANAGE, row.org_id, || {
            errors::shipment_not_found(id)
        })
        .await?;
        if status_of(&row) != ShipmentStatus::Pending {
            return Err(errors::already_booked());
        }
        let items = transaction
            .find::<ShipmentItemRow>()
            .filter(ShipmentItemRow::SHIPMENT_ID.eq(id))
            .all()
            .await?;
        let mut problems = Vec::new();
        let mut moving_total = 0i64;
        let total: i64 = items.iter().map(|item| item.quantity).sum();
        for (key, quantity) in &lines {
            let have: i64 = items
                .iter()
                .filter(|item| &item.order_line_key == key)
                .map(|item| item.quantity)
                .sum();
            if *quantity <= 0 || *quantity > have {
                problems.push(
                    FieldError::new(format!("lines.{key}"), "range", "must be 1 to {max}")
                        .with_param("max", have),
                );
            } else {
                // Chỉ cộng số hợp lệ (≤ số đang có): số ngoài khoảng do client gửi làm tràn (PT-5).
                moving_total = moving_total.saturating_add(*quantity);
            }
        }
        if lines.is_empty() || moving_total >= total {
            problems.push(FieldError::new("lines", "split", "move some, not all, of the items"));
        }
        invalid(problems)?;
        let siblings = transaction
            .find::<ShipmentRow>()
            .filter(ShipmentRow::ORDER_ID.eq(row.order_id))
            .count()
            .await?;
        let at = now();
        // Khai giá (bảo hiểm của hãng) chia theo số món: vận đơn mới nhận phần của số món chuyển đi, vận đơn gốc giữ
        // phần còn lại — tổng giữ nguyên, không khai hai lần cho cùng món hàng. Dòng hàng không mang giá nên chia
        // theo số lượng.
        let declared = Money::from_columns(row.declared_value_minor, &row.currency)?;
        let moving_share = u64::try_from(moving_total).unwrap_or(0);
        let staying_share = u64::try_from(total.saturating_sub(moving_total)).unwrap_or(0);
        let shares = declared.allocate(&[staying_share, moving_share])?;
        let (staying_value, moving_value) = match shares.as_slice() {
            [staying, moving] => (staying.minor(), moving.minor()),
            _ => (row.declared_value_minor, 0),
        };
        let mut new_row = row.clone();
        new_row.id = Uuid::now_v7();
        new_row.declared_value_minor = moving_value;
        new_row.request_key =
            format!("{}/split-{siblings}", row.request_key).chars().take(100).collect();
        new_row.request_fingerprint = sha256(&format!("split:{}:{siblings}", row.id));
        new_row.created_at = at;
        new_row.updated_at = at;
        new_row.status_at = at;
        // COD ở lại vận đơn gốc: số tiền thu hộ do `orders` quyết, tách hàng không chia tiền.
        new_row.cod_minor = None;
        new_row.cod_status = "none".to_owned();
        transaction.insert(new_row.clone()).exec().await?;
        let parcel_id = Uuid::now_v7();
        // Cân kiện tách ra ≤ cân của vận đơn gốc (đã kiểm trần lúc tạo): tính `i128`, so trần.
        let mut weight = 0i128;
        // Cân chuyển đi theo kiện gốc chứa món hàng (dòng chưa gán kiện: kiện đầu), để trừ khỏi kiện đó.
        let mut moved_from: BTreeMap<Option<Uuid>, i128> = BTreeMap::new();
        for item in items {
            let Some(moving) = lines.get(&item.order_line_key).copied() else { continue };
            let take = moving.min(item.quantity);
            let moved = i128::from(item.weight_grams.unwrap_or(0).max(0)) * i128::from(take);
            weight += moved;
            *moved_from.entry(item.parcel_id).or_default() += moved;
            let mut copy = item.clone();
            copy.id = Uuid::now_v7();
            copy.shipment_id = new_row.id;
            copy.parcel_id = Some(parcel_id);
            copy.quantity = take;
            transaction.insert(copy).exec().await?;
            if take == item.quantity {
                transaction
                    .delete::<ShipmentItemRow>()
                    .filter(ShipmentItemRow::ID.eq(item.id))
                    .exec()
                    .await?;
            } else {
                transaction
                    .update::<ShipmentItemRow>()
                    .set(ShipmentItemRow::QUANTITY, item.quantity - take)
                    .filter(ShipmentItemRow::ID.eq(item.id))
                    .exec()
                    .await?;
            }
        }
        // Kiện của vận đơn gốc nhẹ đi đúng phần hàng chuyển đi (tối thiểu 1 g: kiện còn hàng), và khai giá còn lại.
        let parcels = transaction
            .find::<ParcelRow>()
            .filter(ParcelRow::SHIPMENT_ID.eq(id))
            .order_asc(ParcelRow::POSITION)
            .all()
            .await?;
        let first_parcel = parcels.first().map(|parcel| parcel.id);
        for parcel in &parcels {
            let mut moved = moved_from.get(&Some(parcel.id)).copied().unwrap_or(0);
            if Some(parcel.id) == first_parcel {
                moved += moved_from.get(&None).copied().unwrap_or(0);
            }
            if moved == 0 {
                continue;
            }
            let left = (i128::from(parcel.weight_grams) - moved).max(1);
            transaction
                .update::<ParcelRow>()
                .set(ParcelRow::WEIGHT_GRAMS, crate::limits::within_load(left)?)
                .filter(ParcelRow::ID.eq(parcel.id))
                .exec()
                .await?;
        }
        transaction
            .update::<ShipmentRow>()
            .set(ShipmentRow::DECLARED_VALUE_MINOR, staying_value)
            .filter(ShipmentRow::ID.eq(id))
            .exec()
            .await?;
        transaction
            .insert(ParcelRow {
                id: parcel_id,
                tenant_id: TenantKey::new(tenant.id()),
                shipment_id: new_row.id,
                position: 1,
                weight_grams: crate::limits::within_load(weight)?,
                length_mm: None,
                width_mm: None,
                height_mm: None,
                tracking_number: None,
            })
            .exec()
            .await?;
        self.add_event(
            &transaction,
            tenant,
            new_row.id,
            &StatusUpdate {
                event_key: "created".to_owned(),
                status: ShipmentStatus::Pending,
                carrier_status: String::new(),
                occurred_at: at,
                note: format!("split from {}", row.id),
                source: Source::Staff,
            },
        )
        .await?;
        self.emit(
            &transaction,
            tenant,
            Actor::user(principal.user_id()),
            &[names::SHIPMENT_CREATED],
            None,
            &new_row,
        )
        .await?;
        let view = self.view_of(&transaction, new_row).await?;
        transaction.commit().await?;
        Ok(view)
    }
}
