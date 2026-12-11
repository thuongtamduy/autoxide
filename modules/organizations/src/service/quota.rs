//! Hạn mức số nút (`organizations.units`, cùng mức theo loại `organizations.units.<loại>`): phần của `OrgService`,
//! tách khỏi `service.rs` cho file ngắn.
//!
//! Mỗi lần nút BẮT ĐẦU được tính (tạo, bỏ lưu trữ, đổi sang loại khác) là một lần giữ chỗ với mã riêng của lần đó:
//! tạo dùng `organizations.unit:<id>`, các lần sau `organizations.unit:<id>:<slot>` với `slot` mới sinh. Dòng nút
//! nhớ `slot` đang tính (`quota_slot` cho mức chung, `type_slot` cho mức theo loại), ghi CÙNG transaction với thay
//! đổi; lệnh thôi tính (lưu trữ, đổi loại) trả đúng mã đọc được trong transaction của nó.
//!
//! Vì sao không dùng một mã cố định cho mỗi nút: `reserve` idempotent theo mã, nên hai lệnh song song trên cùng nút
//! (vd lưu trữ và bỏ lưu trữ) dùng chung một chỗ giữ — lệnh này "giữ" chỗ đã có của lệnh kia (không giữ gì thêm), rồi
//! lệnh kia trả nó: nút hoạt động mà không tốn hạn mức. Mã riêng mỗi lần thì mỗi lệnh chỉ trả chỗ của chính nó, hay
//! chỗ mà dòng nút (đọc khi đã khoá) nói là đang tính.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgTree, TenantContext};
use autoxide_kernel::unstable::entitlement::Limit;
use autoxide_kernel::unstable::tenancy::root_immutable;
use uuid::Uuid;

use super::{OrgService, UnitRow, at, find, find_type, hidden};
use crate::api::UnitStatus;
use crate::permissions::UNITS_WRITE;

/// Hạn mức số nút tổ chức: mọi nút trừ gốc, trừ nút đã lưu trữ.
pub(crate) const UNITS_LIMIT: Limit = Limit::count(
    "organizations.units",
    "Organization units a tenant can have, besides its root (archived units do not count).",
)
// Gói đặt thêm được mức theo loại nút: `organizations.units.<loại>`.
.per("unit type");

/// Mã giữ chỗ của một lần tính nút `id`; `slot` `None`: lần tính từ lúc tạo nút.
pub(super) fn slot_reference(id: Uuid, slot: Option<Uuid>) -> String {
    match slot {
        None => format!("organizations.unit:{id}"),
        Some(slot) => format!("organizations.unit:{id}:{slot}"),
    }
}

/// Chỗ một lệnh vừa giữ cho nút `id`, loại `unit_type`, mã của lần `slot` (chỉ lệnh này dùng mã đó).
pub(super) struct Held {
    pub id: Uuid,
    pub unit_type: String,
    pub slot: Uuid,
}

impl Held {
    fn new(id: Uuid, unit_type: String) -> Self {
        Held { id, unit_type, slot: Uuid::now_v7() }
    }

    fn reference(&self) -> String {
        slot_reference(self.id, Some(self.slot))
    }
}

/// Nút có đang được tính vào hạn mức không: mọi nút trừ gốc và nút lưu trữ.
pub(super) fn counted(row: &UnitRow) -> bool {
    row.parent_id.is_some() && row.status != UnitStatus::Archived.as_str()
}

/// Xác nhận sau commit: chỗ giữ đã mất (`limit_hold_missing`) không phải lỗi của lệnh. Mã là của riêng lần tính này,
/// nên chỉ mất khi một lệnh sau đã thôi tính nút (lưu trữ, đổi loại) và trả nó — đúng — hay chỗ giữ quá hạn, khi đó
/// job đối soát đếm lại. Báo lỗi ở đây sẽ nói "hỏng" cho một thay đổi đã ghi.
fn settled(result: Result<(), Error>, reference: &str) -> Result<(), Error> {
    match result {
        Err(error) if error.code() == "limit_hold_missing" => {
            tracing::warn!(reference, "organization unit limit hold gone before confirm");
            Ok(())
        }
        other => other,
    }
}

/// Gộp kết quả của hai lời gọi hạn mức đã CHẠY CẢ HAI (chỗ chung và chỗ theo loại): lỗi đầu tiên được trả, lỗi thứ hai
/// ghi log. Dừng ở lỗi đầu (`?`) thì lời gọi sau bị bỏ: chỗ theo loại không được xác nhận (hết hạn, đếm thiếu) hay chỗ
/// loại cũ không được trả (đếm đôi).
fn both(first: Result<(), Error>, second: Result<(), Error>) -> Result<(), Error> {
    match (first, second) {
        (Err(first), Err(second)) => {
            tracing::warn!(code = second.code(), "second organization unit limit call failed too");
            Err(first)
        }
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    }
}

