//! Bằng chứng "tài khoản đã bị xoá" (`audit_forgotten`, [`ForgottenSubject`]) và việc ký lại chúng khi khoá chuỗi đổi.
//!
//! Bằng chứng ký HMAC (khách, id khoá, subject) bằng khoá chuỗi của khách. Nó không gắn với vị trí nào trong chuỗi, nên
//! khác dòng chuỗi (khoá đã nghỉ chỉ ký được tới mốc nghỉ của nó), một khoá đã nghỉ bị lộ ký được bằng chứng giả vào bất
//! kỳ lúc nào. Vì vậy kiểm chuỗi chỉ nhận bằng chứng ký đúng bằng:
//!
//! - khoá đang hoạt động, hay
//! - khoá đang ký đầu chuỗi (đầu chuỗi ký đúng): ngay sau khi xoay khoá, đầu chuỗi còn ký bằng khoá cũ ở số thứ tự lúc
//!   nghỉ — khoá cũ vẫn ký được đầu chuỗi ở đó, nên nhận bằng chứng của nó lúc này không mở thêm gì.
//!
//! **Bàn giao** ([`hand_over`]) khi khoá ký đầu chuỗi khác khoá đang hoạt động (vừa xoay khoá): ký lại bằng khoá mới mọi
//! bằng chứng ký đúng bằng khoá cũ (theo lô, mỗi lô một transaction ngắn khoá đầu chuỗi), rồi nối một dòng
//! [`KEY_CHANGED`] ký bằng khoá mới. Dòng đó đẩy đầu chuỗi qua mốc nghỉ của khoá cũ: từ đây khoá cũ không ký được đầu
//! chuỗi nào được nhận, nên bằng chứng ký bằng nó không còn được nhận, cũng không bao giờ được ký lại. Bộ ghi (trước khi
//! nối dòng bằng khoá mới mà còn bằng chứng của khoá cũ), job dọn theo thời hạn (hằng ngày, cả khách không có event) và
//! tách / gộp (ở khách nhận) làm bàn giao. Chạy lại hay chạy đồng thời vô hại: mỗi lô đọc lại đầu chuỗi dưới khoá, bằng
//! chứng đã ký lại thì không còn khớp khoá cũ, đầu chuỗi đã dời thì dừng.

use std::collections::HashSet;

use autoxide_kernel::db::{AcceptedBy, Access, Handle, Queries as _, Tenant, TenantKey, Tx};
use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{TimeUnit, Timestamp};
use autoxide_kernel::unstable::provider::{constant_time_eq, hex, hmac_sha256};
use autoxide_kernel::unstable::security::{DataKey, DataKeysOn};
use uuid::Uuid;

use crate::chain::{self, ChainKeys, HeadState};
use crate::entity::{AuditEntry, ChainHead, ChainedEntry, ForgottenSubject};

/// `action` của dòng bàn giao: khoá chuỗi của khách đã đổi và bằng chứng đã được ký lại bằng khoá mới.
pub(crate) const KEY_CHANGED: &str = "audit.chain_key_changed";

/// Số bằng chứng ký lại mỗi transaction khi bàn giao.
pub(crate) const BATCH: u64 = 500;

/// Chữ ký của bằng chứng "tài khoản `subject` đã bị xoá ở khách `tenant`".
fn mac(key: &DataKey, tenant: TenantKey, subject: &str) -> String {
    let mut text = String::from("audit-forgotten-v1");
    for part in [tenant.as_uuid().to_string(), key.id().to_string(), subject.to_owned()] {
        chain::push(&mut text, Some(&part));
    }
    hex(&hmac_sha256(key.bytes(), text.as_bytes()))
}

fn signed_by(key: &DataKey, tenant: TenantKey, proof: &ForgottenSubject) -> bool {
    proof.key_id == key.id()
        && constant_time_eq(mac(key, tenant, &proof.subject).as_bytes(), proof.mac.as_bytes())
}

