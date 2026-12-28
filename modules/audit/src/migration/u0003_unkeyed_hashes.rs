//! Bản cũ của bộ ghi băm trường event khai `EventInfo::hashed` (số điện thoại, email người được mời) bằng SHA-256 không
//! khoá (`sha256:<base64url>`); bản mới băm có khoá theo khách (`recorder::HASH_KEY`). Giá trị cũ không băm lại được
//! (bản gốc không còn), đổi dữ liệu một dòng làm mã băm của dòng không khớp, còn băm lại cả chuỗi thì checkpoint đã neo
//! ra ngoài không khớp nữa.
//!
//! Khoá chuỗi cứ đổi trong lúc chạy (xoay khoá liên tiếp, quá 5 vòng): khách đó "còn việc" (`Cleared::pending`), không
//! phải chuỗi hỏng — chạy lại task là xong.
//!
//! `up`, mỗi khách có dòng bản cũ (đúng các trường bản cũ băm, [`LEGACY`]): kiểm khoá chuỗi và cả chuỗi — chuỗi hay
//! khoá đã bị sửa thì để nguyên khách đó (có log; doctor `audit.unkeyed_hashes` báo, task `audit.clear_unkeyed_hashes`
//! làm lại sau khi sửa xong), không bỏ dữ liệu để "rửa" chỗ sửa —, rồi bỏ dữ liệu (`before`, `after`, `details`) của các
//! dòng đó và ghi cho từng dòng một bằng chứng bỏ dữ liệu (`forgotten::entry_proof`) ký bằng khoá chuỗi đang hoạt động:
//! kiểm chuỗi nhận dòng đó như dòng của tài khoản đã xoá; mã băm chuỗi, đầu chuỗi và checkpoint ngoài không đổi. Dòng
//! vẫn giữ ai làm gì, lúc nào, với bản ghi nào và nguồn request (cột riêng); đường vào qua uỷ quyền / quyền hỗ trợ
//! (`access`, nằm trong `details`) mất cùng dữ liệu vì chuỗi đòi `details` trống. Chạy lại vô hại. `down` từ chối khi
//! đã bỏ dữ liệu dòng nào: dữ liệu không lấy lại được, và bản cũ không biết bằng chứng riêng dòng.

use autoxide_kernel::db::{AcceptedBy, AllTenants, Cond, Handle, Queries as _, Tenant, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataUpgrade, UpgradeContext};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::security::{DataKey, DataKeys, DataKeysOn};
use serde_json::Value;
use uuid::Uuid;

use crate::chain::{self, ChainKeys, Verdict};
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
        clear(&sweep, &context.data_keys(), BATCH).await?;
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

/// Kết quả bỏ dữ liệu dòng băm kiểu cũ trên một database.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Cleared {
    /// Số dòng đã bỏ dữ liệu.
    pub rows: u64,
    /// Khách để nguyên (chuỗi hay khoá chuỗi không kiểm được): (khách, lý do).
    pub skipped: Vec<(Uuid, &'static str)>,
    /// Khách còn việc vì khoá chuỗi cứ đổi trong lúc chạy (xoay khoá liên tiếp): chạy lại là xong.
    pub pending: Vec<Uuid>,
}