/// Kết quả xác nhận / trả chỗ SAU lệnh ghi: chỉ ghi log. Lệnh đã commit thì báo lỗi sẽ nói "hỏng" cho thay đổi đã
/// ghi; lệnh hỏng thì lỗi trả chỗ không được che lỗi nghiệp vụ của nó. Chỗ lệch (giữ thừa, chưa xác nhận) do job đối
/// soát của gói sửa; chỗ chưa xác nhận tự hết hạn.
pub(super) fn after_write(tenant: &TenantContext, unit: Uuid, result: Result<(), Error>) {
    if let Err(error) = result {
        tracing::warn!(
            tenant_id = %tenant.id(),
            unit_id = %unit,
            code = error.code(),
            "organization unit limit hold not settled; reconcile fixes it"
        );
    }
}

impl OrgService {
    /// Giữ chỗ hạn mức cho một nút loại `unit_type`: chỗ chung rồi chỗ theo loại, cùng mã; loại hết chỗ thì trả lại
    /// chỗ chung.
    pub(super) async fn hold(
        &self,
        tenant: &TenantContext,
        unit_type: &str,
        reference: &str,
    ) -> Result<(), Error> {
        let entitlements = &self.entitlements;
        entitlements.reserve(tenant.id(), &UNITS_LIMIT, 1, reference).await?;
        let part =
            entitlements.reserve_part(tenant.id(), &UNITS_LIMIT, unit_type, 1, reference).await;
        if let Err(error) = part {
            // Lỗi cần báo là lỗi giữ chỗ theo loại (vd `limit_exceeded`); trả chỗ chung hỏng thì chỉ ghi log — chỗ đó
            // chưa xác nhận nên tự hết hạn.
            if let Err(released) = entitlements.release(tenant.id(), &UNITS_LIMIT, reference).await
            {
                tracing::warn!(
                    tenant_id = %tenant.id(),
                    code = released.code(),
                    "general limit hold not given back after the unit type was refused"
                );
            }
            return Err(error);
        }
        Ok(())
    }

    /// Chỗ đã giữ thành vĩnh viễn (nút đã ghi).
    pub(super) async fn keep(
        &self,
        tenant: &TenantContext,
        unit_type: &str,
        reference: &str,
    ) -> Result<(), Error> {
        let entitlements = &self.entitlements;
        let general = entitlements.confirm(tenant.id(), &UNITS_LIMIT, reference).await;
        let part = entitlements.confirm_part(tenant.id(), &UNITS_LIMIT, unit_type, reference).await;
        both(settled(general, reference), settled(part, reference))
    }

    /// Trả lại chỗ chung và chỗ theo loại cùng mã (lệnh hỏng).
    pub(super) async fn give_back(
        &self,
        tenant: &TenantContext,
        unit_type: &str,
        reference: &str,
    ) -> Result<(), Error> {
        let general = self.entitlements.release(tenant.id(), &UNITS_LIMIT, reference).await;
        let part =
            self.entitlements.release_part(tenant.id(), &UNITS_LIMIT, unit_type, reference).await;
        both(general, part)
    }

    /// Giữ chỗ chung và theo loại cho lần bỏ lưu trữ nút `id`.
    pub(super) async fn hold_revival(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        unit_type: String,
    ) -> Result<Held, Error> {
        let held = Held::new(id, unit_type);
        self.hold(tenant, &held.unit_type, &held.reference()).await?;
        Ok(held)
    }

    /// Kết thúc lần bỏ lưu trữ: `row` là nút sau lệnh (lệnh hỏng: `None`). Dòng nút mang `slot` của lần này thì
    /// lệnh đã ghi — xác nhận; không thì trả chỗ (của riêng lệnh này).
    pub(super) async fn settle_revival(
        &self,
        tenant: &TenantContext,
        held: &Held,
        row: Option<&UnitRow>,
    ) -> Result<(), Error> {
        let reference = held.reference();
        if row.is_some_and(|row| row.quota_slot == Some(held.slot)) {
            self.keep(tenant, &held.unit_type, &reference).await
        } else {
            self.give_back(tenant, &held.unit_type, &reference).await
        }
    }