/// Ghi bằng chứng đã xoá tài khoản cho từng subject trong `subjects` (đã có thì giữ), ký bằng `key`. Gọi trong
/// transaction xoá dòng xoá tài khoản theo thời hạn lưu (`crate::retention`) và chép dòng đã bỏ dữ liệu sang khách
/// nhận khi tách / gộp (`crate::relocation`); `key` là khoá sẽ ký đầu chuỗi trong cùng transaction.
pub(crate) async fn remember<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    key: &DataKey,
    subjects: impl IntoIterator<Item = String>,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    for subject in subjects {
        let row = ForgottenSubject {
            tenant_id: tenant,
            mac: mac(key, tenant, &subject),
            subject,
            key_id: key.id(),
            created_at: Timestamp::now(),
        };
        transaction
            .insert(row)
            .on_conflict_do_nothing([
                ForgottenSubject::TENANT_ID.key(),
                ForgottenSubject::SUBJECT.key(),
            ])
            .exec()
            .await?;
    }
    Ok(())
}

/// Khoá có bằng chứng được nhận ở khách `tenant` có đầu chuỗi `head`: khoá đang hoạt động, và khoá ký đầu chuỗi khi
/// đầu chuỗi ký đúng (xem đầu file). Khoá đã nghỉ khác thì không.
fn trusted(head: &ChainHead, tenant: TenantKey, keys: &ChainKeys) -> HashSet<Uuid> {
    let mut trusted: HashSet<Uuid> =
        keys.values().filter(|key| !key.is_retired()).map(DataKey::id).collect();
    if matches!(chain::head_state(head, tenant, keys), HeadState::Signed(_) | HeadState::Downgraded)
        && let Some(signer) = head.key_id
    {
        trusted.insert(signer);
    }
    trusted
}

/// Subject có event xoá tài khoản trong chuỗi của khách `tenant` (chỉ dòng ĐÃ nối vào chuỗi: dòng chèn ngoài chuỗi,
/// `sequence` trống, không làm bằng chứng được), hay có bằng chứng ở `audit_forgotten` ký đúng bằng một khoá được nhận
/// với đầu chuỗi `head` ([`trusted`]); bằng chứng khác bị bỏ qua: dòng đã bỏ dữ liệu dựa vào nó bị báo. `among`: chỉ xét
/// các subject này (lô dọn theo thời hạn: subject của các dòng đã bỏ dữ liệu trong đoạn, theo index
/// `(tenant_id, subject, action)` và khoá chính của `audit_forgotten`); `None`: mọi subject.
pub(crate) async fn subjects<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    keys: &ChainKeys,
    head: &ChainHead,
    among: Option<Vec<String>>,
) -> Result<HashSet<String>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let mut proofs =
        handle.find::<ForgottenSubject>().filter(ForgottenSubject::TENANT_ID.eq(tenant));
    if let Some(subjects) = &among {
        proofs = proofs.filter(ForgottenSubject::SUBJECT.is_in(subjects.iter().cloned()));
    }
    let mut query = handle
        .find::<ChainedEntry>()
        .filter(ChainedEntry::TENANT_ID.eq(tenant))
        .filter(ChainedEntry::ACTION.eq(USER_DELETED.to_owned()))
        .filter(ChainedEntry::SEQUENCE.is_not_null());
    match among {
        Some(subjects) if subjects.is_empty() => return Ok(HashSet::new()),
        Some(subjects) => {
            query = query.filter(ChainedEntry::SUBJECT.is_in(subjects.into_iter().map(Some)));
        }
        None => query = query.filter(ChainedEntry::SUBJECT.is_not_null()),
    }
    let mut forgotten: HashSet<String> = query
        .select((ChainedEntry::SUBJECT,))
        .all()
        .await?
        .into_iter()
        .filter_map(|(subject,)| subject)
        .collect();
    let trusted = trusted(head, tenant, keys);
    for proof in proofs.all().await? {
        let signed = trusted.contains(&proof.key_id)
            && keys.get(&proof.key_id).is_some_and(|key| signed_by(key, tenant, &proof));
        if signed {
            forgotten.insert(proof.subject);
        }
    }
    Ok(forgotten)
}