impl Cleared {
    /// Ghi kết quả của khách `tenant`: số dòng, hay khách để nguyên (lý do) / còn việc.
    pub(crate) fn record(&mut self, tenant: Uuid, outcome: std::result::Result<u64, &'static str>) {
        match outcome {
            Ok(rows) => self.rows += rows,
            // Khoá chuỗi cứ đổi trong lúc chạy (xoay khoá liên tiếp): còn việc, không phải chuỗi hỏng.
            Err(reason) if reason == KEYS_KEPT_CHANGING => {
                tracing::warn!(
                    tenant_id = %tenant,
                    "the audit chain keys of a tenant kept changing while its entries with unkeyed hashes were being \
                     cleared; run `{program} task audit.clear_unkeyed_hashes` again", program = autoxide_kernel::program::name()
                );
                self.pending.push(tenant);
            }
            // Chuỗi hay khoá chuỗi đã bị sửa (hay không kiểm trọn được: khách đã xoá hẳn mà bước bỏ dữ liệu dừng giữa
            // chừng — job dọn sẽ bỏ dữ liệu các dòng đó; khách đã gộp mà bước dọn dừng giữa chừng — chạy lại lượt gộp
            // thì dòng của nó bị xoá): không bỏ dữ liệu, vì bằng chứng sẽ "rửa" chỗ sửa. Để nguyên khách đó, làm tiếp
            // khách khác: một khách không chặn cả bản cài; doctor báo chuỗi hỏng và dòng còn lại.
            Err(reason) => {
                tracing::warn!(
                    tenant_id = %tenant,
                    reason,
                    "the audit chain of a tenant does not verify: its entries with unkeyed hashes are left as they \
                     are; repair the chain (`{program} doctor`), then run `{program} task audit.clear_unkeyed_hashes`", program = autoxide_kernel::program::name()
                );
                self.skipped.push((tenant, reason));
            }
        }
    }
}

/// Số dòng tối đa đọc / sửa một lượt (keyset theo `id`): khách có hàng triệu dòng audit không nạp hết vào bộ nhớ.
pub(crate) const BATCH: u64 = 500;

/// Bỏ dữ liệu các dòng băm kiểu cũ của mọi khách trên database `sweep` (bản nâng cấp, và task
/// `audit.clear_unkeyed_hashes` chạy lại sau khi người vận hành sửa xong chuỗi của khách bị để nguyên), mỗi lượt đọc
/// tối đa `batch` dòng.
pub(crate) async fn clear(
    sweep: &AllTenants<'_>,
    data_keys: &DataKeys,
    batch: u64,
) -> Result<Cleared, Error> {
    let mut cleared = Cleared::default();
    for tenant in heads(sweep).await? {
        // Lọc trước, không khoá gì: khách không có dòng bản cũ thì không đọc khoá (không tạo khoá chuỗi cho nó).
        if !has_legacy(&sweep.read_latest(), tenant, batch).await? {
            continue;
        }
        let outcome = clear_tenant(sweep, data_keys, tenant, batch).await?;
        cleared.record(tenant.as_uuid(), outcome);
    }
    Ok(cleared)
}

/// Bỏ dữ liệu dòng băm kiểu cũ của khách `tenant`: `Ok(số dòng)`, hay `Err(lý do)` khi chuỗi / khoá chuỗi không kiểm
/// được (không đổi gì).
async fn clear_tenant(
    sweep: &AllTenants<'_>,
    data_keys: &DataKeys,
    tenant: TenantKey,
    batch: u64,
) -> Result<std::result::Result<u64, &'static str>, Error> {
    let keys = data_keys.in_sweep(sweep, TenantId::from_uuid(tenant.as_uuid()));
    clear_tenant_with(sweep, tenant, batch, &mut FromStore(&keys)).await
}

/// Cách đọc khoá chuỗi của [`clear_tenant_with`]: kho khoá ([`FromStore`]), hay bản test chen lượt xoay khoá.
#[autoxide_kernel::async_trait]
pub(super) trait ReadKeys: Send {
    async fn read(&mut self) -> Result<Keys, Error>;
}

/// Đọc khoá chuỗi từ kho khoá của khách.
struct FromStore<'a>(&'a DataKeysOn);

#[autoxide_kernel::async_trait]
impl ReadKeys for FromStore<'_> {
    async fn read(&mut self) -> Result<Keys, Error> {
        chain_keys(self.0).await
    }
}

/// Khoá chuỗi để kiểm và khoá ký của khách (`keys`), hay lý do khi khoá chuỗi bị sửa tay (không mở được: như chuỗi hỏng).
pub(super) async fn chain_keys(keys: &DataKeysOn) -> Result<Keys, Error> {
    let known = match chain::keys_to_verify(keys).await? {
        Ok(known) => known,
        Err(reason) => return Ok(Err(reason)),
    };
    let key = chain::unless_tampered(chain::signing_key(keys, &known).await, chain::KEY_TAMPERED)?;
    Ok(key.map(|key| (known, key)))
}

