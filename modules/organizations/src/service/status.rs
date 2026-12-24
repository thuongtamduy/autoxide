//! Vòng đời nút (duyệt, tạm khoá, lưu trữ, bỏ lưu trữ): phần của `OrgService`, tách khỏi `service.rs` cho file ngắn.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::root_immutable;
use uuid::Uuid;

use super::quota::{Held, after_write, unit_changed};
use super::{
    OrgService, REASON_MAX, UnitRow, at, find, hidden, invalid_status, not_found, too_long,
};
use crate::api::UnitStatus;
use crate::events::{self, UnitStatusAfter, UnitStatusBefore};
use crate::permissions::{UNITS_MANAGE, UNITS_READ};

impl OrgService {
    /// Đổi trạng thái nút `id`. Chuyển hợp lệ: `pending → active` (duyệt), `pending → archived` (từ chối), `active ↔
    /// suspended`, `active / suspended → archived`, `archived → active`. Gốc không đổi được. Nút bị từ chối trả chỗ hạn
    /// mức như mọi lần lưu trữ; event `organizations.unit_status_changed` mang `before.status = pending` và lý do.
    pub(crate) async fn change_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        status: &str,
        reason: Option<String>,
    ) -> Result<UnitRow, Error> {
        // Hạn mức số nút đếm nút không lưu trữ: bỏ lưu trữ giữ chỗ trước, lưu trữ trả lại sau.
        // Chỉ `archived → active` là bỏ lưu trữ: đích khác từ nút đang lưu trữ sẽ bị `set_status` từ chối nên không
        // giữ chỗ (nếu giữ, hết hạn mức sẽ báo `limit_exceeded` thay vì `invalid_transition`).
        let revived = match status == UnitStatus::Active.as_str() {
            false => None,
            // Bản mới nhất, không phải bản sao đọc có thể trễ: trễ thì nút vừa lưu trữ / vừa bỏ lưu trữ bị xét sai trạng
            // thái, giữ chỗ hạn mức thừa hay thiếu.
            true => find(&tenant.db().read_latest(), id)
                .await
                .ok()
                .filter(|row| row.status == UnitStatus::Archived.as_str())
                .map(|row| row.unit_type),
        };
        let held = match revived {
            None => None,
            Some(unit_type) => {
                // Người gọi không có quyền / lệnh sai bị từ chối trước khi đụng hạn mức, cũng không để lỗi hạn mức che
                // lỗi quyền.
                self.precheck_status(tenant, principal, id, status, reason.as_deref()).await?;
                Some(self.hold_revival(tenant, id, unit_type).await?)
            }
        };
        let changed = self.set_status(tenant, principal, id, status, reason, held.as_ref()).await;
        match (&changed, &held) {
            // Chỗ của lần bỏ lưu trữ này là của riêng nó: lệnh thua (vd hai lệnh bỏ lưu trữ cùng lúc) chỉ trả chỗ của
            // chính mình, không đụng chỗ của bên thắng.
            (_, Some(held)) => {
                after_write(
                    tenant,
                    id,
                    self.settle_revival(tenant, held, changed.as_ref().ok()).await,
                );
            }
            // Lưu trữ: trả đúng chỗ mà dòng nút (đọc trong transaction đã khoá) nói là đang tính.
            (Ok(row), None) if row.status == UnitStatus::Archived.as_str() => {
                after_write(tenant, id, self.release_counted(tenant, row).await);
            }
            _ => {}
        }
        changed
    }

    /// Kiểm đầu vào, quyền và chuyển trạng thái trong `transaction` (đã khoá cây); trả dòng nút trước khi đổi.
    async fn check_status_change(
        transaction: &TenantTx,
        principal: &Principal,
        id: Uuid,
        status: &str,
        reason: Option<&str>,
    ) -> Result<(UnitRow, UnitStatus, Option<String>), Error> {
        let mut problems = Vec::new();
        let target = UnitStatus::parse(status);
        if target.is_none() {
            problems.push(invalid_status("status"));
        }
        let reason = reason.map(str::trim).map(str::to_owned).filter(|reason| !reason.is_empty());
        if reason.as_ref().is_some_and(|reason| reason.chars().count() > REASON_MAX) {
            problems.push(too_long("reason", REASON_MAX));
        }
        let Some(target) = target.filter(|_| problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let before = find(transaction, id).await?;
        hidden(principal.require_at(transaction, &UNITS_READ, at(id)).await, id)?;
        principal.require_at(transaction, &UNITS_MANAGE, at(id)).await?;
        if before.parent_id.is_none() {
            return Err(root_immutable());
        }
        let current = UnitStatus::parse(&before.status).unwrap_or(UnitStatus::Pending);
        let allowed = matches!(
            (current, target),
            (UnitStatus::Pending, UnitStatus::Active | UnitStatus::Archived)
                | (UnitStatus::Active, UnitStatus::Suspended)
                | (UnitStatus::Suspended, UnitStatus::Active)
                | (UnitStatus::Active | UnitStatus::Suspended, UnitStatus::Archived)
                | (UnitStatus::Archived, UnitStatus::Active)
        );
        if !allowed {
            return Err(Error::conflict(
                "organizations.invalid_transition",
                "A unit cannot go from `{from}` to `{to}`. Allowed: pending → active or archived, active ↔ \
                 suspended, active or suspended → archived, archived → active.",
            )
            .with_param("from", current.as_str())
            .with_param("to", target.as_str()));
        }
        // Không có nút còn dùng dưới nút lưu trữ: nút lưu trữ không tính hạn mức và không ghi được, nên nút con còn
        // `active` dưới nó vẫn tính hạn mức mà không làm gì được. Lưu trữ đòi mọi nút con đã lưu trữ (hay đã dời đi) —
        // nút con lưu trữ thì cả nhánh của nó đã lưu trữ, nên chỉ cần xét con trực tiếp; bỏ lưu trữ đòi nút cha không lưu
        // trữ. Cây đã khoá (`OrgTree::lock`) nên không lệnh nào chen thêm nút con giữa lúc xét và lúc ghi.
        if target == UnitStatus::Archived
            && transaction
                .find::<UnitRow>()
                .filter(UnitRow::PARENT_ID.eq(Some(id)))
                .filter(UnitRow::STATUS.ne(UnitStatus::Archived.as_str().to_owned()))
                .exists()
                .await?
        {
            return Err(Error::conflict(
                "organizations.unit_has_children",
                "The unit `{id}` still has child units that are not archived. Archive or move them first.",
            )
            .with_param("id", id));
        }
        if current == UnitStatus::Archived
            && let Some(parent) = before.parent_id
            && find(transaction, parent).await?.status == UnitStatus::Archived.as_str()
        {
            return Err(Error::conflict(
                "organizations.parent_archived",
                "The parent unit `{parent}` is archived. Reactivate it first.",
            )
            .with_param("parent", parent));
        }
        Ok((before, target, reason))
    }

    /// Chạy các kiểm tra của `set_status` mà không ghi gì.
    async fn precheck_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        status: &str,
        reason: Option<&str>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant.id()).await?;
        let checked =
            Self::check_status_change(&transaction, principal, id, status, reason).await.map(drop);
        // Transaction chỉ để đọc và kiểm: bỏ tường minh, không chờ drop.
        transaction.rollback().await?;
        checked
    }

    /// Ghi trạng thái mới. `held`: chỗ đã giữ cho lần bỏ lưu trữ; bỏ lưu trữ thật (nút còn lưu trữ khi đã khoá) mà
    /// chỗ giữ không khớp nút (không giữ, hay giữ cho loại khác vì nút vừa bị đổi) thì 409 `organizations.unit_changed`.
    async fn set_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        status: &str,
        reason: Option<String>,
        held: Option<&Held>,
    ) -> Result<UnitRow, Error> {
        let transaction = tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant.id()).await?;
        let (before, target, reason) =
            Self::check_status_change(&transaction, principal, id, status, reason.as_deref())
                .await?;
        OrgTree::set_writable(
            &transaction,
            tenant.id(),
            OrgId::from_uuid(id),
            target == UnitStatus::Active,
        )
        .await?;
        let mut update = transaction
            .update::<UnitRow>()
            .set(UnitRow::STATUS, target.as_str().to_owned())
            .set(UnitRow::STATUS_REASON, reason)
            .set(UnitRow::UPDATED_AT, Timestamp::now())
            .filter(UnitRow::ID.eq(id));
        if before.status == UnitStatus::Archived.as_str() {
            // Nút bắt đầu được tính lại: dòng nút nhớ lần giữ chỗ của lệnh này cho cả mức chung lẫn mức theo loại.
            let held = held.filter(|held| held.unit_type == before.unit_type);
            let Some(held) = held else { return Err(unit_changed(id)) };
            update = update
                .set(UnitRow::QUOTA_SLOT, Some(held.slot))
                .set(UnitRow::TYPE_SLOT, Some(held.slot));
        }
        let after = update.returning().await?.into_iter().next().ok_or_else(|| not_found(id))?;
        let change = events::UnitStatusChanged {
            before: UnitStatusBefore { org_id: before.id, status: before.status.clone() },
            after: UnitStatusAfter {
                org_id: after.id,
                status: after.status.clone(),
                reason: after.status_reason.clone(),
            },
        };
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), events::unit_subject(id), &change)
            .await?;
        transaction.commit().await?;
        tracing::info!(unit_id = %id, status = target.as_str(), "organization unit status changed");
        Ok(after)
    }
}
