//! Audit log của khách đã bị xoá hẳn (`kernel.tenant_deleted`).
//!
//! Nhật ký hệ thống phải truy xuất được ít nhất 12 tháng (NĐ 333/2026/NĐ-CP Điều 16 khoản 6 điểm c, Điều 20 khoản 3), kể
//! cả khi khách đã bị xoá: module khai `audit_entry`, `audit_chain`, `audit_forgotten` trong `Manifest::retained_tables`
//! nên lượt xoá hẳn khách không xoá chúng. Sau đó:
//!
//! - **Ngay khi nhận `kernel.tenant_deleted`** (ghi ở khách nền tảng sau khi xoá xong): bỏ phần dữ liệu (`before`,
//!   `after`, `details`) của mọi dòng còn giữ, như khi một tài khoản bị xoá — mọi tài khoản và bản ghi của khách đã mất,
//!   chỉ còn "ai làm gì, với bản ghi nào, lúc nào". Chạy lại vô hại (event giao ít nhất một lần).
//! - **Job `audit.purge` hằng ngày**: xoá dòng quá thời hạn lưu như với khách đang chạy; hết dòng thì bỏ luôn đầu chuỗi và
//!   bằng chứng, khách không còn gì ở module.
//!
//! Dữ liệu audit không mã hoá bằng khoá của khách (chỉ ký HMAC bằng khoá chuỗi), nên huỷ khoá lúc xoá khách không làm mất
//! khả năng đọc phần giữ lại. Đổi lại chuỗi băm của khách đã xoá không kiểm được nữa (khoá chuỗi huỷ cùng khách): job xoá
//! theo tuổi mà không kiểm chuỗi, và bước kiểm của doctor bỏ qua khách đã xoá.

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::{TenantDirectory, TenantStatus};
use uuid::Uuid;

use crate::entity::{AuditEntry, ChainHead, ChainedEntry, ForgottenSubject};

/// Bảng của module giữ lại khi xoá hẳn khách (`Manifest::retained_tables`).
pub(crate) const RETAINED: [&str; 3] = ["audit_entry", "audit_chain", "audit_forgotten"];

/// Event kernel ghi ở khách nền tảng khi một khách bị xoá hẳn.
const TENANT_DELETED: &str = "kernel.tenant_deleted";

/// Số dòng mỗi transaction.
const BATCH: u64 = 1000;

/// Nghe `kernel.tenant_deleted` để bỏ dữ liệu của dòng audit còn giữ.
pub(crate) fn subscription(tenants: TenantDirectory) -> Subscription {
    Subscription::new(TENANT_DELETED, Arc::new(ErasedTenant { tenants }))
}

struct ErasedTenant {
    tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl EventHandler for ErasedTenant {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(gone) =
            event.payload["tenant_id"].as_str().and_then(|raw| raw.parse::<Uuid>().ok())
        else {
            return Err(Error::internal("a `kernel.tenant_deleted` event without `tenant_id`"));
        };
        let tenant = self
            .tenants
            .open_other_tenant(TenantId::from_uuid(gone), &crate::cross_tenant::PURGE_EXPIRED)
            .await?;
        // Chỉ khách đã thành bia mộ: event không bao giờ tới trước lần ghi bia mộ (cùng transaction).
        if tenant.status() != TenantStatus::Deleted {
            return Ok(());
        }
        let cleared = clear(&tenant, BATCH).await?;
        tracing::info!(tenant_id = %gone, rows = cleared, "audit entries of an erased tenant cleared");
        Ok(())
    }
}

