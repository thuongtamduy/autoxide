//! Ký đầu chuỗi băm của mọi khách bằng khoá chuỗi (bước 71 G16), ngay sau `m0008_keyed_chain`: từ đây mọi đầu
//! chuỗi đều có chữ ký, nên đầu chuỗi không chữ ký là dấu hiệu bị sửa (`crate::chain::verify`). Điểm chuyển
//! `v2_from` = số thứ tự kế tiếp; dòng cũ giữ cách băm `v1`. Chạy lại được: đầu chuỗi đã ký thì bỏ qua.
//!
//! `down` (để bản cũ đọc được): kiểm chuỗi trước — chuỗi đã bị sửa thì dừng, không "rửa" nó thành `v1` hợp lệ — rồi
//! băm lại phần `v2` theo cách `v1` và bỏ chữ ký.

use autoxide_kernel::db::{AllTenantsTx, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataUpgrade, UpgradeContext};

use crate::chain::{self, Verdict};
use crate::entity::{AuditEntry, ChainHead};

pub(crate) struct SignChainHeads;

#[autoxide_kernel::async_trait]
impl DataUpgrade for SignChainHeads {
    fn name(&self) -> &'static str {
        "u0001_sign_chain_heads"
    }

    fn after(&self) -> &'static str {
        "m0008_keyed_chain"
    }

    async fn up(&self, context: &UpgradeContext) -> Result<(), Error> {
        let keys = context.data_keys();
        let tenants = heads(context).await?;
        for tenant in tenants {
            // Khoá lấy (hay tạo) trước transaction: không gọi nhà cung cấp khoá khi đang giữ transaction ghi.
            let key = chain::active_key(&keys, tenant).await?;
            let transaction = context
                .all_tenants("sign the audit chain head of every tenant")
                .begin_write()
                .await?;
            let head = chain::lock_head(&transaction, tenant).await?;
            if head.mac.is_none() {
                chain::advance(&transaction, tenant, &key, &head, head.sequence, &head.hash)
                    .await?;
            }
            transaction.commit().await?;
        }
        Ok(())
    }

    async fn down(&self, context: &UpgradeContext) -> Result<(), Error> {
        let keys = context.data_keys();
        let tenants = heads(context).await?;
        // Khoá đọc trước transaction ghi (SQLite chỉ có một kết nối ghi).
        let mut known = Vec::with_capacity(tenants.len());
        for tenant in tenants {
            known.push((tenant, chain::keys_of(&keys, tenant).await?));
        }
        // Một transaction cho mọi khách: kiểm rồi đổi trong cùng transaction, chuỗi bị sửa (kể cả đầu chuỗi mất chữ ký:
        // sau `up` mọi đầu chuỗi đều có) thì huỷ cả lượt — không khách nào bị đổi nửa chừng, chạy lại thấy đúng trạng
        // thái cũ.
        let transaction = context
            .all_tenants("turn the audit chain of every tenant back to v1")
            .begin_write()
            .await?;
        for (tenant, keys) in &known {
            let head = chain::lock_head(&transaction, *tenant).await?;
            if let Verdict::Broken { sequence, reason, .. } =
                chain::verify(&transaction, *tenant, keys).await?
            {
                transaction.rollback().await?;
                return Err(Error::internal(format!(
                    "the audit log of tenant {} was tampered with at entry #{sequence} ({reason}); \
                     it is not turned back to the unkeyed format",
                    tenant.as_uuid()
                )));
            }
            if let Some(from) = head.v2_from {
                downgrade(&transaction, *tenant, from).await?;
            }
        }
        transaction.commit().await
    }
}

/// Khách có đầu chuỗi trên database đang nâng cấp.
async fn heads(context: &UpgradeContext) -> Result<Vec<TenantKey>, Error> {
    let rows: Vec<(TenantKey,)> = context
        .all_tenants("list the audit chain heads of every tenant")
        .read()
        .find::<ChainHead>()
        .filter(ChainHead::NAME.eq(chain::HEAD.to_owned()))
        .select((ChainHead::TENANT_ID,))
        .all()
        .await?;
    Ok(rows.into_iter().map(|(tenant,)| tenant).collect())
}

/// Băm lại theo `v1` mọi dòng từ `from` của khách `tenant`, bỏ chữ ký đầu chuỗi.
async fn downgrade(transaction: &AllTenantsTx, tenant: TenantKey, from: i64) -> Result<(), Error> {
    let before = transaction
        .find::<AuditEntry>()
        .filter(AuditEntry::TENANT_ID.eq(tenant))
        .filter(AuditEntry::SEQUENCE.eq(Some(from - 1)))
        .one()
        .await?;
    let mut previous = before.and_then(|row| row.chain_hash).unwrap_or_default();
    let mut last = from - 1;
    let rows = transaction
        .find::<AuditEntry>()
        .filter(AuditEntry::TENANT_ID.eq(tenant))
        .filter(AuditEntry::SEQUENCE.gte(Some(from)))
        .order_asc(AuditEntry::SEQUENCE)
        .all()
        .await?;
    for row in rows {
        let (Some(sequence), Some(payload)) = (row.sequence, row.payload_hash.as_deref()) else {
            continue;
        };
        let hash = chain::chain_hash(&previous, &chain::Link::of(&row, sequence, payload));
        transaction
            .update::<AuditEntry>()
            .set(AuditEntry::CHAIN_HASH, Some(hash.clone()))
            .set(AuditEntry::CHAIN_KEY_ID, None)
            .filter(AuditEntry::TENANT_ID.eq(tenant))
            .filter(AuditEntry::ID.eq(row.id))
            .exec()
            .await?;
        previous = hash;
        last = sequence;
    }
    transaction
        .update::<ChainHead>()
        .set(ChainHead::SEQUENCE, last.max(0))
        .set(ChainHead::HASH, previous)
        .set(ChainHead::V2_FROM, None)
        .set(ChainHead::KEY_ID, None)
        .set(ChainHead::MAC, None)
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::NAME.eq(chain::HEAD.to_owned()))
        .exec()
        .await?;
    Ok(())
}