/// Số lần đọc lại khoá khi chúng đổi dưới chân bước bỏ dữ liệu (mỗi lần là một lượt xoay khoá trọn vẹn chen vào).
const KEY_ROUNDS: u32 = 5;

/// Lý do để nguyên khách khi khoá chuỗi cứ đổi trong lúc chạy: không phải chuỗi hỏng — chạy lại task.
pub(crate) const KEYS_KEPT_CHANGING: &str =
    "the audit chain keys kept changing while it ran (rotations in a row); run the task again";

/// Khoá chuỗi đã đọc (danh sách để kiểm, khoá ký), hay lý do không đọc được.
pub(super) type Keys = std::result::Result<(ChainKeys, DataKey), &'static str>;

/// Như [`clear_tenant`], khoá đọc bằng `read` (test chen lượt xoay khoá giữa lúc đọc khoá và lúc khoá đầu chuỗi).
pub(super) async fn clear_tenant_with(
    sweep: &AllTenants<'_>,
    tenant: TenantKey,
    batch: u64,
    read: &mut dyn ReadKeys,
) -> Result<std::result::Result<u64, &'static str>, Error> {
    // Task xoay khoá chuỗi (`audit.rotate_chain_key`) chạy chen có thể đổi khoá và bàn giao xong giữa lúc đọc khoá và
    // lúc khoá đầu chuỗi — kiểm chuỗi bằng danh sách khoá cũ thì dòng bàn giao (ký bằng khoá mới) như chuỗi hỏng. Danh
    // sách khoá đã đổi thì đọc lại và làm lại (xoay nhiều lần liên tiếp: làm lại tới khi khoá đứng yên); danh sách không
    // đổi mà vẫn hỏng thì là hỏng thật. Quá [`KEY_ROUNDS`] lần khoá vẫn đổi: không gọi là chuỗi hỏng (doctor không báo
    // nhầm) mà là "còn việc" — lý do riêng, chạy lại task là xong.
    let mut attempt = 0;
    loop {
        attempt += 1;
        // Khoá đọc trước transaction ghi (không gọi nhà cung cấp khoá khi giữ transaction; SQLite một kết nối ghi).
        let (known, key) = match read.read().await? {
            Ok(keys) => keys,
            Err(reason) => return Ok(Err(reason)),
        };
        // Kiểm cả chuỗi trong transaction ghi giữ khoá đầu chuỗi: chạy khi máy chủ đã dừng (bản nâng cấp) hay lúc ít
        // ghi (task); trên SQLite câu ghi khác chờ tới khi xong.
        let transaction = sweep.begin_write().await?;
        chain::lock_head(&transaction, tenant).await?;
        if let Verdict::Broken { reason, .. } = chain::verify(&transaction, tenant, &known).await? {
            transaction.rollback().await?;
            let (now, _) = match read.read().await? {
                Ok(keys) => keys,
                Err(reason) => return Ok(Err(reason)),
            };
            let same = now.len() == known.len() && now.keys().all(|id| known.contains_key(id));
            if same {
                return Ok(Err(reason));
            }
            if attempt >= KEY_ROUNDS {
                return Ok(Err(KEYS_KEPT_CHANGING));
            }
            continue;
        }
        // Lượt xoay khoá chuỗi dở (máy dừng giữa chừng) không cản: bước này không dời đầu chuỗi (bằng chứng chờ bàn giao
        // vẫn được nhận) và ký bằng chứng mới bằng khoá đang hoạt động lúc đọc khoá. Task xoay khoá chạy chen thì khoá đó
        // có thể vừa nghỉ: lô bàn giao cuối của nó kiểm lại bằng chứng từ đầu (`forgotten::hand_over_step`), không bỏ
        // sót bằng chứng ký ở đây.
        let mut rows = 0;
        let mut after = None;
        loop {
            let (legacy, last) = legacy_page(&transaction, tenant, after, batch).await?;
            if !legacy.is_empty() {
                transaction
                    .update::<AuditEntry>()
                    .set(AuditEntry::BEFORE, None)
                    .set(AuditEntry::AFTER, None)
                    .set(AuditEntry::DETAILS, None)
                    .filter(AuditEntry::TENANT_ID.eq(tenant))
                    .filter(AuditEntry::ID.is_in(legacy.iter().copied()))
                    .exec()
                    .await?;
                let at = autoxide_kernel::time::Timestamp::now();
                let proofs =
                    legacy.iter().copied().map(|id| (crate::forgotten::entry_proof(id), at));
                crate::forgotten::remember(&transaction, tenant, &key, proofs).await?;
                rows += legacy.len() as u64;
            }
            match last {
                Some(last) => after = Some(last),
                None => break,
            }
        }
        transaction.commit().await?;
        tracing::info!(tenant_id = %tenant.as_uuid(), rows, "audit entries with unkeyed hashes cleared");
        return Ok(Ok(rows));
    }
}

