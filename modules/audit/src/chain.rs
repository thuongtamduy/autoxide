//! Chuỗi băm của audit log: sửa, xoá hay chèn một dòng cũ đều bị phát hiện.
//!
//! Mỗi dòng mang:
//!
//! - `sequence`: số thứ tự trong chuỗi, 1, 2, 3… không hở;
//! - `payload_hash`: mã băm của phần dữ liệu (`before`, `after`, `details`) — phần có thể chứa
//!   dữ liệu cá nhân;
//! - `chain_hash`: mã băm của `chain_hash` dòng trước, các cột còn lại của dòng (ai, làm gì, với
//!   bản ghi nào, lúc nào) và `payload_hash`.
//!
//! Bảng `audit_chain` giữ đầu chuỗi (số thứ tự và mã băm của dòng cuối): xoá dòng ở cuối cũng bị
//! phát hiện. **Mỗi khách một chuỗi** (bước 33): số thứ tự, đầu chuỗi và việc kiểm đều theo
//! khách; dữ liệu của khách này không chen vào chuỗi của khách khác. Ghi một dòng mới khoá đầu chuỗi tới hết transaction, nên các dòng nối đuôi nhau
//! trên cả SQLite và Postgres.
//!
//! **Xoá dữ liệu cá nhân vẫn giữ được chuỗi:** khi tài khoản bị xoá, audit bỏ `before` / `after` /
//! `details` của các dòng về tài khoản đó nhưng giữ `payload_hash` (chuỗi chỉ băm `payload_hash`,
//! không băm dữ liệu). Lúc kiểm, dòng đã bỏ dữ liệu chỉ được chấp nhận khi chuỗi có event xoá tài
//! khoản cùng `subject` — bỏ dữ liệu của dòng khác vẫn bị báo.
//!
//! **Chuỗi có khoá `audit-v2`** (bước 71 G16): `v1` không có khoá, nên ai ghi được database thì tính lại được cả
//! chuỗi. Từ `v2`, mỗi dòng mới là HMAC-SHA256 dưới khoá chuỗi của khách (`kernel_data_keys`, loại `chain`, purpose
//! [`KEY_PURPOSE`], bọc bằng khoá của bản cài — không bằng khoá của khách, nên xoá khách vẫn kiểm được phần audit
//! luật buộc giữ). Dòng ghi id khoá đã ký; xoay khoá thì khoá cũ giữ lại để kiểm. Đầu chuỗi cũng được ký (khách, số
//! thứ tự, mã băm, điểm chuyển `v2_from`) và **mọi** đầu chuỗi đều phải có chữ ký (data upgrade
//! `u0001_sign_chain_heads` ký đầu chuỗi có sẵn; bộ ghi, tách / gộp và lần chạy lại của data upgrade không bao giờ ký
//! lại đầu chuỗi chưa ký hay ký sai), nên kẻ chỉ có quyền ghi database không sửa, không chèn, không hạ chuỗi về `v1`
//! mà không bị báo — trừ khi xoá luôn các dòng khoá chuỗi trong `kernel_data_keys` rồi chờ data upgrade chạy lại
//! (cùng nhóm "dựng lại cả chuỗi", việc của neo ra ngoài). Dòng `v1` (trước `v2_from`) giữ nguyên cách băm cũ. Còn hở (việc của neo ra ngoài —
//! checkpoint): đặt lại một đầu chuỗi đã ký **cũ** (lấy từ một bản backup) rồi xoá các dòng sau nó, hay khôi phục cả
//! database về một bản cũ nhất quán — chữ ký không gắn với thứ gì tăng dần nằm ngoài database.
//!
//! Cách băm dưới đây là định dạng lưu trữ: đổi nó làm mọi chuỗi đã ghi thành "bị sửa". Cần đổi
//! thì thêm phiên bản mới, không sửa bản `v1` / `v2`.

use autoxide_kernel::db::{
    AcceptedBy, Access, ControlPlane, Handle, Queries as _, Tenant, TenantKey, Tx,
};
use autoxide_kernel::doctor::{Finding, Probe};
use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::provider::{constant_time_eq, hex, hmac_sha256};
use autoxide_kernel::tenancy::{TenantId, TenantStatus};
use autoxide_kernel::time::{Precision, Timestamp};
use autoxide_kernel::unstable::security::{DataKey, DataKeys, DataKeysOn, KeyKind};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use crate::entity::{AuditEntry, ChainHead, ChainedEntry};

/// Khoá chính của dòng duy nhất trong `audit_chain`.
pub(crate) const HEAD: &str = "entries";

/// Purpose của khoá chuỗi trong `kernel_data_keys` (loại `chain`).
pub(crate) const KEY_PURPOSE: &str = "kernel.audit_chain";

