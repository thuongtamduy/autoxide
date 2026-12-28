//! Bằng chứng "tài khoản đã bị xoá" (`audit_forgotten`, [`ForgottenSubject`]) và việc ký lại chúng khi xoay khoá chuỗi.
//! Cùng bảng giữ bằng chứng bỏ dữ liệu riêng một dòng ([`entry_proof`], bản nâng cấp `u0003_unkeyed_hashes`): ký, nhận
//! và bàn giao như nhau, nhưng không phải tài khoản đã xoá.
//!
//! Bằng chứng ký HMAC (khách, id khoá, subject) bằng khoá chuỗi của khách. Nó không gắn với vị trí nào trong chuỗi, nên
//! khác dòng chuỗi (khoá đã nghỉ chỉ ký được tới mốc nghỉ của nó), một khoá đã nghỉ bị lộ ký được bằng chứng giả vào bất
//! kỳ lúc nào. Vì vậy kiểm chuỗi chỉ nhận bằng chứng ký đúng bằng khoá đang hoạt động, hay bằng khoá đã nghỉ mà còn ký
//! được đầu chuỗi hiện tại (mốc nghỉ không trước số thứ tự của đầu chuỗi: lượt xoay khoá chưa xong — nhận nó không mở
//! thêm gì, vì khoá đó vốn ký được đầu chuỗi ở đây).
//!
//! **Bàn giao** ([`hand_over`]) chỉ chạy trong task xoay khoá (`crate::rotation`), do người vận hành chạy: ký lại bằng
//! khoá mới mọi bằng chứng ký đúng bằng khoá chờ bàn giao (theo lô, mỗi lô một transaction ngắn khoá đầu chuỗi), rồi nối
//! một dòng [`KEY_CHANGED`] ký bằng khoá mới — đẩy đầu chuỗi qua mốc nghỉ, từ đó khoá cũ không còn được nhận. Không có
//! đường tự động nào ký lại: trạng thái "vừa xoay khoá" (đầu chuỗi ký bằng khoá cũ ở mốc nghỉ) thì kẻ có khoá cũ cộng
//! quyền ghi database dựng lại được bất kỳ lúc nào, nên một bước tự ký lại sẽ "rửa" bằng chứng giả. Bộ ghi, job dọn,
//! tách / gộp gặp lượt xoay chưa xong thì từ chối ([`rotation_unfinished`]); doctor báo. Chạy lại hay chạy đồng thời vô
//! hại: mỗi lô đọc lại đầu chuỗi dưới khoá, bằng chứng đã ký lại không còn khớp khoá cũ, xong thì không còn khoá chờ.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::db::{AcceptedBy, Access, Expr, Handle, Queries as _, Tenant, TenantKey, Tx};
use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::secret::{constant_time_eq, hex, hmac_sha256};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{TimeUnit, Timestamp};
use autoxide_kernel::unstable::security::{DataKey, DataKeysOn};
use uuid::Uuid;

use crate::chain::{self, ChainKeys, HeadState};
use crate::entity::{AuditEntry, ChainHead, ChainedEntry, ForgottenSubject};

/// Subject có bằng chứng đã xoá ([`subjects`]), kèm lần xoá sau cùng.
pub(crate) type Forgotten = HashMap<String, Timestamp>;

/// `action` của dòng bàn giao: khoá chuỗi của khách đã đổi và bằng chứng đã được ký lại bằng khoá mới.
pub(crate) const KEY_CHANGED: &str = "audit.chain_key_changed";

/// "Subject" của bằng chứng bỏ dữ liệu một dòng (không phải cả tài khoản): dòng `id` ghi giá trị băm không khoá của bản
/// cũ, đã bỏ dữ liệu bằng bản nâng cấp `u0003_unkeyed_hashes`. Kiểm chuỗi nhận dòng đã bỏ dữ liệu có bằng chứng này như
/// dòng của tài khoản đã xoá; bộ ghi không coi nó là tài khoản đã xoá (tra đúng subject `auth.user:<id>`).
pub(crate) fn entry_proof(id: Uuid) -> String {
    format!("{ENTRY_PROOF}{id}")
}

/// Tiền tố của [`entry_proof`].
pub(crate) const ENTRY_PROOF: &str = "audit.entry:";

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