    /// Nút `row` (đọc trong transaction vừa commit) thôi được tính: trả chỗ chung và chỗ theo loại nó đang giữ.
    pub(super) async fn release_counted(
        &self,
        tenant: &TenantContext,
        row: &UnitRow,
    ) -> Result<(), Error> {
        let general = slot_reference(row.id, row.quota_slot);
        let general = self.entitlements.release(tenant.id(), &UNITS_LIMIT, &general).await;
        let part = slot_reference(row.id, row.type_slot);
        let part =
            self.entitlements.release_part(tenant.id(), &UNITS_LIMIT, &row.unit_type, &part).await;
        both(general, part)
    }

    /// Trước khi đổi loại nút `id` sang `unit_type`: nút đang được tính và đổi thật thì kiểm quyền và loại đích (lệnh
    /// sai bị từ chối trước khi đụng hạn mức), rồi giữ chỗ theo loại mới. Chỗ chung không đổi. `None`: không cần giữ
    /// (nút không được tính, hay cùng loại); transaction ghi kiểm lại trên bản đã khoá.
    pub(super) async fn hold_retype(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        unit_type: &str,
    ) -> Result<Option<Held>, Error> {
        // Bản mới nhất, không phải bản sao đọc có thể trễ (trễ thì xét sai loại / trạng thái, giữ thừa hay thiếu).
        let current = find(&tenant.db().read_latest(), id).await?;
        if !counted(&current) || current.unit_type == unit_type {
            return Ok(None);
        }
        let transaction = tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant.id()).await?;
        let checked = check_retype(&transaction, principal, id, unit_type).await;
        // Transaction chỉ để đọc và kiểm: bỏ tường minh, không chờ drop.
        transaction.rollback().await?;
        checked?;
        let held = Held::new(id, unit_type.to_owned());
        let reference = held.reference();
        self.entitlements.reserve_part(tenant.id(), &UNITS_LIMIT, unit_type, 1, &reference).await?;
        Ok(Some(held))
    }

    /// Kết thúc lần đổi loại: `change` là (nút trước, nút sau) khi lệnh ghi được. Dòng nút sau mang `slot` của lần
    /// này: xác nhận chỗ loại mới, trả chỗ loại cũ mà dòng trước nói là đang tính. Không thì trả chỗ vừa giữ.
    pub(super) async fn settle_retype(
        &self,
        tenant: &TenantContext,
        held: &Held,
        change: Option<(&UnitRow, &UnitRow)>,
    ) -> Result<(), Error> {
        let reference = held.reference();
        let entitlements = &self.entitlements;
        match change {
            Some((before, after)) if after.type_slot == Some(held.slot) => {
                let kept = entitlements
                    .confirm_part(tenant.id(), &UNITS_LIMIT, &held.unit_type, &reference)
                    .await;
                let old = slot_reference(before.id, before.type_slot);
                let released = entitlements
                    .release_part(tenant.id(), &UNITS_LIMIT, &before.unit_type, &old)
                    .await;
                both(settled(kept, &reference), released)
            }
            _ => {
                entitlements
                    .release_part(tenant.id(), &UNITS_LIMIT, &held.unit_type, &reference)
                    .await
            }
        }
    }
}

/// Kiểm lệnh đổi loại nút `id` sang `unit_type` trong `transaction` (đã khoá cây): quyền ghi tại nút, không phải gốc,
/// loại đích có trong khách. Trả dòng nút.
pub(super) async fn check_retype(
    transaction: &autoxide_kernel::db::TenantTx,
    principal: &Principal,
    id: Uuid,
    unit_type: &str,
) -> Result<UnitRow, Error> {
    let row = find(transaction, id).await?;
    hidden(principal.require_at(transaction, &UNITS_WRITE, at(id)).await, id)?;
    // `_unlocked`: dòng gốc đã khoá độc quyền (xem đầu `service.rs`).
    principal.require_write_at_unlocked(transaction, &UNITS_WRITE, at(id)).await?;
    if row.parent_id.is_none() {
        return Err(root_immutable());
    }
    find_type(transaction, unit_type).await?;
    Ok(row)
}

/// Nút đổi (trạng thái, loại) giữa lúc lệnh giữ chỗ và lúc lệnh ghi: chỗ đã giữ không còn khớp.
pub(super) fn unit_changed(id: Uuid) -> Error {
    Error::conflict(
        "organizations.unit_changed",
        "The unit `{id}` changed while your request ran (another request archived, reactivated or retyped it). \
         Get it again and retry.",
    )
    .with_param("id", id)
}