/// Mọi khoá chuỗi của một khách (kể cả khoá đã nghỉ), theo id.
pub(crate) type ChainKeys = HashMap<Uuid, DataKey>;

/// Khoá chuỗi đang ký của khách `tenant` (tạo nếu chưa có), trên database `keys` trỏ tới. Gọi trước transaction ghi.
pub(crate) async fn active_key(keys: &DataKeysOn, tenant: TenantKey) -> Result<DataKey, Error> {
    keys.active(TenantId::from_uuid(tenant.as_uuid()), KEY_PURPOSE, KeyKind::Chain).await
}

/// Mọi khoá chuỗi của khách `tenant`, để kiểm.
pub(crate) async fn keys_of(keys: &DataKeysOn, tenant: TenantKey) -> Result<ChainKeys, Error> {
    let all = keys.all(TenantId::from_uuid(tenant.as_uuid()), KEY_PURPOSE, KeyKind::Chain).await?;
    Ok(all.into_iter().map(|key| (key.id(), key)).collect())
}

/// Các cột của một dòng mà chuỗi băm bảo vệ.
pub(crate) struct Link<'a> {
    pub sequence: i64,
    pub id: Uuid,
    pub module: &'a str,
    pub action: &'a str,
    pub actor_user_id: Option<Uuid>,
    pub actor_api_key_id: Option<Uuid>,
    pub actor_kind: Option<&'a str>,
    pub subject: Option<&'a str>,
    pub occurred_at: Timestamp,
    pub recorded_at: Timestamp,
    pub payload_hash: &'a str,
}

// Hai Record của cùng bảng có cùng tên trường: một khuôn cho cả hai, khỏi chép tay.
macro_rules! link_of {
    ($row:expr, $sequence:expr, $payload_hash:expr) => {
        Link {
            sequence: $sequence,
            id: $row.id,
            module: &$row.module,
            action: &$row.action,
            actor_user_id: $row.actor_user_id,
            actor_api_key_id: $row.actor_api_key_id,
            actor_kind: $row.actor_kind.as_deref(),
            subject: $row.subject.as_deref(),
            occurred_at: $row.occurred_at,
            recorded_at: $row.recorded_at,
            payload_hash: $payload_hash,
        }
    };
}

impl<'a> Link<'a> {
    pub(crate) fn of(row: &'a AuditEntry, sequence: i64, payload_hash: &'a str) -> Self {
        link_of!(row, sequence, payload_hash)
    }

    pub(crate) fn of_chained(row: &'a ChainedEntry, sequence: i64, payload_hash: &'a str) -> Self {
        link_of!(row, sequence, payload_hash)
    }
}

/// Mã băm của phần dữ liệu một dòng.
pub(crate) fn payload_hash(
    before: Option<&str>,
    after: Option<&str>,
    details: Option<&str>,
) -> String {
    let mut text = String::from("audit-payload-v1");
    for part in [before, after, details] {
        push(&mut text, part);
    }
    autoxide_kernel::secret::sha256(&text)
}

/// Mã băm `v1` của `link` nối sau dòng có mã băm `previous` (`""` cho dòng đầu tiên).
pub(crate) fn chain_hash(previous: &str, link: &Link<'_>) -> String {
    autoxide_kernel::secret::sha256(&link_text(String::from("audit-v1"), previous, link))
}

/// Mã `v2` của `link` (khách `tenant`) nối sau `previous`: HMAC-SHA256 dưới khoá chuỗi `key`, dạng hex. Khách và id
/// khoá nằm trong phần được ký: dòng chép sang khách khác hay đổi id khoá đều không khớp.
pub(crate) fn chain_hash_v2(
    key: &DataKey,
    tenant: TenantKey,
    previous: &str,
    link: &Link<'_>,
) -> String {
    let mut text = String::from("audit-v2");
    push(&mut text, Some(&tenant.as_uuid().to_string()));
    push(&mut text, Some(&key.id().to_string()));
    hex(&hmac_sha256(key.bytes(), link_text(text, previous, link).as_bytes()))
}

/// Chữ ký của đầu chuỗi: khách, số thứ tự, mã băm của dòng cuối, điểm chuyển.
fn head_mac(key: &DataKey, tenant: TenantKey, sequence: i64, hash: &str, v2_from: i64) -> String {
    let mut text = String::from("audit-v2-head");
    for part in [
        tenant.as_uuid().to_string(),
        key.id().to_string(),
        sequence.to_string(),
        hash.to_owned(),
        v2_from.to_string(),
    ] {
        push(&mut text, Some(&part));
    }
    hex(&hmac_sha256(key.bytes(), text.as_bytes()))
}