/// Ghi bằng chứng đã xoá tài khoản cho từng (subject, lúc bị xoá) trong `subjects`, ký bằng `key`; `created_at` là lúc bị
/// xoá, bộ ghi so event với nó. Đã có thì ký lại và giữ lần xoá muộn hơn: tài khoản có lại rồi bị xoá lần nữa. Gọi trong
/// transaction xoá dòng xoá tài khoản theo thời hạn lưu (`crate::retention`), chép dòng đã bỏ dữ liệu sang khách
/// nhận khi tách / gộp (`crate::relocation`) và bỏ dữ liệu dòng băm kiểu cũ (`u0003_unkeyed_hashes`, với
/// [`entry_proof`]); `key` là khoá sẽ ký đầu chuỗi trong cùng transaction (khoá đang hoạt động).
pub(crate) async fn remember<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    key: &DataKey,
    subjects: impl IntoIterator<Item = (String, Timestamp)>,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    for (subject, at) in subjects {
        let mac = mac(key, tenant, &subject);
        let later = Expr::case_when(
            ForgottenSubject::CREATED_AT.lt(at),
            Expr::value(at),
            ForgottenSubject::CREATED_AT.expr(),
        );
        let row = ForgottenSubject {
            tenant_id: tenant,
            mac: mac.clone(),
            subject,
            key_id: key.id(),
            created_at: at,
        };
        transaction
            .insert(row)
            .on_conflict_set(
                [ForgottenSubject::TENANT_ID.key(), ForgottenSubject::SUBJECT.key()],
                [
                    ForgottenSubject::KEY_ID.set_to(Expr::value(key.id())),
                    ForgottenSubject::MAC.set_to(Expr::value(mac)),
                    ForgottenSubject::CREATED_AT.set_to(later),
                ],
            )
            .exec()
            .await?;
    }
    Ok(())
}

/// Khoá đã nghỉ còn ký được đầu chuỗi `head` (mốc nghỉ không trước số thứ tự của nó — xem `chain::signs_up_to`), khi
/// đầu chuỗi ký đúng: ngay sau khi xoay khoá (một hay nhiều lần, chưa có dòng mới) là các khoá vừa nghỉ. Bằng chứng ký
/// bằng chúng chờ bàn giao; khoá như vậy vốn ký được đầu chuỗi hiện tại, nên nhận bằng chứng của nó không mở thêm gì.
fn handing_over(head: &ChainHead, tenant: TenantKey, keys: &ChainKeys) -> HashSet<Uuid> {
    if !matches!(
        chain::head_state(head, tenant, keys),
        HeadState::Signed(_) | HeadState::Downgraded
    ) {
        return HashSet::new();
    }
    let mut handing: HashSet<Uuid> = keys
        .values()
        .filter(|key| key.is_retired() && chain::signs_up_to(key) >= head.sequence)
        .map(DataKey::id)
        .collect();
    // Dấu "đã lùi" ký bằng khoá nghỉ kiểu cũ (không mốc): chính khoá đó.
    if let Some(signer) =
        head.key_id.filter(|signer| keys.get(signer).is_some_and(DataKey::is_retired))
    {
        handing.insert(signer);
    }
    handing
}

/// Lượt xoay khoá chuỗi ở khách `tenant` có đầu chuỗi `head` chưa bàn giao xong: còn khoá đã nghỉ ký được đầu chuỗi.
pub(crate) fn waiting(head: &ChainHead, tenant: TenantKey, keys: &ChainKeys) -> bool {
    !handing_over(head, tenant, keys).is_empty()
}

/// Khoá có bằng chứng được nhận ở khách `tenant` có đầu chuỗi `head`: khoá đang hoạt động và các khoá đang chờ bàn giao
/// ([`handing_over`]). Khoá đã nghỉ khác thì không.
fn trusted(head: &ChainHead, tenant: TenantKey, keys: &ChainKeys) -> HashSet<Uuid> {
    let mut trusted = handing_over(head, tenant, keys);
    trusted.extend(keys.values().filter(|key| !key.is_retired()).map(DataKey::id));
    trusted
}

/// Một dòng audit nhìn từ việc tra bằng chứng: id, subject, dữ liệu và mã băm dữ liệu.
pub(crate) trait Erasable {
    fn id(&self) -> Uuid;
    fn subject(&self) -> Option<&str>;
    /// `before`, `after`, `details`.
    fn data(&self) -> (Option<&str>, Option<&str>, Option<&str>);
    fn payload_hash(&self) -> Option<&str>;
}

impl Erasable for AuditEntry {
    fn id(&self) -> Uuid {
        self.id
    }
    fn subject(&self) -> Option<&str> {
        self.subject.as_deref()
    }
    fn data(&self) -> (Option<&str>, Option<&str>, Option<&str>) {
        (self.before.as_deref(), self.after.as_deref(), self.details.as_deref())
    }
    fn payload_hash(&self) -> Option<&str> {
        self.payload_hash.as_deref()
    }
}