/// Đầu chuỗi `head` (đã khoá trong `transaction`) ký bằng khoá khác `key` mà còn bằng chứng ký bằng khoá đó: phải bàn
/// giao ([`hand_over`]) trước khi dời đầu chuỗi sang `key` — dời trước thì các bằng chứng đó không còn được nhận. Chỉ
/// tốn một câu khi hai khoá khác nhau (ngay sau khi xoay khoá).
pub(crate) async fn handover_pending<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    head: &ChainHead,
    key: &DataKey,
) -> Result<bool, Error>
where
    Tenant: AcceptedBy<A>,
{
    let Some(signer) = head.key_id.filter(|signer| *signer != key.id()) else {
        return Ok(false);
    };
    transaction
        .find::<ForgottenSubject>()
        .filter(ForgottenSubject::TENANT_ID.eq(tenant))
        .filter(ForgottenSubject::KEY_ID.eq(signer))
        .exists()
        .await
}

/// Kết quả một lô bàn giao.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Còn bằng chứng sau subject này.
    More(String),
    /// Đầu chuỗi đã ký bằng khoá đang hoạt động (vừa bàn giao xong, hay không có gì phải bàn giao).
    Done,
}

/// Một lô bàn giao trong `transaction`, với `head` vừa khoá: ký lại bằng `key` (khoá đang hoạt động; `known` có nó và
/// mọi khoá khác của khách) tối đa `limit` bằng chứng (`None`: mọi bằng chứng) ký đúng bằng khoá của đầu chuỗi, subject
/// sau `after`. Hết bằng chứng thì nối dòng [`KEY_CHANGED`] ký bằng `key` và dời đầu chuỗi tới nó. Trả số bằng chứng đã
/// ký lại. Đầu chuỗi không ký đúng thì từ chối (không ký lại gì: ký lại là "rửa" chuỗi đã bị sửa).
pub(crate) async fn hand_over_step<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    head: &ChainHead,
    key: &DataKey,
    known: &ChainKeys,
    after: Option<&str>,
    limit: Option<u64>,
) -> Result<(u64, Step), Error>
where
    Tenant: AcceptedBy<A>,
{
    let state = chain::head_state(head, tenant, known);
    let HeadState::Signed(_) = state else { return Err(chain::head_refused(state)) };
    let signer = head
        .key_id
        .and_then(|id| known.get(&id))
        .ok_or_else(|| chain::head_refused(HeadState::UnknownKey))?;
    if signer.id() == key.id() {
        return Ok((0, Step::Done));
    }
    // Chỉ bàn giao cho khoá đang hoạt động (bản nhớ đệm cũ có thể là khoá vừa nghỉ: ký lại bằng nó là hỏng chuỗi).
    if known.get(&key.id()).is_none_or(DataKey::is_retired) {
        return Err(Error::internal(
            "the audit chain key changed while the audit log was being written; retry",
        ));
    }
    let mut query = transaction
        .find::<ForgottenSubject>()
        .filter(ForgottenSubject::TENANT_ID.eq(tenant))
        .filter(ForgottenSubject::KEY_ID.eq(signer.id()));
    if let Some(after) = after {
        query = query.filter(ForgottenSubject::SUBJECT.gt(after.to_owned()));
    }
    query = query.order_asc(ForgottenSubject::SUBJECT);
    if let Some(limit) = limit {
        query = query.limit(limit);
    }
    let proofs = query.all().await?;
    let mut resigned = 0;
    for proof in &proofs {
        // Bằng chứng ký sai: không ký lại (kiểm chuỗi không nhận nó, trước hay sau bàn giao).
        if !signed_by(signer, tenant, proof) {
            continue;
        }
        // Điều kiện trên khoá và chữ ký cũ: lượt bàn giao khác vừa ký lại dòng này thì không ghi đè.
        resigned += transaction
            .update::<ForgottenSubject>()
            .set(ForgottenSubject::KEY_ID, key.id())
            .set(ForgottenSubject::MAC, mac(key, tenant, &proof.subject))
            .filter(ForgottenSubject::TENANT_ID.eq(tenant))
            .filter(ForgottenSubject::SUBJECT.eq(proof.subject.clone()))
            .filter(ForgottenSubject::KEY_ID.eq(signer.id()))
            .filter(ForgottenSubject::MAC.eq(proof.mac.clone()))
            .exec()
            .await?;
    }
    if let (Some(limit), Some(last)) = (limit, proofs.last())
        && proofs.len() as u64 >= limit
    {
        return Ok((resigned, Step::More(last.subject.clone())));
    }
    let linked = chain::link(key, tenant, head, &key_changed(tenant, signer.id(), key.id()));
    let (sequence, hash) =
        (linked.sequence.unwrap_or_default(), linked.chain_hash.clone().unwrap_or_default());
    transaction.insert(linked).exec().await?;
    chain::advance(transaction, tenant, key, known, head, sequence, &hash).await?;
    Ok((resigned, Step::Done))
}

