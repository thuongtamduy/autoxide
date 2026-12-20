//! Kiểm chuỗi audit của một khách: đọc lại theo lô, so mã băm từng dòng và chữ ký đầu chuỗi, kể cả chữ ký nguồn
//! request. Tách từ `chain.rs` theo trách nhiệm.

use super::*;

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

    /// Bằng chứng cần tra cho lô `rows`: subject (tài khoản) và bằng chứng riêng dòng của các dòng đã bỏ dữ liệu — chỉ
    /// chúng cần [`forgotten`](crate::forgotten::subjects). Tra theo lô thay vì nạp mọi bằng chứng của khách: bộ nhớ
    /// theo cỡ lô, không theo số bằng chứng.
    pub(crate) fn proofs_needed(&self, rows: &[ChainedEntry]) -> Vec<String> {
        let mut needed = Vec::new();
        for row in rows {
            let cleared = (row.before.as_deref(), row.after.as_deref(), row.details.as_deref())
                == (None, None, None);
            if !cleared || row.payload_hash.as_deref() == Some(self.empty.as_str()) {
                continue;
            }
            if let Some(subject) = &row.subject
                && !subject.starts_with(crate::forgotten::ENTRY_PROOF)
            {
                needed.push(subject.clone());
            }
            needed.push(crate::forgotten::entry_proof(row.id));
        }
        needed.sort_unstable();
        needed.dedup();
        needed
    }

    /// Thay tập subject đã quên dùng cho các lô sau (đọc theo lô: [`proofs_needed`](Self::proofs_needed)).
    pub(crate) fn use_forgotten(&mut self, forgotten: HashSet<String>) {
        self.forgotten = forgotten;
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
            // Tài khoản đã xoá (theo `subject`), hay bằng chứng bỏ dữ liệu riêng dòng này (`forgotten::entry_proof`).
            // Subject mang tiền tố bằng chứng dòng không được dùng như tài khoản (bằng chứng của DÒNG KHÁC).
            let allowed = row.subject.as_ref().is_some_and(|subject| {
                !subject.starts_with(crate::forgotten::ENTRY_PROOF)
                    && self.forgotten.contains(subject)
            }) || self.forgotten.contains(&crate::forgotten::entry_proof(row.id));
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
    verify_with(handle, tenant, keys, true, BATCH).await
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
    verify_with(handle, tenant, keys, false, BATCH).await
}

/// [`verify`], đọc `batch` dòng một lượt (cùng cỡ lô cho bằng chứng của các dòng đó).
pub(crate) async fn verify_with<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    keys: &ChainKeys,
    origins: bool,
    batch: u64,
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
    // Bằng chứng tra theo từng lô dòng (chỉ subject của dòng đã bỏ dữ liệu trong lô): bộ nhớ theo cỡ lô.
    let mut walker = Walker::new(tenant, keys, v2_from, HashSet::new(), pruned.as_ref());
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
            .limit(batch)
            .all()
            .await?;
        let count = rows.len();
        let macs = if origins { origin_macs(handle, tenant, &rows).await? } else { HashMap::new() };
        let needed = walker.proofs_needed(&rows);
        walker
            .use_forgotten(crate::forgotten::subjects(handle, tenant, keys, &head, needed).await?);
        for row in &rows {
            if let Err(broken) = walker.step(row, macs.get(&row.id).map(String::as_str)) {
                return Ok(broken);
            }
        }
        if (count as u64) < batch {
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
