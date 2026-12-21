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
//! phát hiện. **Mỗi khách một chuỗi**: số thứ tự, đầu chuỗi và việc kiểm đều theo
//! khách; dữ liệu của khách này không chen vào chuỗi của khách khác. Ghi một dòng mới khoá đầu chuỗi tới hết transaction, nên các dòng nối đuôi nhau
//! trên cả SQLite và Postgres.
//!
//! **Xoá dữ liệu cá nhân vẫn giữ được chuỗi:** khi tài khoản bị xoá, audit bỏ `before` / `after` /
//! `details` của các dòng về tài khoản đó nhưng giữ `payload_hash` (chuỗi chỉ băm `payload_hash`,
//! không băm dữ liệu). Lúc kiểm, dòng đã bỏ dữ liệu chỉ được chấp nhận khi chuỗi có event xoá tài
//! khoản cùng `subject` (hay bằng chứng đã ký của nó ở `audit_forgotten`, giữ lại khi dòng xoá đã bị dọn theo thời hạn
//! lưu; ký bằng khoá đang dùng — xoay khoá thì ký lại, xem `crate::forgotten`), hay có bằng chứng đã ký bỏ dữ liệu
//! riêng dòng đó (`crate::forgotten::entry_proof`) — bỏ dữ liệu của dòng khác vẫn bị báo.
//!
//! **Chuỗi có khoá `audit-v2`**: `v1` không có khoá, nên ai ghi được database thì tính lại được cả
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
//! **Thời hạn lưu** (`crate::retention`): dòng cũ hơn thời hạn bị xoá theo đoạn đầu chuỗi (số thứ tự nhỏ nhất trước),
//! không bao giờ giữa chuỗi. Đầu chuỗi giữ mốc neo của đoạn đã xoá (`pruned_to`, `pruned_hash`: số thứ tự và mã băm của
//! dòng cuối đã xoá) trong chính chữ ký của nó; kiểm chuỗi bắt đầu từ mốc đó, nên phần còn lại vẫn kiểm được và kẻ chỉ
//! ghi được database không dời mốc để xoá thêm dòng mà không bị báo.
//!
//! Cách băm dưới đây là định dạng lưu trữ: đổi nó làm mọi chuỗi đã ghi thành "bị sửa". Cần đổi
//! thì thêm phiên bản mới, không sửa bản `v1` / `v2`.

use autoxide_kernel::db::{AcceptedBy, Access, Handle, Queries as _, Tenant, TenantKey, Tx};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Precision, Timestamp};
use autoxide_kernel::unstable::doctor::{Finding, Probe};
use autoxide_kernel::unstable::provider::{constant_time_eq, hex, hmac_sha256};
use autoxide_kernel::unstable::security::{DataKey, DataKeys, DataKeysOn, KeyKind};
use autoxide_kernel::unstable::tenancy::TenantStatus;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use crate::entity::{AuditEntry, ChainHead, ChainedEntry};

/// Khoá chính của dòng duy nhất trong `audit_chain`.
pub(crate) const HEAD: &str = "entries";

/// Purpose của khoá chuỗi trong `kernel_data_keys` (loại `chain`).
pub(crate) const KEY_PURPOSE: &str = "kernel.audit_chain";

/// Mọi khoá chuỗi của một khách (kể cả khoá đã nghỉ), theo id.
pub(crate) type ChainKeys = HashMap<Uuid, DataKey>;

/// Khoá chuỗi đang ký của khách mà `keys` gắn với (tạo nếu chưa có). Gọi trước transaction ghi.
pub(crate) async fn active_key(keys: &DataKeysOn) -> Result<DataKey, Error> {
    keys.active(KEY_PURPOSE, KeyKind::Chain).await
}

/// Mọi khoá chuỗi của khách mà `keys` gắn với, để kiểm.
pub(crate) async fn keys_of(keys: &DataKeysOn) -> Result<ChainKeys, Error> {
    let all = keys.all(KEY_PURPOSE, KeyKind::Chain).await?;
    Ok(all.into_iter().map(|key| (key.id(), key)).collect())
}

/// Mã lỗi của kernel khi một khoá dữ liệu đã lưu không mở được với khoá và AAD dòng của nó nêu (dòng bị sửa tay).
pub(crate) const DATA_KEY_UNREADABLE: &str = "kernel.data_key_unreadable";

/// Lý do "chuỗi hỏng" khi một khoá chuỗi không mở được: dòng khoá bị sửa tay trong database (mốc nghỉ, trạng thái
/// nghỉ, giá trị bọc) — bằng chứng bị sửa, không phải lỗi của bước kiểm.
pub(crate) const KEY_TAMPERED: &str = "an audit chain key was changed in the database and no longer opens; restore its row from a backup";

