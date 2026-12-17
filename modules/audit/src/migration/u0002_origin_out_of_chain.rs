//! Lùi qua `m0005_request_origin`: từ `m0005`, chữ ký nguồn request (`origin_mac`) nằm trong mã băm `v2` của dòng, nên
//! gỡ các cột nguồn thì chuỗi gãy. `down` (chạy TRƯỚC `m0005.down`, lúc cột còn): kiểm cả chuỗi (kể cả nguồn) — chuỗi
//! đã bị sửa thì dừng, không "rửa" — rồi băm lại từ dòng đầu tiên có chữ ký nguồn tới cuối, không kèm chữ ký đó (mỗi
//! dòng bằng đúng khoá đã ký nó), bỏ chữ ký nguồn và ký lại đầu chuỗi. `up` không làm gì: dòng mới tự mang chữ ký.

use autoxide_kernel::db::{AllTenants, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataUpgrade, UpgradeContext};
use autoxide_kernel::tenancy::TenantId;

use crate::chain::{self, Link, Verdict};
use crate::cross_tenant::SIGN_CHAIN_HEADS;
use crate::entity::{AuditEntry, ChainHead};

pub(crate) struct OriginOutOfChain;

#[autoxide_kernel::async_trait]
impl DataUpgrade for OriginOutOfChain {
    fn name(&self) -> &'static str {
        "u0002_origin_out_of_chain"
    }

    fn after(&self) -> &'static str {
        "m0005_request_origin"
    }

    async fn up(&self, _context: &UpgradeContext) -> Result<(), Error> {
        Ok(())
    }

    async fn down(&self, context: &UpgradeContext) -> Result<(), Error> {
        let sweep = context.sweep_all_tenants(&SIGN_CHAIN_HEADS)?;
        let data_keys = context.data_keys();
        for tenant in heads(&sweep).await? {
            // Khoá đọc trước transaction ghi (không gọi nhà cung cấp khoá khi giữ transaction; SQLite một kết nối ghi).
            let keys = data_keys.in_sweep(&sweep, TenantId::from_uuid(tenant.as_uuid()));
            let known = chain::keys_of(&keys).await?;
            let transaction = sweep.begin_write().await?;
            let head = chain::lock_head(&transaction, tenant).await?;
            let rows = transaction
                .find::<AuditEntry>()
                .filter(AuditEntry::TENANT_ID.eq(tenant))
                .filter(AuditEntry::ORIGIN_MAC.is_not_null())
                .order_asc(AuditEntry::SEQUENCE)
                .limit(1)
                .all()
                .await?;
            let Some(first) = rows.first().and_then(|row| row.sequence) else {
                transaction.rollback().await?;
                continue;
            };
            if let Verdict::Broken { reason, .. } =
                chain::verify(&transaction, tenant, &known).await?
            {
                transaction.rollback().await?;
                return Err(Error::internal(format!(
                    "the audit log of tenant {} was tampered with ({reason}); its request origins are not taken \
                     out of the chain",
                    tenant.as_uuid()
                )));
            }
            // Mã băm của dòng ngay trước `first`: dòng đó còn, hay mốc neo của đoạn đã xoá, hay đầu chuỗi trống.
            let mut previous = match transaction
                .find::<AuditEntry>()
                .filter(AuditEntry::TENANT_ID.eq(tenant))
                .filter(AuditEntry::SEQUENCE.eq(Some(first - 1)))
                .one()
                .await?
            {
                Some(row) => row.chain_hash.unwrap_or_default(),
                None if head.pruned_to == Some(first - 1) => {
                    head.pruned_hash.clone().unwrap_or_default()
                }
                None => String::new(),
            };
            let rows = transaction
                .find::<AuditEntry>()
                .filter(AuditEntry::TENANT_ID.eq(tenant))
                .filter(AuditEntry::SEQUENCE.gte(Some(first)))
                .order_asc(AuditEntry::SEQUENCE)
                .all()
                .await?;
            let mut last = head.sequence;
            for row in &rows {
                let (Some(sequence), Some(payload)) = (row.sequence, row.payload_hash.as_deref())
                else {
                    continue;
                };
                let key = row.chain_key_id.and_then(|id| known.get(&id)).ok_or_else(|| {
                    Error::internal("an audit entry is signed with an unknown chain key")
                })?;
                let link = Link { origin_mac: None, ..Link::of(row, sequence, payload) };
                let hash = chain::chain_hash_v2(key, tenant, &previous, &link);
                transaction
                    .update::<AuditEntry>()
                    .set(AuditEntry::CHAIN_HASH, Some(hash.clone()))
                    .set(AuditEntry::ORIGIN_MAC, None)
                    .filter(AuditEntry::TENANT_ID.eq(tenant))
                    .filter(AuditEntry::ID.eq(row.id))
                    .exec()
                    .await?;
                previous = hash;
                last = sequence;
            }
            // Ký lại đầu chuỗi (mã băm dòng cuối đã đổi) bằng khoá đang hoạt động; không có thì khoá đã ký đầu chuỗi.
            let signer = known
                .values()
                .find(|key| !key.is_retired())
                .or_else(|| head.key_id.and_then(|id| known.get(&id)))
                .ok_or_else(|| Error::internal("the audit chain has no key to sign its head"))?;
            chain::advance(&transaction, tenant, signer, &known, &head, last, &previous).await?;
            transaction.commit().await?;
        }
        Ok(())
    }
}

/// Khách có đầu chuỗi trên database đang lùi (bản đã commit mới nhất).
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
