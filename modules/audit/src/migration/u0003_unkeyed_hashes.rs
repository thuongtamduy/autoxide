//! Bản cũ của bộ ghi băm trường event khai `EventInfo::hashed` (số điện thoại, email người được mời) bằng SHA-256 không
//! khoá (`sha256:<base64url>`); bản mới băm có khoá theo khách (`recorder::HASH_KEY`). Giá trị cũ không băm lại được
//! (bản gốc không còn), đổi dữ liệu một dòng làm mã băm của dòng không khớp, còn băm lại cả chuỗi thì checkpoint đã neo
//! ra ngoài không khớp nữa.
//!
//! `up`, mỗi khách có dòng bản cũ (đúng các trường bản cũ băm, [`LEGACY`]): kiểm cả chuỗi — chuỗi đã bị sửa thì để
//! nguyên khách đó (có log), không bỏ dữ liệu để "rửa" chỗ sửa —, rồi bỏ dữ liệu (`before`, `after`, `details`) của các
//! dòng đó và ghi cho từng dòng một bằng chứng bỏ dữ liệu (`forgotten::entry_proof`) ký bằng khoá chuỗi đang hoạt động:
//! kiểm chuỗi nhận dòng đó như dòng của tài khoản đã xoá; mã băm chuỗi, đầu chuỗi và checkpoint ngoài không đổi. Dòng
//! vẫn giữ ai làm gì, lúc nào, với bản ghi nào, từ đâu. Chạy lại vô hại (dòng đã bỏ dữ liệu không còn khớp). `down` từ
//! chối khi đã bỏ dữ liệu dòng nào: dữ liệu không lấy lại được, và bản cũ không biết bằng chứng riêng dòng.

use autoxide_kernel::db::{AcceptedBy, AllTenants, Cond, Handle, Queries as _, Tenant, TenantKey};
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
            // Lọc trước, không khoá gì: khách không có dòng bản cũ thì không đọc khoá (không tạo khoá chuỗi cho nó).
            if legacy_rows(&sweep.read_latest(), tenant).await?.is_empty() {
                continue;
            }
            // Khoá đọc trước transaction ghi (không gọi nhà cung cấp khoá khi giữ transaction; SQLite một kết nối ghi).
            let keys = data_keys.in_sweep(&sweep, TenantId::from_uuid(tenant.as_uuid()));
            let known = chain::keys_of(&keys).await?;
            let key = chain::signing_key(&keys, &known).await?;
            // Kiểm cả chuỗi trong transaction ghi giữ khoá đầu chuỗi: bản nâng cấp chạy khi máy chủ đã dừng, không ai
            // chờ (trên SQLite câu ghi khác chờ tới khi xong).
            let transaction = sweep.begin_write().await?;
            chain::lock_head(&transaction, tenant).await?;
            let legacy = legacy_rows(&transaction, tenant).await?;
            // Chuỗi đã bị sửa (hay không kiểm trọn được: khách đã xoá hẳn / đã gộp mà bước dọn dừng giữa chừng): không
            // bỏ dữ liệu — bằng chứng sẽ "rửa" chỗ sửa. Để nguyên dòng của khách đó, làm tiếp khách khác: một khách
            // không chặn cả bản cài khởi động; doctor vẫn báo chuỗi hỏng.
            if let Verdict::Broken { reason, .. } =
                chain::verify(&transaction, tenant, &known).await?
            {
                transaction.rollback().await?;
                tracing::error!(
                    tenant_id = %tenant.as_uuid(),
                    rows = legacy.len(),
                    reason,
                    "the audit chain of a tenant does not verify: its entries with unkeyed hashes are left as they are; \
                     run `autoxide doctor`"
                );
                continue;
            }
            // Lượt xoay khoá chuỗi dở không cản: bước này không dời đầu chuỗi (bằng chứng chờ bàn giao vẫn được nhận) và ký
            // bằng chứng mới bằng khoá đang hoạt động, khoá luôn được nhận.
            for ids in legacy.chunks(500) {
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
                legacy.iter().copied().map(crate::forgotten::entry_proof).collect();
            crate::forgotten::remember(&transaction, tenant, &key, proofs).await?;
            transaction.commit().await?;
            tracing::info!(tenant_id = %tenant.as_uuid(), rows = legacy.len(), "audit entries with unkeyed hashes cleared");
        }
        Ok(())
    }

    /// Dữ liệu đã bỏ không lấy lại được, và bản cũ không biết bằng chứng riêng dòng: kiểm chuỗi và job dọn của nó dừng ở
    /// các dòng đó. Còn bằng chứng như vậy thì từ chối lùi.
    async fn down(&self, context: &UpgradeContext) -> Result<(), Error> {
        let sweep = context.sweep_all_tenants(&SIGN_CHAIN_HEADS)?;
        let proofs = sweep
            .read_latest()
            .find::<crate::entity::ForgottenSubject>()
            .filter(
                crate::entity::ForgottenSubject::SUBJECT
                    .starts_with_verbatim(crate::forgotten::ENTRY_PROOF),
            )
            .count()
            .await?;
        if proofs > 0 {
            return Err(Error::internal(format!(
                "{proofs} audit entries had their data removed by `u0003_unkeyed_hashes`; an older version cannot check \
                 or purge such entries, so this upgrade is not rolled back"
            )));
        }
        Ok(())
    }
}

