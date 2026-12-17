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
//! lưu; ký bằng khoá đang dùng — xoay khoá thì ký lại, xem `crate::forgotten`) — bỏ dữ liệu của dòng khác vẫn bị báo.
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

/// Bộ kiểm từng dòng nối tiếp nhau: vị trí mong đợi kế tiếp và mã băm của dòng trước. Dùng chung cho kiểm cả chuỗi
/// ([`verify`]) và kiểm đoạn sắp xoá theo thời hạn lưu (`crate::retention`).
pub(crate) struct Walker<'a> {
    tenant: TenantKey,
    keys: &'a ChainKeys,
    /// Điểm chuyển `v2` của đầu chuỗi (`i64::MAX` khi đầu chuỗi chưa ký: coi mọi dòng là `v1`).
    v2_from: i64,
    /// Subject đã có event xoá tài khoản: dòng về chúng được phép đã bỏ dữ liệu.
    forgotten: HashSet<String>,
    empty: String,
    /// Số thứ tự mong đợi của dòng kế tiếp.
    pub expected: i64,
    /// Mã băm chuỗi của dòng trước (mốc neo của đoạn đã xoá, hay `""` ở đầu chuỗi).
    pub previous: String,
}

impl<'a> Walker<'a> {
    /// Bắt đầu ngay sau mốc neo `pruned` (không có: từ dòng 1).
    pub(crate) fn new(
        tenant: TenantKey,
        keys: &'a ChainKeys,
        v2_from: i64,
        forgotten: HashSet<String>,
        pruned: Option<&Pruned>,
    ) -> Self {
        Walker {
            tenant,
            keys,
            v2_from,
            forgotten,
            empty: payload_hash(None, None, None),
            expected: pruned.map_or(1, |pruned| pruned.sequence + 1),
            previous: pruned.map(|pruned| pruned.hash.clone()).unwrap_or_default(),
        }
    }

    /// Kiểm `row` là dòng kế tiếp; khớp thì tiến một bước, không thì trả lý do hỏng (không tiến).
    /// `origin_mac`: cột cùng tên của dòng ([`origin_macs`]).
    pub(crate) fn step(
        &mut self,
        row: &ChainedEntry,
        origin_mac: Option<&str>,
    ) -> Result<(), Verdict> {
        let expected = self.expected;
        let broken = |reason| Verdict::Broken { sequence: expected, id: Some(row.id), reason };
        let (Some(sequence), Some(stored_payload), Some(stored_chain)) =
            (row.sequence, row.payload_hash.as_deref(), row.chain_hash.as_deref())
        else {
            return Err(broken("the entry has no place in the chain"));
        };
        if sequence != expected {
            return Err(Verdict::Broken {
                sequence: expected,
                id: None,
                reason: "the entry is missing (deleted)",
            });
        }
        let data = (row.before.as_deref(), row.after.as_deref(), row.details.as_deref());
        let cleared = data == (None, None, None);
        if cleared && stored_payload != self.empty {
            let allowed =
                row.subject.as_ref().is_some_and(|subject| self.forgotten.contains(subject));
            if !allowed {
                return Err(broken("its data was removed without an account deletion"));
            }
        } else if payload_hash(data.0, data.1, data.2) != stored_payload {
            return Err(broken("its data was changed"));
        }
        // Chữ ký nguồn chỉ nằm trong mã băm `v2` (bộ ghi luôn ký `v2`); dòng `v1` băm như trước.
        let origin_mac = if sequence >= self.v2_from { origin_mac } else { None };
        let link = Link::of_chained(row, sequence, stored_payload, origin_mac);
        let hash = if sequence >= self.v2_from {
            let Some(key) = row.chain_key_id.and_then(|id| self.keys.get(&id)) else {
                return Err(broken("the entry is not signed with a known audit chain key"));
            };
            if sequence > signs_up_to(key) {
                return Err(broken(
                    "the entry is signed with an audit chain key after it was retired",
                ));
            }
            chain_hash_v2(key, self.tenant, &self.previous, &link)
        } else if row.chain_key_id.is_some() {
            return Err(broken("the entry claims a key before the keyed part of the chain"));
        } else {
            chain_hash(&self.previous, &link)
        };
        if !constant_time_eq(hash.as_bytes(), stored_chain.as_bytes()) {
            return Err(broken("the entry or the one before it was changed"));
        }
        self.previous = hash;
        self.expected += 1;
        Ok(())
    }
}