/// Dòng [`KEY_CHANGED`] của khách `tenant`: khoá `previous` nhường cho khoá `next`. Không về tài khoản nào (không bị bỏ
/// dữ liệu), thuộc nút gốc của khách.
fn key_changed(tenant: TenantKey, previous: Uuid, next: Uuid) -> AuditEntry {
    let details = serde_json::json!({ "previous_key_id": previous, "key_id": next }).to_string();
    let now = Timestamp::now().truncate_to(TimeUnit::Microsecond);
    AuditEntry {
        id: Uuid::now_v7(),
        tenant_id: tenant,
        module: "audit".to_owned(),
        action: KEY_CHANGED.to_owned(),
        actor_user_id: None,
        actor_api_key_id: None,
        actor_kind: Some("system".to_owned()),
        subject: None,
        org_id: autoxide_kernel::tenancy::root_of(TenantId::from_uuid(tenant.as_uuid())).as_uuid(),
        before: None,
        after: None,
        payload_hash: Some(chain::payload_hash(None, None, Some(&details))),
        details: Some(details),
        occurred_at: now,
        recorded_at: now,
        sequence: None,
        chain_hash: None,
        chain_key_id: None,
    }
}

/// Bàn giao ở khách `tenant` (xem đầu file), mỗi transaction tối đa `batch` bằng chứng. Trả số bằng chứng đã ký lại.
/// Không có gì phải bàn giao thì chỉ tốn một transaction đọc đầu chuỗi.
pub(crate) async fn hand_over(
    tenant: &TenantContext,
    keys: &DataKeysOn,
    batch: u64,
) -> Result<u64, Error> {
    // Khoá lấy trước transaction (không gọi nhà cung cấp khoá khi đang giữ transaction ghi); khoá đang hoạt động lấy
    // từ danh sách vừa nạp, không từ bộ nhớ đệm.
    let mut known = chain::keys_of(keys).await?;
    let key = chain::signing_key(keys, &known).await?;
    if !known.contains_key(&key.id()) {
        known = chain::keys_of(keys).await?;
    }
    let id = TenantKey::new(tenant.id());
    let db = tenant.db();
    let (key, known) = (&key, &known);
    let mut after: Option<String> = None;
    let mut total = 0;
    loop {
        let cursor = after.as_deref();
        let (resigned, step) = db
            .write_with_retry(move || async move {
                let transaction = db.begin_write().await?;
                let head = chain::lock_head(&transaction, id).await?;
                let outcome =
                    hand_over_step(&transaction, id, &head, key, known, cursor, Some(batch))
                        .await?;
                transaction.commit().await?;
                Ok(outcome)
            })
            .await?;
        total += resigned;
        match step {
            Step::Done => return Ok(total),
            Step::More(last) => after = Some(last),
        }
    }
}

#[cfg(test)]
#[path = "forgotten_tests.rs"]
mod tests;
