//! Bản cũ của bộ ghi băm trường event khai `EventInfo::hashed` (số điện thoại, email người được mời) bằng SHA-256 không
//! khoá (`sha256:<base64url>`); bản mới băm có khoá theo khách (`recorder::HASH_KEY`). Giá trị cũ không băm lại được
//! (bản gốc không còn), đổi dữ liệu một dòng làm mã băm của dòng không khớp, còn băm lại cả chuỗi thì checkpoint đã neo
//! ra ngoài không khớp nữa.
//!
//! `up`, mỗi khách có chuỗi: kiểm cả chuỗi — chuỗi đã bị sửa thì dừng, không bỏ dữ liệu để "rửa" chỗ sửa —, rồi bỏ dữ
//! liệu (`before`, `after`, `details`) của các dòng còn giá trị `sha256:<base64url>` và ghi cho từng dòng một bằng chứng bỏ
//! dữ liệu (`forgotten::entry_proof`) ký bằng khoá chuỗi đang hoạt động: kiểm chuỗi nhận dòng đó như dòng của tài khoản
//! đã xoá; mã băm chuỗi, đầu chuỗi và checkpoint ngoài không đổi. Dòng vẫn giữ ai làm gì, lúc nào, với bản ghi nào, từ
//! đâu. Chạy lại vô hại (dòng đã bỏ dữ liệu không còn khớp). `down` không làm gì: dữ liệu đã bỏ không lấy lại được (bản
//! cũ không biết bằng chứng riêng dòng, nên kiểm chuỗi của bản cũ báo các dòng đó).

use autoxide_kernel::db::{AllTenants, Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataUpgrade, UpgradeContext};
use autoxide_kernel::tenancy::TenantId;
use serde_json::Value;
use uuid::Uuid;

use crate::chain::{self, Verdict};
use crate::cross_tenant::SIGN_CHAIN_HEADS;
use crate::entity::{AuditEntry, ChainHead};

pub(crate) struct UnkeyedHashes;

/// Tiền tố của giá trị băm không khoá của bản cũ.
const UNKEYED: &str = "sha256:";

#[autoxide_kernel::async_trait]
impl DataUpgrade for UnkeyedHashes {
    fn name(&self) -> &'static str {
        "u0003_unkeyed_hashes"
    }

    fn after(&self) -> &'static str {
        "m0006_entry_tenant_key"
    }

    async fn up(&self, context: &UpgradeContext) -> Result<(), Error> {
        let sweep = context.sweep_all_tenants(&SIGN_CHAIN_HEADS)?;
        let data_keys = context.data_keys();
        for tenant in heads(&sweep).await? {
            // Khoá đọc trước transaction ghi (không gọi nhà cung cấp khoá khi giữ transaction; SQLite một kết nối ghi).
            let keys = data_keys.in_sweep(&sweep, TenantId::from_uuid(tenant.as_uuid()));
            let known = chain::keys_of(&keys).await?;
            let key = chain::signing_key(&keys, &known).await?;
            let transaction = sweep.begin_write().await?;
            let head = chain::lock_head(&transaction, tenant).await?;
            // Một câu lọc thô (có chuỗi `"sha256:`), rồi kiểm từng giá trị: chỉ chuỗi đúng dạng `sha256:<base64url>`.
            let candidates: Vec<(Uuid, Option<String>, Option<String>, Option<String>)> =
                transaction
                    .find::<AuditEntry>()
                    .filter(AuditEntry::TENANT_ID.eq(tenant))
                    .filter(
                        Cond::any()
                            .with(AuditEntry::BEFORE.contains_verbatim("\"sha256:"))
                            .with(AuditEntry::AFTER.contains_verbatim("\"sha256:"))
                            .with(AuditEntry::DETAILS.contains_verbatim("\"sha256:")),
                    )
                    .select((
                        AuditEntry::ID,
                        AuditEntry::BEFORE,
                        AuditEntry::AFTER,
                        AuditEntry::DETAILS,
                    ))
                    .all()
                    .await?;
            let unkeyed: Vec<Uuid> = candidates
                .into_iter()
                .filter(|(_, before, after, details)| {
                    [before, after, details].into_iter().flatten().any(|text| holds_unkeyed(text))
                })
                .map(|(id, ..)| id)
                .collect();
            if unkeyed.is_empty() {
                transaction.rollback().await?;
                continue;
            }
            if let Verdict::Broken { reason, .. } =
                chain::verify(&transaction, tenant, &known).await?
            {
                transaction.rollback().await?;
                return Err(Error::internal(format!(
                    "the audit log of tenant {} was tampered with ({reason}); its unkeyed hashes are not removed: \
                     run `autoxide doctor`",
                    tenant.as_uuid()
                )));
            }
            // Lượt xoay khoá chuỗi chưa xong: bằng chứng ký bằng khoá mới chưa được nhận như bằng chứng đã bàn giao.
            if crate::forgotten::handover_pending(&transaction, tenant, &head, &known).await? {
                transaction.rollback().await?;
                return Err(crate::forgotten::rotation_unfinished(tenant));
            }
            for ids in unkeyed.chunks(500) {
                transaction
                    .update::<AuditEntry>()
                    .set(AuditEntry::BEFORE, None)
                    .set(AuditEntry::AFTER, None)
                    .set(AuditEntry::DETAILS, None)
                    .filter(AuditEntry::TENANT_ID.eq(tenant))
                    .filter(AuditEntry::ID.is_in(ids.iter().copied()))
                    .exec()
                    .await?;
            }
            let proofs: Vec<String> =
                unkeyed.iter().copied().map(crate::forgotten::entry_proof).collect();
            crate::forgotten::remember(&transaction, tenant, &key, proofs).await?;
            transaction.commit().await?;
            tracing::info!(tenant_id = %tenant.as_uuid(), rows = unkeyed.len(), "audit entries with unkeyed hashes cleared");
        }
        Ok(())
    }

    async fn down(&self, _context: &UpgradeContext) -> Result<(), Error> {
        Ok(())
    }
}

/// `text` (JSON của một phần dòng) có ở bất kỳ độ sâu nào một chuỗi `sha256:<base64url>` — dạng bản cũ ghi cho trường cần
/// băm. Văn bản không phải JSON: không.
pub(crate) fn holds_unkeyed(text: &str) -> bool {
    fn walk(value: &Value) -> bool {
        match value {
            // `secret::sha256`: SHA-256 mã base64url không đệm, 43 ký tự.
            Value::String(text) => text.strip_prefix(UNKEYED).is_some_and(|digest| {
                digest.len() == 43
                    && digest
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            }),
            Value::Array(items) => items.iter().any(walk),
            Value::Object(fields) => fields.values().any(walk),
            _ => false,
        }
    }
    serde_json::from_str::<Value>(text).is_ok_and(|value| walk(&value))
}

/// Khách có đầu chuỗi trên database đang nâng cấp (bản đã commit mới nhất).
async fn heads(sweep: &AllTenants<'_>) -> Result<Vec<TenantKey>, Error> {
    let rows: Vec<(TenantKey,)> = sweep
        .read_latest()
        .find::<ChainHead>()
        .filter(ChainHead::NAME.eq(chain::HEAD.to_owned()))
        .select((ChainHead::TENANT_ID,))
        .all()
        .await?;
    Ok(rows.into_iter().map(|(tenant,)| tenant).collect())
}

#[cfg(test)]
#[path = "u0003_unkeyed_hashes_tests.rs"]
mod tests;