/// Kiểm chuỗi của khách `tenant` từ mốc neo của đoạn đã xoá (chưa xoá: từ dòng đầu) tới đầu chuỗi, dừng ở dòng hỏng đầu
/// tiên, với mọi khoá chuỗi `keys` của khách. `handle` thường là một snapshot (mọi lần đọc thấy cùng một trạng thái);
/// `keys` đọc SAU khi mở snapshot để có đủ khoá của mọi dòng snapshot thấy. `Intact(n)`: `n` là số thứ tự của dòng cuối
/// (bằng số dòng khi chưa xoá dòng nào).
pub(crate) async fn verify<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    keys: &ChainKeys,
) -> Result<Verdict, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    verify_with(handle, tenant, keys, true).await
}

/// [`verify`] ở schema của `m0001_create_audit` (chưa có cột nguồn request): cho data upgrade `u0001_sign_chain_heads`,
/// chạy (cả `down`) ở đúng schema đó — đọc cột nguồn ở đó là lỗi "không có cột". Chuỗi lúc đó không có dòng nào mang
/// chữ ký nguồn.
pub(crate) async fn verify_without_origins<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    keys: &ChainKeys,
) -> Result<Verdict, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    verify_with(handle, tenant, keys, false).await
}

async fn verify_with<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    keys: &ChainKeys,
    origins: bool,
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
    let Ok(pruned) = pruned_of(&head) else {
        return Ok(Verdict::Broken {
            sequence: head.pruned_to.unwrap_or(1),
            id: None,
            reason: "the head of the chain was changed",
        });
    };
    // Đầu chuỗi chưa ký thì coi mọi dòng là `v1` để còn chỉ ra dòng hỏng; đầu chuỗi vẫn bị báo ở cuối.
    let v2_from = head.v2_from.unwrap_or(i64::MAX);
    let forgotten = crate::forgotten::subjects(handle, tenant, keys, &head, None).await?;
    let mut walker = Walker::new(tenant, keys, v2_from, forgotten, pruned.as_ref());
    let first = walker.expected;
    // Dòng còn sót trước mốc neo (đáng lẽ đã xoá cùng đoạn): ai đó chèn lại — chuỗi không còn khớp.
    if let Some(pruned) = &pruned
        && let Some(row) = handle
            .find::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(tenant))
            .filter(ChainedEntry::SEQUENCE.lte(Some(pruned.sequence)))
            .limit(1)
            .one()
            .await?
    {
        return Ok(Verdict::Broken {
            sequence: row.sequence.unwrap_or(pruned.sequence),
            id: Some(row.id),
            reason: "the entry was inserted before the removed part of the chain",
        });
    }
    loop {
        let rows = handle
            .find::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(tenant))
            .filter(ChainedEntry::SEQUENCE.gte(Some(walker.expected)))
            .order_asc(ChainedEntry::SEQUENCE)
            .limit(BATCH)
            .all()
            .await?;
        let count = rows.len();
        let macs = if origins { origin_macs(handle, tenant, &rows).await? } else { HashMap::new() };
        for row in &rows {
            if let Err(broken) = walker.step(row, macs.get(&row.id).map(String::as_str)) {
                return Ok(broken);
            }
        }
        if (count as u64) < BATCH {
            break;
        }
    }
    let expected = walker.expected;
    // Chữ ký nguồn chỉ có nghĩa ở đoạn `v2` (dòng `v1` không có khoá: chuỗi cũ hay lượt lùi của `u0001`).
    if origins
        && let Some(broken) = verify_origins(handle, tenant, keys, first.max(v2_from)).await?
    {
        return Ok(broken);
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
    if head.sequence != expected - 1 || head.hash != walker.previous {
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
        HeadState::RetiredKey => {
            return Ok(head_broken("the head of the chain is signed with a retired key"));
        }
        HeadState::Forged => return Ok(head_broken("the head of the chain was changed")),
    }
    Ok(Verdict::Intact(u64::try_from(expected - 1).unwrap_or_default()))
}

