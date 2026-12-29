//! Audit log của khách đã bị xoá hẳn (`kernel.tenant_deleted`).
//!
//! Nhật ký hệ thống phải truy xuất được ít nhất 12 tháng (NĐ 333/2026/NĐ-CP Điều 16 khoản 6 điểm c, Điều 20 khoản 3), kể
//! cả khi khách đã bị xoá: module khai `audit_entry`, `audit_chain`, `audit_forgotten` trong `Manifest::retained_tables`
//! nên lượt xoá hẳn khách không xoá chúng. Sau đó:
//!
//! - **Ngay khi nhận `kernel.tenant_deleted`** (ghi ở khách nền tảng sau khi xoá xong): bỏ phần dữ liệu (`before`,
//!   `after`, payload trong `details`; giữ `access`) của mọi dòng còn giữ, như khi một tài khoản bị xoá — mọi tài khoản
//!   và bản ghi của khách đã mất, chỉ còn "ai làm gì, vào bằng đường nào, với bản ghi nào, lúc nào". Chạy lại vô hại
//!   (event giao ít nhất một lần).
//! - **Job `audit.purge` hằng ngày**: bỏ phần dữ liệu lần nữa (lưới an toàn khi event chưa làm được), rồi xoá dòng quá
//!   thời hạn lưu như với khách đang chạy; hết dòng thì bỏ luôn đầu chuỗi và bằng chứng, khách không còn gì ở module.
//!
//! Dữ liệu audit không mã hoá bằng khoá của khách (chỉ ký HMAC bằng khoá chuỗi), nên huỷ khoá lúc xoá khách không làm mất
//! khả năng đọc phần giữ lại. Khoá chuỗi và khoá ký checkpoint (bọc bằng khoá bản cài) được giữ cùng các bảng
//! (`Manifest::retained_keys`), và ngay trước khi xoá, audit ký checkpoint cuối ra nơi lưu ngoài (`erase_seal.rs`): mốc
//! đó kiểm được về sau. Chuỗi trong database thì không kiểm lại được trọn (dữ liệu dòng đã bỏ mà dòng xoá tài khoản tương
//! ứng không có), nên job xoá theo tuổi mà không kiểm chuỗi, và bước kiểm của doctor bỏ qua khách đã xoá.

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::security::{DataKeys, DataKeysOn, KeyKind};
use autoxide_kernel::unstable::tenancy::TenantStatus;
use uuid::Uuid;

use crate::entity::{AuditEntry, ChainHead, ChainedEntry, ForgottenSubject};

/// Bảng của module giữ lại khi xoá hẳn khách (`Manifest::retained_tables`).
pub(crate) const RETAINED: [&str; 3] = ["audit_entry", "audit_chain", "audit_forgotten"];

/// Event kernel ghi ở khách nền tảng khi một khách bị xoá hẳn.
const TENANT_DELETED: &str = "kernel.tenant_deleted";

/// `id`, `before`, `after`, `details` của một dòng.
type Payload = (Uuid, Option<String>, Option<String>, Option<String>);

/// Số dòng mỗi transaction.
const BATCH: u64 = 1000;

/// Nghe `kernel.tenant_deleted` để bỏ dữ liệu của dòng audit còn giữ.
pub(crate) fn subscription(tenants: TenantDirectory, keys: DataKeys) -> Subscription {
    Subscription::new(TENANT_DELETED, Arc::new(ErasedTenant { tenants, keys }))
}

struct ErasedTenant {
    tenants: TenantDirectory,
    keys: DataKeys,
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
        // Event ghi cùng transaction với bia mộ, nên khách đã `deleted`; thấy trạng thái khác là bản trong cache (hay bản
        // sao đọc) còn cũ: báo lỗi để outbox giao lại sau, không coi là xong. Job `audit.purge` cũng bỏ dữ liệu (lưới an toàn).
        if tenant.status() != TenantStatus::Deleted {
            return Err(Error::internal(format!(
                "tenant {gone} is not seen as deleted yet (stale tenant cache); its audit entries are cleared on retry"
            )));
        }
        let cleared = clear(&tenant, BATCH).await?;
        // Khách không còn dòng audit nào (bản 0.9 đã gộp nó đi, hay chưa từng có dòng): job dọn không tìm lại nó (chỉ theo đầu chuỗi có
        // dòng), nên bỏ khoá giữ lại và đầu chuỗi ngay.
        finish_if_empty(&tenant, &self.keys.for_tenant(&tenant)).await?;
        tracing::info!(tenant_id = %gone, rows = cleared, "audit entries of an erased tenant cleared");
        Ok(())
    }
}