/// Chuỗi đem băm của `link` sau `previous`, nối vào `text` (đã có tiền tố phiên bản).
fn link_text(mut text: String, previous: &str, link: &Link<'_>) -> String {
    let sequence = link.sequence.to_string();
    let (id, user, key) = (
        link.id.to_string(),
        link.actor_user_id.map(|id| id.to_string()),
        link.actor_api_key_id.map(|id| id.to_string()),
    );
    // Thời gian băm ở độ chính xác micro giây: đúng độ chính xác cả hai database lưu, nên đọc
    // lại từ database nào cũng cho cùng một chuỗi.
    let occurred = link.occurred_at.to_rfc3339_opts(Precision::Micros, true);
    let recorded = link.recorded_at.to_rfc3339_opts(Precision::Micros, true);
    for part in [
        Some(previous),
        Some(sequence.as_str()),
        Some(id.as_str()),
        Some(link.module),
        Some(link.action),
        user.as_deref(),
        key.as_deref(),
        link.actor_kind,
        link.subject,
        Some(occurred.as_str()),
        Some(recorded.as_str()),
        Some(link.payload_hash),
    ] {
        push(&mut text, part);
    }
    text
}

/// Dòng `row` nối vào chuỗi sau `head`, ký bằng `key`: trả dòng đã điền vị trí, mã và id khoá.
pub(crate) fn link(
    key: &DataKey,
    tenant: TenantKey,
    head: &ChainHead,
    row: &AuditEntry,
) -> AuditEntry {
    let sequence = head.sequence + 1;
    let payload = row.payload_hash.as_deref().unwrap_or_default();
    let hash = chain_hash_v2(key, tenant, &head.hash, &Link::of(row, sequence, payload));
    AuditEntry {
        sequence: Some(sequence),
        chain_hash: Some(hash),
        chain_key_id: Some(key.id()),
        ..row.clone()
    }
}

/// Nối một phần vào chuỗi đem băm: `|<độ dài>:<giá trị>` hoặc `|-` khi không có. Ghi độ dài nên
/// không thể dời ranh giới giữa hai phần để ra cùng một chuỗi.
fn push(text: &mut String, part: Option<&str>) {
    match part {
        Some(value) => {
            text.push('|');
            text.push_str(&value.len().to_string());
            text.push(':');
            text.push_str(value);
        }
        None => text.push_str("|-"),
    }
}

// Các hàm dưới nhận transaction của một khách (`TenantTx`, bộ ghi) hay của mọi khách (`AllTenantsTx`, tách / gộp
// khách): `Tenant: AcceptedBy<A>` là điều kiện để handle loại `A` đọc / ghi được bảng cấp khách. Mỗi câu vẫn lọc theo
// `tenant` truyền vào, nên trên handle mọi khách cũng chỉ chạm chuỗi của đúng khách đó.

/// Khoá đầu chuỗi của khách `tenant` tới hết `transaction` và trả (số thứ tự, mã băm) của dòng
/// cuối. Đầu chuỗi gieo khi tạo khách ([`seed_head`]); khách mặc định có từ migration `m0004`.
pub(crate) async fn lock_head<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
) -> Result<ChainHead, Error>
where
    Tenant: AcceptedBy<A>,
{
    transaction
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::NAME.eq(HEAD.to_owned()))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| Error::internal("audit_chain has no head row; run `autoxide migrate up`"))
}

/// Gieo đầu chuỗi trống (số thứ tự 0, đã ký bằng `key`) cho khách `tenant`. Chạy lại vô hại: đã có thì giữ nguyên.
pub(crate) async fn seed_head<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    key: &DataKey,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    let row = ChainHead {
        tenant_id: tenant,
        name: HEAD.to_owned(),
        sequence: 0,
        hash: String::new(),
        v2_from: Some(1),
        key_id: Some(key.id()),
        mac: Some(head_mac(key, tenant, 0, "", 1)),
    };
    transaction
        .insert(row)
        .on_conflict_do_nothing([ChainHead::TENANT_ID.key(), ChainHead::NAME.key()])
        .exec()
        .await?;
    Ok(())
}

/// Trạng thái chữ ký của đầu chuỗi `head` của khách `tenant`, với mọi khoá chuỗi `keys` của khách.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeadState {
    /// Ký đúng; điểm chuyển `v2_from`.
    Signed(i64),
    /// Đã lùi về `v1` bằng data upgrade (dấu "đã lùi" ký đúng): chỉ lần ký lại của data upgrade nhận.
    Downgraded,
    /// Chưa từng ký (cột chữ ký trống: ngay sau migration `m0008`, trước data upgrade).
    Unsigned,
    /// Ký bằng khoá không có trong `keys`.
    UnknownKey,
    /// Chữ ký không khớp, hay thiếu một phần.
    Forged,
}