/// Chữ ký nguồn request (`origin_mac`) của các dòng `rows` (một lô liền nhau theo `sequence`), theo id dòng: một câu
/// có index `(tenant_id, sequence)`. `ChainedEntry` không có cột đó (giữ đúng schema của `m0001_create_audit`).
pub(crate) async fn origin_macs<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    rows: &[ChainedEntry],
) -> Result<HashMap<Uuid, String>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    use crate::entity::OriginEntry;
    let sequences: Vec<i64> = rows.iter().filter_map(|row| row.sequence).collect();
    let (Some(low), Some(high)) = (sequences.iter().min(), sequences.iter().max()) else {
        return Ok(HashMap::new());
    };
    let found: Vec<(Uuid, Option<String>)> = handle
        .find::<OriginEntry>()
        .filter(OriginEntry::TENANT_ID.eq(tenant))
        .filter(OriginEntry::SEQUENCE.gte(Some(*low)))
        .filter(OriginEntry::SEQUENCE.lte(Some(*high)))
        .select((OriginEntry::ID, OriginEntry::ORIGIN_MAC))
        .all()
        .await?;
    Ok(found.into_iter().filter_map(|(id, mac)| Some((id, mac?))).collect())
}

/// Nguồn request của mọi dòng từ `first` (dòng đầu còn giữ) có nguồn hay chữ ký nguồn: chữ ký phải khớp, dưới khoá
/// đã ký dòng. Theo lô có index `(tenant_id, sequence)`. Dòng có nguồn mà không có chữ ký (hay ngược lại), hay chữ ký
/// không khớp: nguồn đã bị sửa.
async fn verify_origins<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    keys: &ChainKeys,
    first: i64,
) -> Result<Option<Verdict>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    use crate::entity::OriginEntry;
    let mut from = first;
    loop {
        let rows = handle
            .find::<OriginEntry>()
            .filter(OriginEntry::TENANT_ID.eq(tenant))
            .filter(OriginEntry::SEQUENCE.gte(Some(from)))
            .order_asc(OriginEntry::SEQUENCE)
            .limit(BATCH)
            .all()
            .await?;
        let count = rows.len();
        for row in &rows {
            let origin = Origin {
                id: row.id,
                request_id: row.request_id.as_deref(),
                client_ip: row.client_ip.as_deref(),
                client_port: row.client_port,
            };
            if !origin.present() && row.origin_mac.is_none() {
                continue;
            }
            let genuine = match (row.chain_key_id.and_then(|id| keys.get(&id)), &row.origin_mac) {
                (Some(key), Some(stored)) => {
                    constant_time_eq(origin_mac(key, tenant, &origin).as_bytes(), stored.as_bytes())
                }
                _ => false,
            };
            if !genuine {
                return Ok(Some(Verdict::Broken {
                    sequence: row.sequence.unwrap_or(from),
                    id: Some(row.id),
                    reason: "its request origin was changed",
                }));
            }
        }
        match rows.last().and_then(|row| row.sequence) {
            Some(last) if (count as u64) == BATCH => from = last + 1,
            _ => return Ok(None),
        }
    }
}

// Bước kiểm của doctor và task so checkpoint: file riêng (chỉ tách theo trách nhiệm).
#[path = "chain_probe.rs"]
mod probe;
pub(crate) use probe::{ChainProbe, VerifyAnchors};

#[cfg(test)]
#[path = "chain_tests.rs"]
pub(crate) mod tests;
