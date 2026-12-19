//! Ký đầu chuỗi băm của mọi khách bằng khoá chuỗi, ngay sau `m0001_create_audit`: từ đây mọi đầu
//! chuỗi đều có chữ ký, nên đầu chuỗi không chữ ký là dấu hiệu bị sửa (`crate::chain::verify`). Điểm chuyển
//! `v2_from` = số thứ tự kế tiếp; dòng cũ giữ cách băm `v1`. Chạy lại được: đầu chuỗi đã ký thì bỏ qua.
//!
//! `down` (để bản cũ đọc được): kiểm chuỗi trước — chuỗi đã bị sửa thì dừng, không "rửa" nó thành `v1` hợp lệ — rồi
//! băm lại phần `v2` theo cách `v1` và bỏ chữ ký. Chuỗi đã xoá dòng theo thời hạn lưu thì không lùi.

use autoxide_kernel::db::{AllTenants, AllTenantsTx, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataUpgrade, UpgradeContext};

use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::security::{DataKeys, DataKeysOn, KeyKind};

use crate::chain::{self, Verdict};
use crate::cross_tenant::SIGN_CHAIN_HEADS;
use crate::entity::{ChainHead, ChainedEntry};

pub(crate) struct SignChainHeads;

#[autoxide_kernel::async_trait]
impl DataUpgrade for SignChainHeads {
    fn name(&self) -> &'static str {
        "u0001_sign_chain_heads"
    }

    fn after(&self) -> &'static str {
        "m0001_create_audit"
    }

    async fn up(&self, context: &UpgradeContext) -> Result<(), Error> {
        let sweep = context.sweep_all_tenants(&SIGN_CHAIN_HEADS)?;
        let data_keys = context.data_keys();
        let tenants = heads(&sweep).await?;
        for tenant in tenants {
            let keys = keys_in(&data_keys, &sweep, tenant);
            // Khoá lấy (hay tạo) trước transaction: không gọi nhà cung cấp khoá khi đang giữ transaction ghi.
            // Khoá chuỗi đang hoạt động có từ trước lượt này (lùi thì khoá đã nghỉ) mà đầu chuỗi chưa ký: có người đã xoá chữ ký (hạ chuỗi về `v1`) — không
            // ký lại. Lượt trước bị ngắt ngay sau khi tạo khoá cũng rơi vào đây: người vận hành kiểm rồi mới xử lý.
            let before = chain::keys_of(&keys).await?;
            let active_before = before.values().any(|key| !key.is_retired());
            let key = chain::active_key(&keys).await?;
            let known = chain::keys_of(&keys).await?;
            let transaction = sweep.begin_write().await?;
            let head = chain::lock_head(&transaction, tenant).await?;
            // Đầu chuỗi đã lùi (dấu "đã lùi" ký đúng): các dòng phải còn nguyên theo `v1` mới ký lại.
            if chain::head_state(&head, tenant, &known) == chain::HeadState::Downgraded
                && !rows_intact(&transaction, tenant, &known).await?
            {
                transaction.rollback().await?;
                return Err(tampered(tenant, "the entries changed after the rollback"));
            }
            if chain::head_state(&head, tenant, &known) == chain::HeadState::Unsigned
                && active_before
            {
                transaction.rollback().await?;
                return Err(tampered(
                    tenant,
                    "its chain head lost its signature while chain keys exist; if an earlier \
                     `migrate up` stopped right after creating the key, verify the log by hand first",
                ));
            }
            chain::sign_head(&transaction, tenant, &key, &known, &head).await?;
            transaction.commit().await?;
        }
        Ok(())
    }

    async fn down(&self, context: &UpgradeContext) -> Result<(), Error> {
        let sweep = context.sweep_all_tenants(&SIGN_CHAIN_HEADS)?;
        let data_keys = context.data_keys();
        let tenants = heads(&sweep).await?;
        // Khoá đọc trước transaction ghi (SQLite chỉ có một kết nối ghi).
        let mut known = Vec::with_capacity(tenants.len());
        for tenant in tenants {
            known.push((tenant, chain::keys_of(&keys_in(&data_keys, &sweep, tenant)).await?));
        }
        // Một transaction cho mọi khách: kiểm rồi đổi trong cùng transaction, chuỗi bị sửa (kể cả đầu chuỗi mất chữ ký:
        // sau `up` mọi đầu chuỗi đều có) thì huỷ cả lượt — không khách nào bị đổi nửa chừng, chạy lại thấy đúng trạng
        // thái cũ.
        let transaction = sweep.begin_write().await?;
        // Số thứ tự cuối của từng chuỗi lúc lùi: khoá chuỗi nghỉ ở đó, không ký được dòng nào sau mốc này.
        let mut last = Vec::with_capacity(known.len());
        for (tenant, keys) in &known {
            let head = chain::lock_head(&transaction, *tenant).await?;
            // Chuỗi đã xoá dòng theo thời hạn lưu: bản không khoá cũ không biết mốc neo, không kiểm được phần còn lại —
            // không lùi (lỗi rõ thay vì "rửa" chuỗi về `v1`).
            if head.pruned_to.is_some() {
                transaction.rollback().await?;
                return Err(Error::internal(format!(
                    "the audit log of tenant {} had entries removed by its retention period; it cannot be turned \
                     back to the unkeyed format",
                    tenant.as_uuid()
                )));
            }
            last.push((*tenant, head.sequence));
            let verdict = chain::verify_without_origins(&transaction, *tenant, keys).await?;
            match chain::head_state(&head, *tenant, keys) {
                // Lần lùi trước đã xong khách này (dấu "đã lùi" ký đúng): chỉ cần các dòng còn nguyên theo `v1`.
                chain::HeadState::Downgraded
                    if rows_intact(&transaction, *tenant, keys).await? => {}
                chain::HeadState::Signed(from) if matches!(verdict, Verdict::Intact(_)) => {
                    // Khoá đang hoạt động; không có thì chính khoá đã ký đầu chuỗi (nó ký được ở số thứ tự này) — không
                    // lấy bừa một khoá đã nghỉ sớm hơn (dấu "đã lùi" ký bằng nó sẽ bị coi là sửa).
                    let signer = keys
                        .values()
                        .find(|key| !key.is_retired())
                        .or_else(|| head.key_id.and_then(|id| keys.get(&id)))
                        .ok_or_else(|| tampered(*tenant, "it has no chain key"))?;
                    downgrade(&transaction, *tenant, from, signer).await?;
                }
                _ => {
                    transaction.rollback().await?;
                    let reason = match verdict {
                        Verdict::Broken { reason, .. } => reason,
                        Verdict::Intact(_) => "the head of the chain is not validly signed",
                    };
                    return Err(tampered(*tenant, reason));
                }
            }
        }
        transaction.commit().await?;
        // Sau khi lùi xong: cho nghỉ khoá chuỗi (vẫn kiểm được dòng cũ). Nâng cấp lại thấy đầu chuỗi chưa ký mà không có
        // khoá đang hoạt động nào là trạng thái hợp lệ; còn khoá đang hoạt động thì là dấu hiệu chữ ký bị xoá.
        for (tenant, sequence) in last {
            keys_in(&data_keys, &sweep, tenant)
                .retire(chain::KEY_PURPOSE, KeyKind::Chain, Some(sequence))
                .await?;
        }
        Ok(())
    }
}