/// Bỏ `before` / `after` và phần payload trong `details` của mọi dòng của khách `tenant`, theo lô `batch` dòng (keyset
/// theo id). Chỉ giữ `access` của `details` (đường người làm vào khách: uỷ quyền, hỗ trợ, tự động, OAuth — chỉ loại và ID,
/// như khi che cho người không có quyền đọc dữ liệu cá nhân): nó là phần "ai vào khách bằng đường nào" của nhật ký hệ
/// thống, không phải dữ liệu của bản ghi. Trả số dòng đã đổi. `payload_hash` giữ nguyên như khi xoá một tài khoản.
pub(crate) async fn clear(tenant: &TenantContext, batch: u64) -> Result<u64, Error> {
    let id = TenantKey::new(tenant.id());
    let db = tenant.db();
    let mut cleared = 0;
    let mut after = None::<Uuid>;
    loop {
        let transaction = db.begin_write().await?;
        let mut select =
            transaction.find::<AuditEntry>().filter(AuditEntry::TENANT_ID.eq(id)).filter(
                Cond::any()
                    .with(AuditEntry::BEFORE.is_not_null())
                    .with(AuditEntry::AFTER.is_not_null())
                    .with(AuditEntry::DETAILS.is_not_null()),
            );
        // Keyset theo id: dòng chỉ còn `access` vẫn khớp điều kiện trên, không được chọn lại mãi.
        if let Some(last) = after {
            select = select.filter(AuditEntry::ID.gt(last));
        }
        let rows: Vec<Payload> = select
            .order_asc(AuditEntry::ID)
            .select((AuditEntry::ID, AuditEntry::BEFORE, AuditEntry::AFTER, AuditEntry::DETAILS))
            .limit(batch)
            .all()
            .await?;
        let Some((last, ..)) = rows.last() else {
            transaction.rollback().await?;
            return Ok(cleared);
        };
        after = Some(*last);
        for (row, before, after_value, details) in rows {
            let kept = crate::service::access_only(details.as_deref());
            if before.is_none() && after_value.is_none() && details == kept {
                continue;
            }
            cleared += transaction
                .update::<AuditEntry>()
                .set(AuditEntry::BEFORE, None)
                .set(AuditEntry::AFTER, None)
                .set(AuditEntry::DETAILS, kept)
                .filter(AuditEntry::TENANT_ID.eq(id))
                .filter(AuditEntry::ID.eq(row))
                .exec()
                .await?;
        }
        transaction.commit().await?;
    }
}

/// Xoá dòng ghi trước `cutoff` của khách đã xoá hẳn `tenant`, theo lô `batch` dòng ở đầu chuỗi (index
/// `(tenant_id, sequence)`), không kiểm chuỗi. Hết dòng thì bỏ khoá chuỗi và khoá ký checkpoint của khách (`keys`; giữ
/// khi xoá khách để kiểm phần giữ lại), rồi đầu chuỗi và bằng chứng. Trả số dòng đã xoá. Chạy lại vô hại.
pub(crate) async fn prune(
    tenant: &TenantContext,
    keys: &DataKeysOn,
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
            transaction.commit().await?;
            if rows.is_empty() {
                finish_if_empty(tenant, keys).await?;
            }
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

/// Khách đã xoá hẳn `tenant` không còn dòng audit nào: bỏ khoá chuỗi và khoá ký checkpoint (`keys`; giữ khi xoá khách
/// để kiểm phần giữ lại), rồi đầu chuỗi và bằng chứng. Còn dòng thì không làm gì. Chạy lại vô hại.
pub(crate) async fn finish_if_empty(
    tenant: &TenantContext,
    keys: &DataKeysOn,
) -> Result<(), Error> {
    let id = TenantKey::new(tenant.id());
    let db = tenant.db();
    if db
        .read_latest()
        .find::<ChainedEntry>()
        .filter(ChainedEntry::TENANT_ID.eq(id))
        .exists()
        .await?
    {
        return Ok(());
    }
    // Khoá trước, đầu chuỗi sau (ngoài transaction: trên SQLite bỏ khoá cần kết nối ghi): lỗi giữa chừng thì đầu chuỗi
    // còn, lần sau (job, event giao lại) làm nốt.
    keys.discard(crate::chain::KEY_PURPOSE, KeyKind::Chain).await?;
    keys.discard(crate::anchor::SIGN_PURPOSE, KeyKind::Sign).await?;
    let transaction = db.begin_write().await?;
    // Dòng mới chen vào giữa lúc đó (không xảy ra với khách đã xoá; phòng hờ): giữ đầu chuỗi.
    if transaction.find::<ChainedEntry>().filter(ChainedEntry::TENANT_ID.eq(id)).exists().await? {
        return transaction.rollback().await;
    }
    transaction.delete::<ChainHead>().filter(ChainHead::TENANT_ID.eq(id)).exec().await?;
    transaction
        .delete::<ForgottenSubject>()
        .filter(ForgottenSubject::TENANT_ID.eq(id))
        .exec()
        .await?;
    transaction.commit().await
}

#[cfg(test)]
#[path = "erased_tests.rs"]
mod tests;