impl Erasable for ChainedEntry {
    fn id(&self) -> Uuid {
        self.id
    }
    fn subject(&self) -> Option<&str> {
        self.subject.as_deref()
    }
    fn data(&self) -> (Option<&str>, Option<&str>, Option<&str>) {
        (self.before.as_deref(), self.after.as_deref(), self.details.as_deref())
    }
    fn payload_hash(&self) -> Option<&str> {
        self.payload_hash.as_deref()
    }
}

/// Dòng `row` đã bị bỏ dữ liệu: không còn `before` / `after` / `details` mà mã băm dữ liệu đã lưu không phải mã băm của
/// dữ liệu rỗng (dòng vốn không có dữ liệu, hay chưa có mã băm — mã băm tính lại từ dữ liệu rỗng — thì không cần bằng
/// chứng). Một điều kiện cho kiểm chuỗi, dọn theo thời hạn, tách / gộp.
pub(crate) fn erased(row: &impl Erasable) -> bool {
    row.data() == (None, None, None)
        && row.payload_hash().is_some_and(|hash| hash != chain::payload_hash(None, None, None))
}

/// Bằng chứng cần tra cho các dòng `rows` đã bị bỏ dữ liệu ([`erased`]): subject của dòng (tài khoản — trừ subject mang
/// tiền tố bằng chứng riêng dòng, không bao giờ là bằng chứng của dòng khác) và bằng chứng riêng của chính dòng; sắp,
/// không trùng. Đầu vào của [`subjects`] cho kiểm chuỗi, dọn theo thời hạn, tách / gộp.
pub(crate) fn needed<'a, R: Erasable + 'a>(rows: impl IntoIterator<Item = &'a R>) -> Vec<String> {
    let mut needed = Vec::new();
    for row in rows.into_iter().filter(|row| erased(*row)) {
        if let Some(subject) = row.subject().filter(|subject| !subject.starts_with(ENTRY_PROOF)) {
            needed.push(subject.to_owned());
        }
        needed.push(entry_proof(row.id()));
    }
    needed.sort_unstable();
    needed.dedup();
    needed
}

/// Subject có event xoá tài khoản trong chuỗi của khách `tenant` (chỉ dòng ĐÃ nối vào chuỗi: dòng chèn ngoài chuỗi,
/// `sequence` trống, không làm bằng chứng được), hay có bằng chứng ở `audit_forgotten` ký đúng bằng một khoá được nhận
/// với đầu chuỗi `head` ([`trusted`]); bằng chứng khác bị bỏ qua: dòng đã bỏ dữ liệu dựa vào nó bị báo. Chỉ xét các
/// subject `among` (subject và bằng chứng riêng dòng của các dòng đã bỏ dữ liệu trong một lô — kiểm chuỗi, dọn theo thời
/// hạn, tách / gộp), theo index `(tenant_id, subject, action)` và khoá chính của `audit_forgotten`: bộ nhớ theo cỡ lô
/// (cùng số dòng xoá tài khoản của các subject đó — thường một mỗi tài khoản), không bao giờ nạp mọi bằng chứng của khách.
/// Mỗi subject kèm lần xoá sau cùng.
pub(crate) async fn subjects<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    keys: &ChainKeys,
    head: &ChainHead,
    among: Vec<String>,
) -> Result<Forgotten, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    if among.is_empty() {
        return Ok(Forgotten::new());
    }
    let proofs = handle
        .find::<ForgottenSubject>()
        .filter(ForgottenSubject::TENANT_ID.eq(tenant))
        .filter(ForgottenSubject::SUBJECT.is_in(among.iter().cloned()));
    let query = handle
        .find::<ChainedEntry>()
        .filter(ChainedEntry::TENANT_ID.eq(tenant))
        .filter(ChainedEntry::ACTION.eq(USER_DELETED.to_owned()))
        .filter(ChainedEntry::SEQUENCE.is_not_null())
        .filter(ChainedEntry::SUBJECT.is_in(among.into_iter().map(Some)));
    let mut forgotten = Forgotten::new();
    let mut add = |subject: String, at: Timestamp| {
        let latest = forgotten.entry(subject).or_insert(at);
        *latest = (*latest).max(at);
    };
    for (subject, at) in
        query.select((ChainedEntry::SUBJECT, ChainedEntry::OCCURRED_AT)).all().await?
    {
        // Bằng chứng riêng dòng chỉ nhận từ `audit_forgotten` đã ký, không từ subject của một dòng xoá tài khoản.
        if let Some(subject) = subject.filter(|subject| !subject.starts_with(ENTRY_PROOF)) {
            add(subject, at);
        }
    }
    let trusted = trusted(head, tenant, keys);
    for proof in proofs.all().await? {
        let signed = trusted.contains(&proof.key_id)
            && keys.get(&proof.key_id).is_some_and(|key| signed_by(key, tenant, &proof));
        if signed {
            add(proof.subject, proof.created_at);
        }
    }
    Ok(forgotten)
}