/// Kiểm chữ ký của đầu chuỗi.
pub(crate) fn head_state(head: &ChainHead, tenant: TenantKey, keys: &ChainKeys) -> HeadState {
    let (Some(key_id), Some(mac)) = (head.key_id, head.mac.as_deref()) else {
        return if head.v2_from.is_none() && head.key_id.is_none() && head.mac.is_none() {
            HeadState::Unsigned
        } else {
            HeadState::Forged
        };
    };
    let Some(key) = keys.get(&key_id) else { return HeadState::UnknownKey };
    let matches = |wanted: String| constant_time_eq(wanted.as_bytes(), mac.as_bytes());
    match head.v2_from {
        Some(from)
            if (1..=head.sequence + 1).contains(&from)
                && matches(head_mac(key, tenant, head.sequence, &head.hash, from)) =>
        {
            HeadState::Signed(from)
        }
        None if matches(downgrade_mac(key, tenant, head.sequence, &head.hash)) => {
            HeadState::Downgraded
        }
        _ => HeadState::Forged,
    }
}

/// Dấu "đã lùi về `v1`" của đầu chuỗi: data upgrade lùi ký nó, để chạy lại lượt lùi (hay lượt ký lại) phân biệt được
/// với đầu chuỗi bị xoá chữ ký.
fn downgrade_mac(key: &DataKey, tenant: TenantKey, sequence: i64, hash: &str) -> String {
    let mut text = String::from("audit-v1-downgraded");
    for part in
        [tenant.as_uuid().to_string(), key.id().to_string(), sequence.to_string(), hash.to_owned()]
    {
        push(&mut text, Some(&part));
    }
    hex(&hmac_sha256(key.bytes(), text.as_bytes()))
}

/// Lỗi khi đầu chuỗi không ký đúng: không nối thêm, không ký lại — ký lại sẽ "rửa" chuỗi đã bị sửa.
pub(crate) fn head_refused(state: HeadState) -> Error {
    Error::internal(format!(
        "the audit chain head is not validly signed ({state:?}): the audit log was tampered with, or a \
         rollback was left half done (then run the rollback again, then `autoxide migrate up`); nothing \
         is appended — run `autoxide doctor`"
    ))
}

/// Dời đầu chuỗi của khách `tenant` (đang là `head`, đã khoá, ĐÃ KÝ ĐÚNG — kiểm bằng [`head_state`] với `keys`) tới
/// dòng (`sequence`, `hash`) và ký lại bằng `key`. Đầu chuỗi chưa ký hay ký sai thì từ chối.
pub(crate) async fn advance<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    key: &DataKey,
    keys: &ChainKeys,
    head: &ChainHead,
    sequence: i64,
    hash: &str,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    let HeadState::Signed(v2_from) = head_state(head, tenant, keys) else {
        return Err(head_refused(head_state(head, tenant, keys)));
    };
    write_head(transaction, tenant, key, sequence, hash, Some(v2_from)).await
}

/// Ký đầu chuỗi lần đầu (data upgrade `u0001`): chỉ khi `head` chưa từng ký hay mang dấu "đã lùi" hợp lệ. Điểm chuyển
/// là dòng kế tiếp.
pub(crate) async fn sign_head<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    key: &DataKey,
    keys: &ChainKeys,
    head: &ChainHead,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    match head_state(head, tenant, keys) {
        HeadState::Unsigned | HeadState::Downgraded => {
            write_head(transaction, tenant, key, head.sequence, &head.hash, Some(head.sequence + 1))
                .await
        }
        HeadState::Signed(_) => Ok(()),
        state => Err(head_refused(state)),
    }
}

/// Ghi đầu chuỗi (`v2_from` có: ký `v2`; không: dấu "đã lùi").
pub(crate) async fn write_head<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    key: &DataKey,
    sequence: i64,
    hash: &str,
    v2_from: Option<i64>,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    let mac = match v2_from {
        Some(from) => head_mac(key, tenant, sequence, hash, from),
        None => downgrade_mac(key, tenant, sequence, hash),
    };
    let updated = transaction
        .update::<ChainHead>()
        .set(ChainHead::SEQUENCE, sequence)
        .set(ChainHead::HASH, hash.to_owned())
        .set(ChainHead::V2_FROM, v2_from)
        .set(ChainHead::KEY_ID, Some(key.id()))
        .set(ChainHead::MAC, Some(mac))
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::NAME.eq(HEAD.to_owned()))
        .exec()
        .await?;
    // Đầu chuỗi đã khoá trước trong cùng transaction nên luôn có; không có thì dừng cả transaction (dòng vừa thêm bị
    // huỷ) thay vì để chuỗi lệch đầu — như SeaORM báo `RecordNotUpdated` trước đây.
    if updated == 0 {
        return Err(Error::internal("audit_chain has no head row; run `autoxide migrate up`"));
    }
    Ok(())
}

/// Thời gian tối đa cho bước kiểm chuỗi của `autoxide doctor`: đọc lại cả audit log.
pub(crate) const VERIFY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Số dòng đọc mỗi lần khi kiểm chuỗi.
const BATCH: u64 = 1000;