fn tampered(tenant: TenantKey, reason: &str) -> Error {
    Error::internal(format!(
        "the audit log of tenant {} was tampered with ({reason}); it is not turned back to the unkeyed \
         format nor signed again",
        tenant.as_uuid()
    ))
}

/// Mọi dòng của khách `tenant` khớp chuỗi `v1` và đầu chuỗi (chỉ còn thiếu chữ ký `v2`): kết quả kiểm chỉ báo đúng
/// một điều — đầu chuỗi chưa ký, ở sau dòng cuối.
async fn rows_intact(
    transaction: &AllTenantsTx,
    tenant: TenantKey,
    keys: &chain::ChainKeys,
) -> Result<bool, Error> {
    let head = chain::lock_head(transaction, tenant).await?;
    Ok(matches!(
        chain::verify_without_origins(transaction, tenant, keys).await?,
        Verdict::Broken { sequence, id: None, reason: "the head of the chain is not signed" }
            if sequence == head.sequence + 1
    ))
}

/// Khoá của khách `tenant` trên database đang nâng cấp.
fn keys_in(keys: &DataKeys, sweep: &AllTenants<'_>, tenant: TenantKey) -> DataKeysOn {
    keys.in_sweep(sweep, TenantId::from_uuid(tenant.as_uuid()))
}

/// Khách có đầu chuỗi trên database đang nâng cấp. Danh sách quyết khách nào được ký / lùi: đọc bản đã commit mới
/// nhất (nâng cấp chạy trên kết nối ghi, không qua bản sao đọc trễ).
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

/// Băm lại theo `v1` mọi dòng từ `from` của khách `tenant`; đầu chuỗi mang dấu "đã lùi" ký bằng `signer`.
async fn downgrade(
    transaction: &AllTenantsTx,
    tenant: TenantKey,
    from: i64,
    signer: &autoxide_kernel::unstable::security::DataKey,
) -> Result<(), Error> {
    let before = transaction
        .find::<ChainedEntry>()
        .filter(ChainedEntry::TENANT_ID.eq(tenant))
        .filter(ChainedEntry::SEQUENCE.eq(Some(from - 1)))
        .one()
        .await?;
    let mut previous = before.and_then(|row| row.chain_hash).unwrap_or_default();
    let mut last = from - 1;
    let rows = transaction
        .find::<ChainedEntry>()
        .filter(ChainedEntry::TENANT_ID.eq(tenant))
        .filter(ChainedEntry::SEQUENCE.gte(Some(from)))
        .order_asc(ChainedEntry::SEQUENCE)
        .all()
        .await?;
    for row in rows {
        let (Some(sequence), Some(payload)) = (row.sequence, row.payload_hash.as_deref()) else {
            continue;
        };
        let hash =
            chain::chain_hash(&previous, &chain::Link::of_chained(&row, sequence, payload, None));
        transaction
            .update::<ChainedEntry>()
            .set(ChainedEntry::CHAIN_HASH, Some(hash.clone()))
            .set(ChainedEntry::CHAIN_KEY_ID, None)
            .filter(ChainedEntry::TENANT_ID.eq(tenant))
            .filter(ChainedEntry::ID.eq(row.id))
            .exec()
            .await?;
        previous = hash;
        last = sequence;
    }
    chain::write_head(transaction, tenant, signer, last.max(0), &previous, None, None).await
}