/// Còn bằng chứng ký bằng khoá đang chờ bàn giao ([`handing_over`]) ở khách `tenant` có đầu chuỗi `head`: lượt xoay
/// khoá chưa xong. Nối dòng mới (đẩy đầu chuỗi qua mốc nghỉ) lúc này thì các bằng chứng đó không còn được nhận, nên bộ
/// ghi, job dọn, tách / gộp từ chối ([`rotation_unfinished`]) — chỉ task xoay khoá ký lại. Chỉ tốn một câu ngay sau khi
/// xoay khoá (khi có khoá chờ bàn giao).
pub(crate) async fn handover_pending<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    head: &ChainHead,
    keys: &ChainKeys,
) -> Result<bool, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let handing = handing_over(head, tenant, keys);
    if handing.is_empty() {
        return Ok(false);
    }
    handle
        .find::<ForgottenSubject>()
        .filter(ForgottenSubject::TENANT_ID.eq(tenant))
        .filter(ForgottenSubject::KEY_ID.is_in(handing))
        .exists()
        .await
}

/// Lỗi khi lượt xoay khoá chuỗi của khách `tenant` chưa xong ([`handover_pending`]): không nối gì.
pub(crate) fn rotation_unfinished(tenant: TenantKey) -> Error {
    Error::internal(format!(
        "the audit chain key of tenant {} was rotated but its account-deletion proofs are not signed again yet; \
         nothing is appended. If you started that rotation, finish it with `{program} task audit.rotate_chain_key \
         confirm=true resume=true`; if nobody did, do NOT resume it — someone with write access to the database may \
         have changed the chain head: restore it from a backup",
        tenant.as_uuid(),
        program = autoxide_kernel::program::name()
    ))
}

/// Kết quả một lô bàn giao.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Còn bằng chứng sau subject này.
    More(String),
    /// Không còn khoá nào chờ bàn giao (vừa bàn giao xong, hay không có gì phải bàn giao).
    Done,
}