/// Kết quả kiểm chuỗi.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Chuỗi còn nguyên; số dòng đã kiểm.
    Intact(u64),
    /// Dòng đầu tiên không khớp (số thứ tự mong đợi, ID nếu có dòng, lý do).
    Broken { sequence: i64, id: Option<Uuid>, reason: &'static str },
}

/// Kiểm cả chuỗi của khách `tenant` từ dòng đầu tới đầu chuỗi, dừng ở dòng hỏng đầu tiên, với mọi khoá chuỗi
/// `keys` của khách. `handle` thường là một snapshot (mọi lần đọc thấy cùng một trạng thái); `keys` đọc SAU khi mở
/// snapshot để có đủ khoá của mọi dòng snapshot thấy.
pub(crate) async fn verify<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    keys: &ChainKeys,
) -> Result<Verdict, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let head = handle
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::NAME.eq(HEAD.to_owned()))
        .one()
        .await?
        .ok_or_else(|| Error::internal("audit_chain has no head row"))?;
    // Đầu chuỗi chưa ký thì coi mọi dòng là `v1` để còn chỉ ra dòng hỏng; đầu chuỗi vẫn bị báo ở cuối.
    let v2_from = head.v2_from.unwrap_or(i64::MAX);
    // Subject đã có event xoá tài khoản: dòng về chúng được phép đã bỏ dữ liệu.
    let forgotten: HashSet<String> = handle
        .find::<ChainedEntry>()
        .filter(ChainedEntry::TENANT_ID.eq(tenant))
        .filter(ChainedEntry::ACTION.eq(USER_DELETED.to_owned()))
        .filter(ChainedEntry::SUBJECT.is_not_null())
        .select((ChainedEntry::SUBJECT,))
        .all()
        .await?
        .into_iter()
        .filter_map(|(subject,)| subject)
        .collect();
    let empty = payload_hash(None, None, None);
    let mut previous = String::new();
    let mut expected: i64 = 1;
    loop {
        let rows = handle
            .find::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(tenant))
            .filter(ChainedEntry::SEQUENCE.gte(Some(expected)))
            .order_asc(ChainedEntry::SEQUENCE)
            .limit(BATCH)
            .all()
            .await?;
        let count = rows.len();
        for row in &rows {
            let broken = |reason| Verdict::Broken { sequence: expected, id: Some(row.id), reason };
            let (Some(sequence), Some(stored_payload), Some(stored_chain)) =
                (row.sequence, row.payload_hash.as_deref(), row.chain_hash.as_deref())
            else {
                return Ok(broken("the entry has no place in the chain"));
            };
            if sequence != expected {
                return Ok(Verdict::Broken {
                    sequence: expected,
                    id: None,
                    reason: "the entry is missing (deleted)",
                });
            }
            let data = (row.before.as_deref(), row.after.as_deref(), row.details.as_deref());
            let cleared = data == (None, None, None);
            if cleared && stored_payload != empty {
                let allowed =
                    row.subject.as_ref().is_some_and(|subject| forgotten.contains(subject));
                if !allowed {
                    return Ok(broken("its data was removed without an account deletion"));
                }
            } else if payload_hash(data.0, data.1, data.2) != stored_payload {
                return Ok(broken("its data was changed"));
            }
            let link = Link::of_chained(row, sequence, stored_payload);
            let hash = if sequence >= v2_from {
                let Some(key) = row.chain_key_id.and_then(|id| keys.get(&id)) else {
                    return Ok(broken("the entry is not signed with a known audit chain key"));
                };
                chain_hash_v2(key, tenant, &previous, &link)
            } else if row.chain_key_id.is_some() {
                return Ok(broken("the entry claims a key before the keyed part of the chain"));
            } else {
                chain_hash(&previous, &link)
            };
            if !constant_time_eq(hash.as_bytes(), stored_chain.as_bytes()) {
                return Ok(broken("the entry or the one before it was changed"));
            }
            previous = hash;
            expected += 1;
        }
        if (count as u64) < BATCH {
            break;
        }
    }
    let unchained = handle
        .find::<ChainedEntry>()
        .filter(ChainedEntry::TENANT_ID.eq(tenant))
        .filter(ChainedEntry::SEQUENCE.is_null())
        .limit(1)
        .one()
        .await?;
    if let Some(row) = unchained {
        return Ok(Verdict::Broken {
            sequence: expected,
            id: Some(row.id),
            reason: "the entry was inserted outside the chain",
        });
    }
    if head.sequence != expected - 1 || head.hash != previous {
        return Ok(Verdict::Broken {
            sequence: expected,
            id: None,
            reason: "entries at the end of the log are missing (deleted)",
        });
    }
    let head_broken = |reason| Verdict::Broken { sequence: expected, id: None, reason };
    match head_state(&head, tenant, keys) {
        HeadState::Signed(_) => {}
        HeadState::Unsigned | HeadState::Downgraded => {
            return Ok(head_broken("the head of the chain is not signed"));
        }
        HeadState::UnknownKey => {
            return Ok(head_broken("the head of the chain is signed with an unknown key"));
        }
        HeadState::Forged => return Ok(head_broken("the head of the chain was changed")),
    }
    Ok(Verdict::Intact(u64::try_from(expected - 1).unwrap_or_default()))
}