/// Lý do khi kết quả đã lưu không ký (khoá chuỗi đang hoạt động không mở được lúc lưu) mà khoá nay đã mở được: không
/// lặp lại lý do "khoá bị sửa" (người ghi database có thể dán nó để che dòng hỏng thật), chỉ nói phải kiểm lại.
pub(crate) const UNSIGNED_RESULT: &str =
    "the last check could not be signed because a chain key did not open; request a new check";

/// Như [`KEY_TAMPERED`], cho khoá ký checkpoint.
pub(crate) const SIGN_KEY_TAMPERED: &str = "an audit checkpoint key was changed in the database and no longer opens; restore its row from a backup";

/// Kết quả nạp khoá cho bước kiểm: khoá không mở được ([`DATA_KEY_UNREADABLE`]) thành `Err(reason)` để báo chuỗi hỏng;
/// lỗi khác (database, kho khoá) vẫn là lỗi.
pub(crate) fn unless_tampered<T>(
    loaded: Result<T, Error>,
    reason: &'static str,
) -> Result<std::result::Result<T, &'static str>, Error> {
    match loaded {
        Ok(found) => Ok(Ok(found)),
        Err(error) if error.code() == DATA_KEY_UNREADABLE => Ok(Err(reason)),
        Err(error) => Err(error),
    }
}

/// [`keys_of`] cho bước kiểm ([`unless_tampered`]).
pub(crate) async fn keys_to_verify(
    keys: &DataKeysOn,
) -> Result<std::result::Result<ChainKeys, &'static str>, Error> {
    unless_tampered(keys_of(keys).await, KEY_TAMPERED)
}

/// Khoá ký đầu chuỗi, dòng và bằng chứng: khoá đang hoạt động trong danh sách `known` vừa nạp — bản nhớ đệm của
/// [`active_key`] có thể vẫn là khoá vừa nghỉ (ký bằng nó thì đầu chuỗi thành "ký bằng khoá đã nghỉ"). Không có khoá
/// đang hoạt động nào thì tạo (qua [`active_key`]).
pub(crate) async fn signing_key(keys: &DataKeysOn, known: &ChainKeys) -> Result<DataKey, Error> {
    match known.values().find(|key| !key.is_retired()) {
        Some(active) => Ok(active.clone()),
        None => active_key(keys).await,
    }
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
    /// Chữ ký nguồn request của dòng (`AuditEntry::origin_mac`), có ở mọi dòng ghi từ khi có cột đó: nằm trong mã băm
    /// chuỗi nên xoá nguồn (cả bốn cột) làm mã băm không khớp. Dòng cũ không có: không thêm phần nào.
    pub origin_mac: Option<&'a str>,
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
            origin_mac: None,
        }
    };
}

impl<'a> Link<'a> {
    pub(crate) fn of(row: &'a AuditEntry, sequence: i64, payload_hash: &'a str) -> Self {
        Link { origin_mac: row.origin_mac.as_deref(), ..link_of!(row, sequence, payload_hash) }
    }