/// Ký lại bằng `key` tối đa `limit` bằng chứng của khách `tenant` ký đúng bằng một khoá trong `handing`, subject sau
/// `after`: (số đã ký lại, subject cuối của lô, còn dòng sau lô không).
async fn resign_page<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    key: &DataKey,
    known: &ChainKeys,
    handing: &HashSet<Uuid>,
    after: Option<&str>,
    limit: u64,
) -> Result<(u64, Option<String>, bool), Error>
where
    Tenant: AcceptedBy<A>,
{
    let mut query = transaction
        .find::<ForgottenSubject>()
        .filter(ForgottenSubject::TENANT_ID.eq(tenant))
        .filter(ForgottenSubject::KEY_ID.is_in(handing.iter().copied()));
    if let Some(after) = after {
        query = query.filter(ForgottenSubject::SUBJECT.gt(after.to_owned()));
    }
    // Đọc thừa một dòng: lô ký lại bằng chứng cuối cũng là lô nối dòng bàn giao (không để một lô rỗng sau đó, lúc bộ
    // ghi đã chen vào được).
    let mut proofs =
        query.order_asc(ForgottenSubject::SUBJECT).limit(limit.saturating_add(1)).all().await?;
    let more = proofs.len() as u64 > limit;
    proofs.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let mut resigned = 0;
    for proof in &proofs {
        // Bằng chứng ký sai: không ký lại (kiểm chuỗi không nhận nó, trước hay sau bàn giao).
        let Some(signer) =
            known.get(&proof.key_id).filter(|signer| signed_by(signer, tenant, proof))
        else {
            continue;
        };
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
    Ok((resigned, proofs.last().map(|proof| proof.subject.clone()), more))
}

/// Một lô bàn giao trong `transaction`, với `head` vừa khoá: ký lại bằng `key` (khoá đang hoạt động; `known` có nó và
/// mọi khoá khác của khách) tối đa `limit` bằng chứng ký đúng bằng một khoá chờ bàn giao, subject sau `after`. Hết bằng
/// chứng thì nối dòng [`KEY_CHANGED`] ký bằng `key` và dời đầu chuỗi tới nó (qua mốc nghỉ của mọi khoá chờ bàn giao).
/// Trả số bằng chứng đã ký lại. Đầu chuỗi không ký đúng thì từ chối (không ký lại gì: ký lại là "rửa" chuỗi đã bị sửa).
pub(crate) async fn hand_over_step<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    head: &ChainHead,
    key: &DataKey,
    known: &ChainKeys,
    after: Option<&str>,
    limit: u64,
) -> Result<(u64, Step), Error>
where
    Tenant: AcceptedBy<A>,
{
    let state = chain::head_state(head, tenant, known);
    let HeadState::Signed(_) = state else { return Err(chain::head_refused(state)) };
    let handing = handing_over(head, tenant, known);
    if handing.is_empty() {
        return Ok((0, Step::Done));
    }
    // Chỉ bàn giao cho khoá đang hoạt động (bản nhớ đệm cũ có thể là khoá vừa nghỉ: ký lại bằng nó là hỏng chuỗi).
    if known.get(&key.id()).is_none_or(DataKey::is_retired) {
        return Err(Error::internal(
            "the audit chain key changed while it was being rotated; run the rotation again",
        ));
    }
    let (mut resigned, last, more) =
        resign_page(transaction, tenant, key, known, &handing, after, limit).await?;
    if let Some(last) = last
        && more
    {
        return Ok((resigned, Step::More(last)));
    }
    // Lô cuối, giữ khoá đầu chuỗi: kiểm lại từ đầu. Bằng chứng ghi trong lúc bàn giao (bỏ dữ liệu dòng băm kiểu cũ —
    // `audit.clear_unkeyed_hashes` — đã đọc khoá trước lượt xoay, ký bằng khoá cũ) có subject trước con trỏ thì các lô
    // trước đã đi qua: nối dòng bàn giao lúc này là bỏ chúng lại với khoá đã nghỉ, kiểm chuỗi không nhận nữa. Bằng chứng
    // đã ký lại mang khoá mới nên lượt quét này thường rỗng; dòng ký sai thì bỏ qua (con trỏ vẫn tiến). Ký lại đủ một lô
    // mà còn dòng thì trả lô kế (transaction ghi ngắn: không ký lại hàng nghìn bằng chứng trong một transaction); lần sau
    // đi tiếp từ đó rồi lại kiểm từ đầu (dòng đã ký lại mang khoá mới, không đọc lại).
    if after.is_some() {
        let mut cursor: Option<String> = None;
        let mut redone = 0;
        loop {
            let (count, last, more) =
                resign_page(transaction, tenant, key, known, &handing, cursor.as_deref(), limit)
                    .await?;
            resigned += count;
            redone += count;
            match last {
                Some(last) if more => {
                    if redone >= limit {
                        return Ok((resigned, Step::More(last)));
                    }
                    cursor = Some(last);
                }
                _ => break,
            }
        }
        // Lượt kiểm đi hết trong transaction này, giữ khoá đầu chuỗi (bên ghi bằng chứng cũng giữ nó): không dòng nào
        // chen vào được trước khi nối dòng bàn giao.
    }
    let mut previous: Vec<Uuid> = handing.into_iter().collect();
    previous.sort_unstable();
    let linked = chain::link(key, tenant, head, &key_changed(tenant, &previous, key.id()));
    let (sequence, hash) =
        (linked.sequence.unwrap_or_default(), linked.chain_hash.clone().unwrap_or_default());
    transaction.insert(linked).exec().await?;
    chain::advance(transaction, tenant, key, known, head, sequence, &hash).await?;
    Ok((resigned, Step::Done))
}

/// Dòng [`KEY_CHANGED`] của khách `tenant`: các khoá `previous` nhường cho khoá `next`. Không về tài khoản nào (không
/// bị bỏ dữ liệu), thuộc nút gốc của khách.
fn key_changed(tenant: TenantKey, previous: &[Uuid], next: Uuid) -> AuditEntry {
    let details = serde_json::json!({ "previous_key_ids": previous, "key_id": next }).to_string();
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
        request_id: None,
        client_ip: None,
        client_port: None,
        origin_mac: None,
    }
}

/// Bàn giao ở khách `tenant` (xem đầu file), mỗi transaction tối đa `batch` bằng chứng: chỉ task xoay khoá gọi
/// (`crate::rotation`). Trả số bằng chứng đã ký lại. Không có gì phải bàn giao thì chỉ tốn một transaction đọc đầu
/// chuỗi.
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
                    hand_over_step(&transaction, id, &head, key, known, cursor, batch).await?;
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

#[cfg(test)]
#[path = "forgotten_index_tests.rs"]
mod index_tests;