/// Trường bản cũ băm không khoá, theo `action` (đường chấm trong payload: `before.x` / `after.x` ở cột `before` /
/// `after`, đường khác ở `details`) — đúng những gì các bản đã phát hành ghi: danh sách viết cứng của bộ ghi (`mail`,
/// lời mời của `auth`) rồi `EventInfo::hashed` của `auth` (lời mời, số điện thoại). Chỉ xét các trường này: chuỗi cùng
/// dạng người dùng gõ vào ô chữ tự do của event khác không làm dòng đó bị bỏ dữ liệu.
const LEGACY: [(&str, &[&str]); 5] = [
    ("mail.delivery_failed", &["to"]),
    ("auth.invitation_created", &["after.email"]),
    ("auth.invitation_revoked", &["before.email", "after.email"]),
    ("auth.phone_verified", &["before.phone", "after.phone"]),
    ("auth.phone_removed", &["before.phone"]),
];

/// Dòng của khách `tenant` có ở một trường của [`LEGACY`] giá trị băm không khoá. Một câu lọc thô (action, có chuỗi
/// `"sha256:`), rồi kiểm đúng trường.
async fn legacy_rows<H: Handle>(handle: &H, tenant: TenantKey) -> Result<Vec<Uuid>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let candidates: Vec<(Uuid, String, Option<String>, Option<String>, Option<String>)> = handle
        .find::<AuditEntry>()
        .filter(AuditEntry::TENANT_ID.eq(tenant))
        .filter(AuditEntry::ACTION.is_in(LEGACY.iter().map(|(action, _)| (*action).to_owned())))
        .filter(
            Cond::any()
                .with(AuditEntry::BEFORE.contains_verbatim("\"sha256:"))
                .with(AuditEntry::AFTER.contains_verbatim("\"sha256:"))
                .with(AuditEntry::DETAILS.contains_verbatim("\"sha256:")),
        )
        .select((
            AuditEntry::ID,
            AuditEntry::ACTION,
            AuditEntry::BEFORE,
            AuditEntry::AFTER,
            AuditEntry::DETAILS,
        ))
        .all()
        .await?;
    Ok(candidates
        .into_iter()
        .filter(|(_, action, before, after, details)| {
            holds_legacy(action, before.as_deref(), after.as_deref(), details.as_deref())
        })
        .map(|(id, ..)| id)
        .collect())
}

/// Dòng `action` có ở một trường của [`LEGACY`] (cột `before`, `after`, `details` dạng JSON) giá trị băm không khoá.
pub(crate) fn holds_legacy(
    action: &str,
    before: Option<&str>,
    after: Option<&str>,
    details: Option<&str>,
) -> bool {
    let Some((_, paths)) = LEGACY.iter().find(|(known, _)| *known == action) else {
        return false;
    };
    paths.iter().any(|path| {
        let (column, field) = match path.split_once('.') {
            Some(("before", field)) => (before, field),
            Some(("after", field)) => (after, field),
            _ => (details, *path),
        };
        column
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .and_then(|value| value.get(field).cloned())
            .is_some_and(|value| is_unkeyed(&value))
    })
}

/// Giá trị bản cũ ghi cho trường cần băm: `sha256:` rồi SHA-256 mã base64url không đệm, 43 ký tự (`secret::sha256`).
fn is_unkeyed(value: &Value) -> bool {
    value.as_str().and_then(|text| text.strip_prefix(UNKEYED)).is_some_and(|digest| {
        digest.len() == 43
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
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