/// Bước kiểm `audit.chain` của `autoxide doctor`: kiểm chuỗi của từng khách trên từng database.
/// Kết quả kiểm một database.
#[derive(Debug, Default)]
pub(crate) struct Checked {
    /// Số dòng audit đã kiểm.
    pub entries: u64,
    /// Số checkpoint đã so.
    pub checkpoints: u64,
    /// Chỗ hỏng đầu tiên.
    pub broken: Option<String>,
    /// Khách có dòng mới mà checkpoint mới nhất đã quá cũ (job ký bị chặn hay không chạy).
    pub stale: Option<String>,
}

pub(crate) struct ChainProbe {
    pub databases: autoxide_kernel::tenancy::DatabaseRegistry,
    /// Handle control-plane của `audit`: mở handle quét mọi khách trên từng database (đếm theo module).
    pub control: ControlPlane,
    /// Khoá chuỗi của mọi khách.
    pub keys: DataKeys,
    /// Nơi lưu checkpoint neo ra ngoài (không có: bỏ phần so checkpoint).
    pub anchors: crate::anchor::Anchors,
    /// Dòng chưa có checkpoint quá tuổi này thì báo ([`crate::anchor::LATE`]; test đặt ngắn hơn).
    pub late: autoxide_kernel::time::Duration,
}