    /// `origin_mac`: cột cùng tên của dòng (đọc riêng — `ChainedEntry` giữ đúng schema của `m0001_create_audit`).
    pub(crate) fn of_chained(
        row: &'a ChainedEntry,
        sequence: i64,
        payload_hash: &'a str,
        origin_mac: Option<&'a str>,
    ) -> Self {
        Link { origin_mac, ..link_of!(row, sequence, payload_hash) }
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

/// Mốc neo của đoạn đầu chuỗi đã xoá theo thời hạn lưu: số thứ tự và mã băm chuỗi của dòng cuối đã xoá.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pruned {
    pub sequence: i64,
    pub hash: String,
}

/// Mốc neo ghi ở đầu chuỗi `head`: `Ok(None)` khi chưa xoá dòng nào; hai cột lệch nhau (một có một trống) hay số thứ tự
/// ngoài `1..=head.sequence` thì `Err(())` — đầu chuỗi bị sửa.
pub(crate) fn pruned_of(head: &ChainHead) -> Result<Option<Pruned>, ()> {
    match (head.pruned_to, &head.pruned_hash) {
        (None, None) => Ok(None),
        (Some(sequence), Some(hash)) if (1..=head.sequence).contains(&sequence) => {
            Ok(Some(Pruned { sequence, hash: hash.clone() }))
        }
        _ => Err(()),
    }
}

/// Chữ ký của đầu chuỗi: khách, số thứ tự, mã băm của dòng cuối, điểm chuyển, và mốc neo của đoạn đã xoá khi có. Chưa
/// xoá dòng nào thì chữ ký đúng như trước khi có thời hạn lưu (không thêm phần nào).
fn head_mac(
    key: &DataKey,
    tenant: TenantKey,
    sequence: i64,
    hash: &str,
    v2_from: i64,
    pruned: Option<&Pruned>,
) -> String {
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
    if let Some(pruned) = pruned {
        for part in ["pruned".to_owned(), pruned.sequence.to_string(), pruned.hash.clone()] {
            push(&mut text, Some(&part));
        }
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
    if let Some(mac) = link.origin_mac {
        push(&mut text, Some("origin"));
        push(&mut text, Some(mac));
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
    let origin = Origin {
        id: row.id,
        request_id: row.request_id.as_deref(),
        client_ip: row.client_ip.as_deref(),
        client_port: row.client_port,
    };
    // Ký cả khi không có nguồn (event của job): dòng mới nào cũng có chữ ký nguồn, và chữ ký nằm trong mã băm chuỗi.
    let signed = AuditEntry { origin_mac: Some(origin_mac(key, tenant, &origin)), ..row.clone() };
    let hash = chain_hash_v2(key, tenant, &head.hash, &Link::of(&signed, sequence, payload));
    AuditEntry {
        sequence: Some(sequence),
        chain_hash: Some(hash),
        chain_key_id: Some(key.id()),
        ..signed
    }
}

/// Nguồn request của một dòng (xem `AuditEntry::request_id`).
pub(crate) struct Origin<'a> {
    pub id: Uuid,
    pub request_id: Option<&'a str>,
    pub client_ip: Option<&'a str>,
    pub client_port: Option<i32>,
}

impl Origin<'_> {
    pub(crate) fn present(&self) -> bool {
        self.request_id.is_some() || self.client_ip.is_some() || self.client_port.is_some()
    }
}

/// HMAC-SHA256 (hex) của nguồn request `origin` của dòng ở khách `tenant`, dưới khoá chuỗi `key` đã ký dòng. Khách, id
/// khoá và id dòng nằm trong phần được ký: chép nguồn sang dòng khác hay khách khác đều không khớp.
pub(crate) fn origin_mac(key: &DataKey, tenant: TenantKey, origin: &Origin<'_>) -> String {
    let mut text = String::from("audit-origin-v1");
    push(&mut text, Some(&tenant.as_uuid().to_string()));
    push(&mut text, Some(&key.id().to_string()));
    push(&mut text, Some(&origin.id.to_string()));
    push(&mut text, origin.request_id);
    push(&mut text, origin.client_ip);
    push(&mut text, origin.client_port.map(|port| port.to_string()).as_deref());
    hex(&hmac_sha256(key.bytes(), text.as_bytes()))
}

/// Nối một phần vào chuỗi đem băm: `|<độ dài>:<giá trị>` hoặc `|-` khi không có. Ghi độ dài nên
/// không thể dời ranh giới giữa hai phần để ra cùng một chuỗi.
pub(crate) fn push(text: &mut String, part: Option<&str>) {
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
        .ok_or_else(|| {
            Error::internal(format!(
                "audit_chain has no head row; run `{program} migrate up`",
                program = autoxide_kernel::program::name()
            ))
        })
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
        mac: Some(head_mac(key, tenant, 0, "", 1, None)),
        pruned_to: None,
        pruned_hash: None,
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
    /// Ký bằng khoá đã nghỉ, ở số thứ tự sau lúc khoá nghỉ ([`signs_up_to`]).
    RetiredKey,
    /// Chữ ký không khớp, hay thiếu một phần.
    Forged,
}

/// Kiểm chữ ký của đầu chuỗi.
pub(crate) fn head_state(head: &ChainHead, tenant: TenantKey, keys: &ChainKeys) -> HeadState {
    let Ok(pruned) = pruned_of(head) else { return HeadState::Forged };
    let (Some(key_id), Some(mac)) = (head.key_id, head.mac.as_deref()) else {
        return if head.v2_from.is_none()
            && head.key_id.is_none()
            && head.mac.is_none()
            && pruned.is_none()
        {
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
                && matches(head_mac(
                    key,
                    tenant,
                    head.sequence,
                    &head.hash,
                    from,
                    pruned.as_ref(),
                )) =>
        {
            if head.sequence > signs_up_to(key) {
                HeadState::RetiredKey
            } else {
                HeadState::Signed(from)
            }
        }
        // Đoạn đã xoá chỉ có ở chuỗi `v2` (lượt lùi từ chối chuỗi đã xoá dòng): dấu "đã lùi" không mang mốc neo.
        None if pruned.is_none()
            && matches(downgrade_mac(key, tenant, head.sequence, &head.hash)) =>
        {
            // Dấu "đã lùi" ký trước khi khoá nghỉ (khoá nghỉ không mốc: bản cũ lùi rồi mới cho nghỉ).
            if key.retired_sequence().is_some_and(|last| head.sequence > last) {
                HeadState::RetiredKey
            } else {
                HeadState::Downgraded
            }
        }
        _ => HeadState::Forged,
    }
}

/// Số thứ tự cuối cùng khoá chuỗi `key` được ký dòng `v2` / đầu chuỗi `v2`: khoá đang hoạt động không giới hạn; khoá đã
/// nghỉ tới số thứ tự ghi lúc nghỉ (mốc nằm trong AAD của khoá đã bọc: sửa cột trong database thì khoá không mở được).
/// Khoá nghỉ không có mốc chỉ có thể do lượt lùi `u0001` của bản cũ (băm lại mọi dòng `v2` thành `v1`, rồi ký lại đầu
/// chuỗi bằng khoá mới): nó không ký dòng hay đầu chuỗi `v2` nào. Khoá cũ bị lộ không ký thêm được gì.
pub(crate) fn signs_up_to(key: &DataKey) -> i64 {
    if !key.is_retired() {
        return i64::MAX;
    }
    key.retired_sequence().unwrap_or(-1)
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
         rollback was left half done (then run the rollback again, then `{program} migrate up`); nothing \
         is appended — run `{program} doctor`",
        program = autoxide_kernel::program::name()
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
    let pruned = pruned_of(head).map_err(|()| head_refused(HeadState::Forged))?;
    write_head(transaction, tenant, key, sequence, hash, Some(v2_from), pruned.as_ref()).await
}

/// Dời mốc neo của đoạn đã xoá tới `pruned` (thời hạn lưu), giữ nguyên số thứ tự, mã băm và điểm chuyển của đầu chuỗi
/// `head` (đã khoá, phải ký đúng), ký lại bằng `key`. Gọi trong cùng transaction xoá các dòng tới `pruned.sequence`.
pub(crate) async fn move_pruned<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    key: &DataKey,
    keys: &ChainKeys,
    head: &ChainHead,
    pruned: &Pruned,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    let HeadState::Signed(v2_from) = head_state(head, tenant, keys) else {
        return Err(head_refused(head_state(head, tenant, keys)));
    };
    write_head(transaction, tenant, key, head.sequence, &head.hash, Some(v2_from), Some(pruned))
        .await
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
        // Hai trạng thái này không bao giờ mang mốc neo (`head_state` coi đó là bị sửa).
        HeadState::Unsigned | HeadState::Downgraded => {
            let from = Some(head.sequence + 1);
            write_head(transaction, tenant, key, head.sequence, &head.hash, from, None).await
        }
        HeadState::Signed(_) => Ok(()),
        state => Err(head_refused(state)),
    }
}