/// Số dòng còn giá trị băm kiểu cũ trên database `sweep`, mọi khách (bước kiểm của doctor), đọc theo lô `batch` dòng.
pub(crate) async fn remaining(sweep: &AllTenants<'_>, batch: u64) -> Result<u64, Error> {
    let mut total = 0;
    let handle = sweep.read_latest();
    for tenant in heads(sweep).await? {
        let mut after = None;
        loop {
            let (legacy, last) = legacy_page(&handle, tenant, after, batch).await?;
            total += legacy.len() as u64;
            match last {
                Some(last) => after = Some(last),
                None => break,
            }
        }
    }
    Ok(total)
}

/// Khách `tenant` còn dòng băm kiểu cũ (dừng ở lô đầu tiên có).
async fn has_legacy<H: Handle>(handle: &H, tenant: TenantKey, batch: u64) -> Result<bool, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let mut after = None;
    loop {
        let (legacy, last) = legacy_page(handle, tenant, after, batch).await?;
        if !legacy.is_empty() {
            return Ok(true);
        }
        match last {
            Some(last) => after = Some(last),
            None => return Ok(false),
        }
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

/// `id`, `action`, `before`, `after`, `details` của một dòng.
type Candidate = (Uuid, String, Option<String>, Option<String>, Option<String>);

/// Một lô (keyset theo `id`, sau `after`, tối đa `batch` dòng ứng viên) dòng của khách `tenant` có ở một trường của
/// [`LEGACY`] giá trị băm không khoá: (id các dòng đó, id ứng viên cuối nếu còn lô sau). Một câu lọc thô (action, có
/// chuỗi `"sha256:`), rồi kiểm đúng trường.
async fn legacy_page<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    after: Option<Uuid>,
    batch: u64,
) -> Result<(Vec<Uuid>, Option<Uuid>), Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let mut query = handle
        .find::<AuditEntry>()
        .filter(AuditEntry::TENANT_ID.eq(tenant))
        .filter(AuditEntry::ACTION.is_in(LEGACY.iter().map(|(action, _)| (*action).to_owned())))
        .filter(
            Cond::any()
                .with(AuditEntry::BEFORE.contains_verbatim("\"sha256:"))
                .with(AuditEntry::AFTER.contains_verbatim("\"sha256:"))
                .with(AuditEntry::DETAILS.contains_verbatim("\"sha256:")),
        );
    if let Some(after) = after {
        query = query.filter(AuditEntry::ID.gt(after));
    }
    let candidates: Vec<Candidate> = query
        .select((
            AuditEntry::ID,
            AuditEntry::ACTION,
            AuditEntry::BEFORE,
            AuditEntry::AFTER,
            AuditEntry::DETAILS,
        ))
        .order_asc(AuditEntry::ID)
        .limit(batch)
        .all()
        .await?;
    let last = match candidates.last() {
        Some((id, ..)) if candidates.len() as u64 == batch => Some(*id),
        _ => None,
    };
    let legacy = candidates
        .into_iter()
        .filter(|(_, action, before, after, details)| {
            holds_legacy(action, before.as_deref(), after.as_deref(), details.as_deref())
        })
        .map(|(id, ..)| id)
        .collect();
    Ok((legacy, last))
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