impl ChainProbe {
    /// Kiểm mọi chuỗi trên `database`, và chuỗi với checkpoint ngoài database — checkpoint mới nhất, hay mọi checkpoint
    /// khi `every_checkpoint`: (số dòng đã kiểm, số checkpoint đã so, chỗ hỏng đầu tiên nếu có).
    async fn check(
        &self,
        placement: autoxide_kernel::tenancy::PlacementId,
        database: &autoxide_kernel::database::Database,
        every_checkpoint: bool,
    ) -> Result<Checked, Error> {
        // Sổ khách đọc TRƯỚC khi mở snapshot: trong lúc snapshot mở, một kết nối đọc đã bận (pool đọc có thể chỉ có
        // một kết nối). Tra cả khách đã xoá / gộp (không có trong `all_tenants`) để biết placement và trạng thái của
        // họ; khách tra lỗi thì coi như đang phục vụ ở đây (đóng khi lỗi).
        let mut registry: std::collections::HashMap<
            Uuid,
            (autoxide_kernel::tenancy::PlacementId, TenantStatus),
        > = std::collections::HashMap::new();
        if self.anchors.get()?.is_some() {
            // tenant-scope: liệt kê khách có chuỗi trên database này để tra sổ khách trước khi kiểm.
            let chained: Vec<(TenantKey,)> = self
                .control
                .all_tenants_in(database, "list tenants with an audit chain")
                .read()
                .find::<ChainHead>()
                .select((ChainHead::TENANT_ID,))
                .all()
                .await?;
            for (tenant,) in chained {
                if let Ok(found) =
                    self.databases.tenant(TenantId::from_uuid(tenant.as_uuid())).await
                {
                    registry.insert(tenant.as_uuid(), (found.placement(), found.status()));
                }
            }
        }
        // Một bức ảnh nhất quán: dòng mới ghi giữa chừng không làm lệch đầu chuỗi với các dòng. Bước kiểm đọc
        // chuỗi của mọi khách nên dùng handle quét mọi khách (có lý do, đếm trong số đo của kernel).
        let snapshot = self
            .control
            .all_tenants_in(database, "verify every tenant's audit hash chain")
            .begin_snapshot()
            .await?;
        let tenants: Vec<(TenantKey,)> =
            snapshot.find::<ChainHead>().select((ChainHead::TENANT_ID,)).all().await?;
        let mut checked = Checked::default();
        let anchor = self.anchors.get()?;
        for (tenant,) in tenants {
            let keys = keys_of(&self.keys.on(database), tenant).await?;
            match verify(&snapshot, tenant, &keys).await? {
                Verdict::Intact(count) => checked.entries += count,
                Verdict::Broken { sequence, id, reason } => {
                    let at = id.map_or_else(String::new, |id| format!(" (id {id})"));
                    let tenant = tenant.as_uuid();
                    snapshot.finish().await?;
                    checked.broken =
                        Some(format!("tenant {tenant}: entry #{sequence}{at} — {reason}"));
                    return Ok(checked);
                }
            }
            let Some(anchor) = &anchor else { continue };
            let id = TenantId::from_uuid(tenant.as_uuid());
            // Bản sao cũ để lại trên placement nguồn sau khi dời khách (`--keep-source`): checkpoint mới hơn thuộc
            // placement hiện tại của khách, không so ở đây.
            let current = registry.get(&tenant.as_uuid()).copied();
            if current.is_some_and(|(at, _)| at != placement) {
                continue;
            }
            let checkpoints = if every_checkpoint {
                anchor.checkpoints(id).await?
            } else {
                anchor.latest(id).await?.into_iter().collect()
            };
            let head = snapshot
                .find::<ChainHead>()
                .filter(ChainHead::TENANT_ID.eq(tenant))
                .filter(ChainHead::NAME.eq(HEAD.to_owned()))
                .one()
                .await?;
            let head_sequence = head.map_or(0, |head| head.sequence);
            let anchored_up_to = checkpoints.last().map_or(0, |checkpoint| checkpoint.sequence);
            // Job ký bị chặn (lịch nằm trong chính database) thì cửa sổ tấn công dài ra: dòng đầu tiên chưa được neo
            // đã ghi quá ba chu kỳ mà vẫn chưa có checkpoint là đáng ngờ. Giờ ghi của dòng nằm trong HMAC của chuỗi nên
            // không sửa được. Khách đã xoá / gộp (job không ký nữa) không tính; khách đang dời / khởi tạo có hạn dài hơn.
            if head_sequence > anchored_up_to && checked.stale.is_none() {
                let first = snapshot
                    .find::<AuditEntry>()
                    .filter(AuditEntry::TENANT_ID.eq(tenant))
                    .filter(AuditEntry::SEQUENCE.eq(Some(anchored_up_to + 1)))
                    .one()
                    .await?;
                // Job bỏ qua khách đang dời / đang khởi tạo: với khách đó cho hạn dài hơn, không bỏ hẳn (đổi trạng thái
                // trong sổ không được thành cách tắt bước kiểm).
                let limit = match current.map(|(_, status)| status) {
                    Some(TenantStatus::Moving | TenantStatus::Provisioning) => {
                        Some(crate::anchor::LATE_WHILE_MOVING)
                    }
                    Some(TenantStatus::Deleted | TenantStatus::Merged) => None,
                    _ => Some(self.late),
                };
                if let Some(first) = first
                    && let Some(limit) = limit
                    && first.recorded_at + limit < autoxide_kernel::time::Timestamp::now()
                {
                    checked.stale = Some(format!(
                        "tenant {}: entry #{} (written {}) still has no checkpoint{}",
                        tenant.as_uuid(),
                        anchored_up_to + 1,
                        first.recorded_at,
                        if checkpoints.is_empty() {
                            " (none yet: the `audit.anchor` job may not have run since checkpoints were \
                             turned on)"
                        } else {
                            ""
                        }
                    ));
                }
            }
            if checkpoints.is_empty() {
                continue;
            }
            let sign_keys = crate::anchor::sign_keys(&self.keys.on(database), tenant).await?;
            for checkpoint in &checkpoints {
                if let Some(reason) =
                    crate::anchor::check(&snapshot, tenant, checkpoint, &sign_keys).await?
                {
                    snapshot.finish().await?;
                    checked.broken = Some(format!(
                        "tenant {}: checkpoint #{} — {reason}",
                        tenant.as_uuid(),
                        checkpoint.sequence
                    ));
                    return Ok(checked);
                }
                checked.checkpoints += 1;
            }
        }
        snapshot.finish().await?;
        Ok(checked)
    }
}