/// Bỏ `before` / `after` / `details` của mọi dòng của khách `tenant`, theo lô `batch` dòng (keyset theo id). Trả số dòng
/// đã bỏ. `payload_hash` giữ nguyên như khi xoá một tài khoản.
pub(crate) async fn clear(tenant: &TenantContext, batch: u64) -> Result<u64, Error> {
    let id = TenantKey::new(tenant.id());
    let db = tenant.db();
    let mut cleared = 0;
    loop {
        let transaction = db.begin_write().await?;
        let ids: Vec<(Uuid,)> = transaction
            .find::<AuditEntry>()
            .filter(AuditEntry::TENANT_ID.eq(id))
            .filter(
                Cond::any()
                    .with(AuditEntry::BEFORE.is_not_null())
                    .with(AuditEntry::AFTER.is_not_null())
                    .with(AuditEntry::DETAILS.is_not_null()),
            )
            .order_asc(AuditEntry::ID)
            .select((AuditEntry::ID,))
            .limit(batch)
            .all()
            .await?;
        if ids.is_empty() {
            transaction.rollback().await?;
            return Ok(cleared);
        }
        cleared += transaction
            .update::<AuditEntry>()
            .set(AuditEntry::BEFORE, None)
            .set(AuditEntry::AFTER, None)
            .set(AuditEntry::DETAILS, None)
            .filter(AuditEntry::TENANT_ID.eq(id))
            .filter(AuditEntry::ID.is_in(ids.into_iter().map(|(id,)| id)))
            .exec()
            .await?;
        transaction.commit().await?;
    }
}

/// Xoá dòng ghi trước `cutoff` của khách đã xoá hẳn `tenant`, theo lô `batch` dòng ở đầu chuỗi (index
/// `(tenant_id, sequence)`), không kiểm chuỗi. Hết dòng thì bỏ đầu chuỗi và bằng chứng. Trả số dòng đã xoá. Chạy lại vô
/// hại.
pub(crate) async fn prune(
    tenant: &TenantContext,
    cutoff: Timestamp,
    batch: u64,
) -> Result<u64, Error> {
    let id = TenantKey::new(tenant.id());
    let db = tenant.db();
    let mut removed = 0;
    loop {
        let transaction = db.begin_write().await?;
        // Đầu chuỗi: `recorded_at` tăng theo `sequence`, nên đoạn đầu liền mạch quá hạn là mọi dòng quá hạn.
        let rows: Vec<(Uuid, Timestamp)> = transaction
            .find::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(id))
            .filter(ChainedEntry::SEQUENCE.is_not_null())
            .order_asc(ChainedEntry::SEQUENCE)
            .select((ChainedEntry::ID, ChainedEntry::RECORDED_AT))
            .limit(batch)
            .all()
            .await?;
        let expired: Vec<Uuid> = rows
            .iter()
            .take_while(|(_, recorded_at)| *recorded_at < cutoff)
            .map(|(id, _)| *id)
            .collect();
        if expired.is_empty() {
            // Dòng chèn ngoài chuỗi (`sequence` trống; dấu bị sửa) không nằm trong đoạn đầu: xoá theo tuổi của chính nó.
            removed += transaction
                .delete::<ChainedEntry>()
                .filter(ChainedEntry::TENANT_ID.eq(id))
                .filter(ChainedEntry::SEQUENCE.is_null())
                .filter(ChainedEntry::RECORDED_AT.lt(cutoff))
                .exec()
                .await?;
            if rows.is_empty()
                && !transaction
                    .find::<ChainedEntry>()
                    .filter(ChainedEntry::TENANT_ID.eq(id))
                    .exists()
                    .await?
            {
                transaction
                    .delete::<ChainHead>()
                    .filter(ChainHead::TENANT_ID.eq(id))
                    .exec()
                    .await?;
                transaction
                    .delete::<ForgottenSubject>()
                    .filter(ForgottenSubject::TENANT_ID.eq(id))
                    .exec()
                    .await?;
            }
            transaction.commit().await?;
            return Ok(removed);
        }
        removed += transaction
            .delete::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(id))
            .filter(ChainedEntry::ID.is_in(expired))
            .exec()
            .await?;
        transaction.commit().await?;
    }
}

#[cfg(test)]
#[path = "erased_tests.rs"]
mod tests;