/// Ghi đầu chuỗi (`v2_from` có: ký `v2`, kèm mốc neo `pruned` của đoạn đã xoá; không: dấu "đã lùi", không có mốc).
pub(crate) async fn write_head<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    key: &DataKey,
    sequence: i64,
    hash: &str,
    v2_from: Option<i64>,
    pruned: Option<&Pruned>,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    let mac = match v2_from {
        Some(from) => head_mac(key, tenant, sequence, hash, from, pruned),
        None if pruned.is_none() => downgrade_mac(key, tenant, sequence, hash),
        None => return Err(Error::internal("a chain with removed entries cannot be unkeyed")),
    };
    let updated = transaction
        .update::<ChainHead>()
        .set(ChainHead::SEQUENCE, sequence)
        .set(ChainHead::HASH, hash.to_owned())
        .set(ChainHead::V2_FROM, v2_from)
        .set(ChainHead::KEY_ID, Some(key.id()))
        .set(ChainHead::MAC, Some(mac))
        .set(ChainHead::PRUNED_TO, pruned.map(|pruned| pruned.sequence))
        .set(ChainHead::PRUNED_HASH, pruned.map(|pruned| pruned.hash.clone()))
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::NAME.eq(HEAD.to_owned()))
        .exec()
        .await?;
    // Đầu chuỗi đã khoá trước trong cùng transaction nên luôn có; không có thì dừng cả transaction (dòng vừa thêm bị
    // huỷ) thay vì để chuỗi lệch đầu — như SeaORM báo `RecordNotUpdated` trước đây.
    if updated == 0 {
        return Err(Error::internal(format!(
            "audit_chain has no head row; run `{program} migrate up`",
            program = autoxide_kernel::program::name()
        )));
    }
    Ok(())
}

// Kiểm chuỗi (đọc lại cả audit log của khách theo lô): file riêng (chỉ tách theo trách nhiệm).
#[path = "chain_verify.rs"]
mod verify;
#[cfg(test)]
pub(crate) use verify::verify_with;
pub(crate) use verify::{
    VERIFY_TIMEOUT, Verdict, Walker, origin_macs, verify, verify_without_origins,
};

// Bước kiểm của doctor và task so checkpoint: file riêng (chỉ tách theo trách nhiệm).
#[path = "chain_probe.rs"]
mod probe;
pub(crate) use probe::{ChainProbe, VerifyAnchors};

#[cfg(test)]
#[path = "chain_tests.rs"]
pub(crate) mod tests;