#[autoxide_kernel::async_trait]
impl Probe for ChainProbe {
    async fn probe(&self) -> Finding {
        let databases = match self.databases.databases().await {
            Ok(databases) => databases,
            Err(error) => return Finding::failed(format!("cannot list the databases: {error}")),
        };
        let (mut total, mut stale) = (0, None);
        for (placement, name, database) in databases {
            match self.check(placement, &database, false).await {
                Ok(Checked { entries, broken: None, stale: late, .. }) => {
                    total += entries;
                    stale = stale.or(late);
                }
                Ok(Checked { broken: Some(broken), .. }) => {
                    return Finding::failed(format!(
                        "The audit log was tampered with on placement `{name}`: {broken} does \
                         not match the hash chain."
                    ))
                    .with_hint(
                        "Restore the audit_entry table from a backup taken before that entry, and \
                         find out who had write access to the database.",
                    );
                }
                Err(error) => {
                    return Finding::failed(format!(
                        "cannot verify the audit log on placement `{name}`: {error}"
                    ));
                }
            }
        }
        // Xoá trọn đầu chuỗi cùng mọi dòng của một khách thì không còn chuỗi để kiểm: đối chiếu với sổ khách.
        let tenants = match self.databases.all_tenants().await {
            Ok(tenants) => tenants,
            Err(error) => return Finding::failed(format!("cannot list the tenants: {error}")),
        };
        for tenant in tenants {
            let head = tenant
                .db()
                .read()
                .find::<ChainHead>()
                .filter(ChainHead::NAME.eq(HEAD.to_owned()))
                .exists()
                .await;
            match head {
                Ok(true) => {}
                Ok(false) => {
                    return Finding::failed(format!(
                        "The audit log of tenant `{}` has no chain head: its entries were removed.",
                        tenant.slug()
                    ))
                    .with_hint(
                        "Restore the audit_entry and audit_chain tables from a backup, and find out \
                         who had write access to the database.",
                    );
                }
                Err(error) => {
                    return Finding::failed(format!(
                        "cannot read the audit chain of tenant `{}`: {error}",
                        tenant.slug()
                    ));
                }
            }
        }
        if let Some(stale) = stale {
            return Finding::failed(format!("Audit checkpoints are not being written: {stale}."))
                .with_hint(
                    "Check that the `audit.anchor` job runs (`autoxide jobs`) and that the checkpoint \
                     store is reachable; a blocked job leaves recent audit entries unprotected.",
                );
        }
        Finding::ok(format!("The audit log hash chains are intact ({total} entries)."))
    }
}

/// Task `audit.verify_anchors`: kiểm chuỗi của mọi khách với MỌI checkpoint ngoài database.
pub(crate) struct VerifyAnchors {
    pub probe: ChainProbe,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::task::TaskRun for VerifyAnchors {
    async fn run(&self, _: &autoxide_kernel::task::TaskArgs) -> Result<String, Error> {
        let Some(anchor) = self.probe.anchors.get()? else {
            return Ok(
                "No checkpoint store is configured (AUTOXIDE_AUDIT_ANCHOR_DIR or a connector \
                       module); nothing to compare."
                    .to_owned(),
            );
        };
        let (mut total, mut anchored) = (0, 0);
        let mut chained = std::collections::HashSet::new();
        // Chuỗi bị sửa báo trước; checkpoint trễ báo sau khi đã kiểm mọi placement.
        let mut late = None;
        for (placement, name, database) in self.probe.databases.databases().await? {
            let Checked { entries, checkpoints, broken, stale, .. } =
                self.probe.check(placement, &database, true).await?;
            if late.is_none() {
                late = stale.map(|stale| format!("placement `{name}`: {stale}"));
            }
            if let Some(broken) = broken {
                return Err(Error::internal(format!(
                    "the audit log on placement `{name}` does not match its checkpoints: {broken}"
                )));
            }
            total += entries;
            anchored += checkpoints;
            // tenant-scope: liệt kê khách có chuỗi trên database này, để đối chiếu với nơi lưu checkpoint.
            let heads: Vec<(TenantKey,)> = self
                .probe
                .control
                .all_tenants_in(&database, "list tenants with an audit chain")
                .read()
                .find::<ChainHead>()
                .select((ChainHead::TENANT_ID,))
                .all()
                .await?;
            // Chỉ đầu chuỗi ở placement hiện tại của khách: bản sao cũ sau khi dời khách không che việc xoá chuỗi thật.
            for (tenant,) in heads {
                let id = TenantId::from_uuid(tenant.as_uuid());
                match self.probe.databases.tenant(id).await {
                    Ok(current) if current.placement() != placement => {}
                    _ => {
                        chained.insert(tenant.as_uuid());
                    }
                }
            }
        }
        // Khách có checkpoint ở nơi lưu mà không còn chuỗi: chỉ hợp lệ khi khách đã bị xoá hẳn / gộp (bia mộ trong sổ).
        let mut gone = Vec::new();
        for id in anchor.tenants().await? {
            if chained.contains(&id.as_uuid()) {
                continue;
            }
            let erased = matches!(
                self.probe.databases.tenant(id).await.map(|tenant| tenant.status()),
                Ok(autoxide_kernel::tenancy::TenantStatus::Deleted
                    | autoxide_kernel::tenancy::TenantStatus::Merged)
            );
            if !erased {
                return Err(Error::internal(format!(
                    "tenant {} has checkpoints but no audit chain: its audit log was removed",
                    id.as_uuid()
                )));
            }
            gone.push(id);
        }
        if let Some(late) = late {
            return Err(Error::internal(format!(
                "audit checkpoints are not being written: {late}"
            )));
        }
        Ok(format!(
            "{total} audit entries intact; {anchored} checkpoint(s) in `{}` match; {} erased \
             tenant(s) still have checkpoints.",
            anchor.name(),
            gone.len()
        ))
    }
}

#[cfg(test)]
#[path = "chain_tests.rs"]
pub(crate) mod tests;
