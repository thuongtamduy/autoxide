//! Chuỗi băm của sổ cái (mượn cách của audit): sửa, xoá hay chèn một bút toán đã niêm phong đều
//! bị `autoxide doctor` phát hiện.
//!
//! Job `ledger.seal_entries` (10 giây) lấy các bút toán chưa niêm phong của từng sổ, khoá đầu chuỗi
//! (`ledger_chain_heads`) của sổ, gán số thứ tự và ghi vào `ledger_entry_seals`:
//!
//! - `entry_hash`: SHA-256 của bút toán và các dòng của nó;
//! - `chain_hash`: SHA-256 của `chain_hash` trước, số thứ tự, ID và `entry_hash`.
//!
//! Đường request không bị nối đuôi (niêm phong chạy sau, trong job). **Không băm `tenant_id`**: tách
//! / gộp khách (bước 38) đổi `tenant_id` mà không làm gãy chuỗi. Cách băm là định dạng lưu trữ —
//! đổi nó làm mọi chuỗi thành "bị sửa"; cần đổi thì thêm `ledger-v2`, không sửa `ledger-v1`.

use autoxide_kernel::time::Duration;
use autoxide_kernel::time::{Precision, Timestamp};
use std::collections::HashMap;

use autoxide_kernel::db::{
    AcceptedBy, Access, AllTenants, Handle, Queries as _, Tenant, TenantKey, Tx,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::CrossTenant;
use autoxide_kernel::unstable::doctor::{Finding, Probe};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use uuid::Uuid;

use crate::entity::{ChainHead, Entry as EntryRow, Line, Seal};
use crate::service::{LedgerService, now};

/// Số bút toán niêm phong mỗi lần cho một sổ.
const BATCH: u64 = 500;
/// Số sổ xét mỗi lần chạy job.
const BOOKS_PER_RUN: u64 = 200;
/// Bút toán chưa niêm phong lâu hơn ngần này thì doctor cảnh báo.
const UNSEALED_WARNING: Duration = Duration::from_mins(10);
/// Thời gian tối đa cho bước kiểm chuỗi của doctor: đọc lại cả sổ cái.
pub(crate) const VERIFY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Nối một phần vào chuỗi đem băm: `|<độ dài>:<giá trị>` hoặc `|-` khi không có.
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

fn instant(at: Timestamp) -> String {
    // Độ chính xác micro giây: đúng độ chính xác cả hai database lưu.
    at.to_rfc3339_opts(Precision::Micros, true)
}

/// Mã băm của bút toán `row` và các dòng `lines` (đã sắp theo `line_no`).
pub(crate) fn entry_hash(row: &EntryRow, lines: &[Line]) -> String {
    let mut text = String::from("ledger-entry-v1");
    let reverses = row.reverses_entry_id.map(|id| id.to_string());
    let actor = row.actor_user_id.map(|id| id.to_string());
    for part in [
        Some(row.id.to_string().as_str()),
        Some(row.book_id.to_string().as_str()),
        Some(row.org_id.to_string().as_str()),
        Some(row.period_id.to_string().as_str()),
        Some(row.effective_date.format("%Y-%m-%d").to_string().as_str()),
        Some(instant(row.posted_at).as_str()),
        Some(row.description.as_str()),
        Some(row.source_module.as_str()),
        Some(row.source_kind.as_str()),
        row.source_id.as_deref(),
        Some(row.reference.as_str()),
        reverses.as_deref(),
        actor.as_deref(),
        Some(row.actor_kind.as_str()),
    ] {
        push(&mut text, part);
    }
    push(&mut text, Some(lines.len().to_string().as_str()));
    for item in lines {
        for part in [
            Some(item.line_no.to_string().as_str()),
            Some(item.account_id.to_string().as_str()),
            Some(item.side.as_str()),
            Some(item.amount_minor.to_string().as_str()),
            Some(item.amount_currency.as_str()),
            Some(item.base_minor.to_string().as_str()),
            Some(item.base_currency.as_str()),
            item.exchange_rate.as_deref(),
            Some(item.effective_date.format("%Y-%m-%d").to_string().as_str()),
        ] {
            push(&mut text, part);
        }
    }
    autoxide_kernel::secret::sha256(&text)
}

/// Mã băm nối bút toán thứ `sequence` sau mã băm `previous` (`""` cho bút toán đầu tiên).
pub(crate) fn chain_hash(
    previous: &str,
    sequence: i64,
    entry_id: Uuid,
    entry_hash: &str,
) -> String {
    let mut text = String::from("ledger-v1");
    for part in [previous, &sequence.to_string(), &entry_id.to_string(), entry_hash] {
        push(&mut text, Some(part));
    }
    autoxide_kernel::secret::sha256(&text)
}

// Các hàm dưới nhận handle của một khách (`TenantSnapshot`: kiểm một sổ theo yêu cầu) hay của mọi khách
// (`AllTenantsTx` / `AllTenantsSnapshot`: job niêm phong và `autoxide doctor` quét cả database): `Tenant: AcceptedBy<A>`
// là điều kiện để handle loại `A` đọc / ghi bảng cấp khách. Mỗi câu vẫn lọc theo `tenant` truyền vào, nên trên handle
// mọi khách cũng chỉ chạm sổ của đúng khách đó.

/// Dòng của các bút toán `ids`, theo bút toán, sắp theo `line_no`.
async fn lines_of<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    ids: Vec<Uuid>,
) -> Result<HashMap<Uuid, Vec<Line>>, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let rows = handle
        .find::<Line>()
        .filter(Line::TENANT_ID.eq(tenant))
        .filter(Line::ENTRY_ID.is_in(ids))
        .order_asc(Line::ENTRY_ID)
        .order_asc(Line::LINE_NO)
        .all()
        .await?;
    let mut grouped: HashMap<Uuid, Vec<Line>> = HashMap::new();
    for row in rows {
        grouped.entry(row.entry_id).or_default().push(row);
    }
    Ok(grouped)
}

/// Lý do xuyên khách của job `ledger.seal_entries`: chuỗi băm niêm phong bút toán của mọi khách, job chạy theo
/// database (mỗi 10 giây) nên quét bút toán chưa niêm phong của mọi khách trên đó.
pub(crate) const SEAL: CrossTenant = CrossTenant::new(
    "ledger.seal_entries",
    "Seal the new ledger entries of every tenant into the hash chain of their book.",
);

/// Lý do xuyên khách của bước kiểm `ledger.chain` của `autoxide doctor`: người vận hành kiểm chuỗi băm của mọi khách
/// trên mọi database (không có khách nào để lọc).
pub(crate) const DOCTOR_CHAIN: CrossTenant = CrossTenant::new(
    "ledger.doctor_chain",
    "Let `autoxide doctor` verify the ledger hash chains of every tenant on every database.",
);

/// Lý do xuyên khách của bước kiểm `ledger.balances` của `autoxide doctor`: so số dư với các dòng của mọi khách trên
/// mọi database.
pub(crate) const DOCTOR_BALANCES: CrossTenant = CrossTenant::new(
    "ledger.doctor_balances",
    "Let `autoxide doctor` compare every ledger balance of every tenant on every database with its lines.",
);

impl LedgerService {
    /// Niêm phong bút toán chưa niêm phong trên database của `all` (job `ledger.seal_entries`). Trả số bút
    /// toán vừa niêm phong.
    pub(crate) async fn seal_entries(all: AllTenants<'_>) -> Result<u64, Error> {
        // Job chạy theo database, không theo khách: tìm sổ có bút toán chưa niêm phong của MỌI khách trên database
        // rồi niêm phong từng sổ — handle quét mọi khách, lý do [`SEAL`] (đếm trong số đo của kernel).
        let read = all.read();
        let books: Vec<(TenantKey, Uuid)> = read
            .find::<EntryRow>()
            .filter(!EntryRow::ID.in_sub(read.sub(Seal::ENTRY_ID)))
            .select((EntryRow::TENANT_ID, EntryRow::BOOK_ID))
            .group_by(EntryRow::TENANT_ID)
            .group_by(EntryRow::BOOK_ID)
            .limit(BOOKS_PER_RUN)
            .all()
            .await?;
        let mut sealed = 0;
        for (tenant, book) in books {
            // Một transaction ngắn mỗi sổ; xung đột ghi tạm thời (hai worker cùng niêm phong) thì chạy lại sổ đó.
            sealed += all
                .write_with_retry(move || async move {
                    let transaction = all.begin_write().await?;
                    let count = seal_book(&transaction, tenant, book).await?;
                    transaction.commit().await?;
                    Ok(count)
                })
                .await?;
        }
        Ok(sealed)
    }
}

/// Niêm phong tối đa [`BATCH`] bút toán của sổ `book` trong `transaction`.
async fn seal_book<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    book: Uuid,
) -> Result<u64, Error>
where
    Tenant: AcceptedBy<A>,
{
    transaction
        .insert(ChainHead {
            tenant_id: tenant,
            book_id: book,
            last_sequence: 0,
            last_hash: String::new(),
        })
        .on_conflict_do_nothing([ChainHead::TENANT_ID.key(), ChainHead::BOOK_ID.key()])
        .exec()
        .await?;
    // Khoá đầu chuỗi: hai lần chạy cùng lúc nối đuôi nhau; lần sau đọc lại và thấy đã niêm phong.
    let current = transaction
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::BOOK_ID.eq(book))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| Error::internal("ledger chain head vanished"))?;
    let pending = transaction
        .find::<EntryRow>()
        .filter(EntryRow::TENANT_ID.eq(tenant))
        .filter(EntryRow::BOOK_ID.eq(book))
        .filter(!EntryRow::ID.in_sub(transaction.sub(Seal::ENTRY_ID)))
        .order_asc(EntryRow::ID)
        .limit(BATCH)
        .all()
        .await?;
    if pending.is_empty() {
        return Ok(0);
    }
    let mut lines =
        lines_of(transaction, tenant, pending.iter().map(|row| row.id).collect()).await?;
    let (mut sequence, mut previous) = (current.last_sequence, current.last_hash.clone());
    let at = now();
    let mut seals = Vec::with_capacity(pending.len());
    for row in &pending {
        sequence += 1;
        let entry_lines = lines.remove(&row.id).unwrap_or_default();
        let entry_hash = entry_hash(row, &entry_lines);
        let chained = chain_hash(&previous, sequence, row.id, &entry_hash);
        seals.push(Seal {
            tenant_id: tenant,
            book_id: book,
            sequence,
            entry_id: row.id,
            entry_hash,
            chain_hash: chained.clone(),
            sealed_at: at,
        });
        previous = chained;
    }
    let count = seals.len() as u64;
    transaction.insert_many(seals).exec().await?;
    let updated = transaction
        .update::<ChainHead>()
        .set(ChainHead::LAST_SEQUENCE, sequence)
        .set(ChainHead::LAST_HASH, previous)
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::BOOK_ID.eq(book))
        .exec()
        .await?;
    // Đầu chuỗi đã khoá ở trên trong cùng transaction nên luôn có; không có thì huỷ cả transaction (như SeaORM báo
    // `RecordNotUpdated` trước đây) thay vì để dấu niêm phong lệch đầu chuỗi.
    if updated == 0 {
        return Err(Error::internal("ledger chain head vanished"));
    }
    Ok(count)
}

/// Kết quả kiểm chuỗi của một sổ.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Chuỗi còn nguyên; số bút toán đã kiểm.
    Intact(u64),
    /// Chỗ hỏng đầu tiên (số thứ tự mong đợi, ID bút toán nếu biết, lý do).
    Broken { sequence: i64, entry: Option<Uuid>, reason: &'static str },
}

/// Kiểm chuỗi của sổ `book` (khách `tenant`) từ đầu tới đầu chuỗi. `handle` thường là một snapshot (mọi lần đọc
/// thấy cùng một trạng thái).
pub(crate) async fn verify<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    book: Uuid,
) -> Result<Verdict, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let mut previous = String::new();
    let mut expected: i64 = 1;
    loop {
        let seals = handle
            .find::<Seal>()
            .filter(Seal::TENANT_ID.eq(tenant))
            .filter(Seal::BOOK_ID.eq(book))
            .filter(Seal::SEQUENCE.gte(expected))
            .order_asc(Seal::SEQUENCE)
            .limit(BATCH)
            .all()
            .await?;
        let count = seals.len();
        let ids: Vec<Uuid> = seals.iter().map(|row| row.entry_id).collect();
        let entries: HashMap<Uuid, EntryRow> = handle
            .find::<EntryRow>()
            .filter(EntryRow::TENANT_ID.eq(tenant))
            .filter(EntryRow::ID.is_in(ids.clone()))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, row))
            .collect();
        let mut lines = lines_of(handle, tenant, ids).await?;
        for stored in &seals {
            let broken = |reason| Verdict::Broken {
                sequence: expected,
                entry: Some(stored.entry_id),
                reason,
            };
            if stored.sequence != expected {
                return Ok(Verdict::Broken {
                    sequence: expected,
                    entry: None,
                    reason: "a seal is missing (deleted)",
                });
            }
            let Some(row) = entries.get(&stored.entry_id) else {
                return Ok(broken("the entry was deleted"));
            };
            if row.book_id != book {
                return Ok(broken("the entry was moved to another book"));
            }
            let entry_lines = lines.remove(&row.id).unwrap_or_default();
            if entry_hash(row, &entry_lines) != stored.entry_hash {
                return Ok(broken("the entry or its lines were changed"));
            }
            let chained = chain_hash(&previous, expected, row.id, &stored.entry_hash);
            if chained != stored.chain_hash {
                return Ok(broken("the seal was changed"));
            }
            previous = chained;
            expected += 1;
        }
        if (count as u64) < BATCH {
            break;
        }
    }
    let current = handle
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::BOOK_ID.eq(book))
        .one()
        .await?;
    let (last, hash) = current.map_or((0, String::new()), |row| (row.last_sequence, row.last_hash));
    if last != expected - 1 || hash != previous {
        return Ok(Verdict::Broken {
            sequence: expected,
            entry: None,
            reason: "seals at the end of the chain are missing (deleted)",
        });
    }
    Ok(Verdict::Intact(u64::try_from(expected - 1).unwrap_or_default()))
}

/// Kiểm mọi chuỗi trên database của `all`: (số bút toán đã kiểm, chỗ hỏng đầu tiên, số bút toán chưa
/// niêm phong quá [`UNSEALED_WARNING`]).
pub(crate) async fn check_database(
    all: AllTenants<'_>,
) -> Result<(u64, Option<String>, u64), Error> {
    // Một bức ảnh nhất quán: niêm phong mới giữa chừng không làm lệch đầu chuỗi với các dấu. Bước kiểm của doctor
    // đọc chuỗi của MỌI khách trên database nên dùng handle quét mọi khách (lý do [`DOCTOR_CHAIN`]).
    let snapshot = all.begin_snapshot().await?;
    let found = check_in(&snapshot).await;
    snapshot.finish().await?;
    found
}

/// Phần đọc của [`check_database`] trên một handle mọi khách.
async fn check_in<H: Handle>(handle: &H) -> Result<(u64, Option<String>, u64), Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let heads: Vec<(TenantKey, Uuid)> =
        handle.find::<ChainHead>().select((ChainHead::TENANT_ID, ChainHead::BOOK_ID)).all().await?;
    let mut total = 0;
    for (tenant, book) in heads {
        match verify(handle, tenant, book).await? {
            Verdict::Intact(count) => total += count,
            Verdict::Broken { sequence, entry, reason } => {
                let at = entry.map_or_else(String::new, |id| format!(" (entry {id})"));
                let tenant = tenant.as_uuid();
                return Ok((
                    total,
                    Some(format!("tenant {tenant}, book {book}: seal #{sequence}{at} — {reason}")),
                    0,
                ));
            }
        }
    }
    let stale = handle
        .find::<EntryRow>()
        .filter(!EntryRow::ID.in_sub(handle.sub(Seal::ENTRY_ID)))
        .filter(EntryRow::POSTED_AT.lt(Timestamp::now() - UNSEALED_WARNING))
        .count()
        .await?;
    Ok((total, None, u64::try_from(stale).unwrap_or_default()))
}

/// Bước kiểm `ledger.chain` của `autoxide doctor`.
pub(crate) struct ChainProbe {
    /// Cửa sang khách khác của `ledger`: mọi database của bản cài, quét mọi khách trên từng cái.
    pub tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl Probe for ChainProbe {
    async fn probe(&self) -> Finding {
        let databases = match self.tenants.every_database(&DOCTOR_CHAIN).await {
            Ok(databases) => databases,
            Err(error) => return Finding::failed(format!("cannot list the databases: {error}")),
        };
        let (mut checked, mut stale) = (0, 0);
        for database in databases {
            let name = database.name();
            match check_database(database.all_tenants()).await {
                Ok((count, None, unsealed)) => {
                    checked += count;
                    stale += unsealed;
                }
                Ok((_, Some(broken), _)) => {
                    return Finding::failed(format!("database `{name}`: {broken}")).with_hint(
                        "A ledger entry was changed or removed outside Autoxide. Restore the \
                         database from a backup taken before that, then post corrections as new \
                         entries.",
                    );
                }
                Err(error) => {
                    return Finding::failed(format!("cannot check database `{name}`: {error}"));
                }
            }
        }
        if stale > 0 {
            return Finding::warning(format!(
                "{stale} ledger entries are still unsealed after 10 minutes."
            ))
            .with_hint("Check that a worker runs (`autoxide worker`) and the job `ledger.seal_entries` succeeds.");
        }
        Finding::ok(format!("{checked} sealed ledger entries are intact."))
    }
}

/// Bước kiểm `ledger.balances` của `autoxide doctor`: số dư cộng dồn khớp tổng các dòng.
pub(crate) struct BalancesProbe {
    /// Cửa sang khách khác của `ledger`: mọi database của bản cài, quét mọi khách trên từng cái.
    pub tenants: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl Probe for BalancesProbe {
    async fn probe(&self) -> Finding {
        let databases = match self.tenants.every_database(&DOCTOR_BALANCES).await {
            Ok(databases) => databases,
            Err(error) => return Finding::failed(format!("cannot list the databases: {error}")),
        };
        for database in databases {
            let name = database.name();
            match LedgerService::drifted(database.all_tenants()).await {
                Ok(drifted) if drifted.is_empty() => {}
                Ok(drifted) => {
                    let first: Vec<String> = drifted
                        .iter()
                        .take(5)
                        .map(|(tenant, account, stored, expected)| {
                            format!("tenant {tenant}, account {account}: {stored} stored, {expected} from the lines")
                        })
                        .collect();
                    return Finding::failed(format!(
                        "database `{name}`: {} ledger account balances differ from their lines: {}.",
                        drifted.len(),
                        first.join("; ")
                    ))
                    .with_hint("A balance was changed outside Autoxide. Restore from a backup, or contact support.");
                }
                Err(error) => {
                    return Finding::failed(format!("cannot check database `{name}`: {error}"));
                }
            }
        }
        Finding::ok("Every ledger account balance matches the sum of its lines.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chuoi_bam_phu_thuoc_moi_phan() {
        let id = Uuid::now_v7();
        let a = chain_hash("", 1, id, "h");
        assert_eq!(a, chain_hash("", 1, id, "h"));
        assert_ne!(a, chain_hash("x", 1, id, "h"));
        assert_ne!(a, chain_hash("", 2, id, "h"));
        assert_ne!(a, chain_hash("", 1, id, "g"));
        let mut text = String::new();
        push(&mut text, Some("ab"));
        push(&mut text, None);
        assert_eq!(text, "|2:ab|-");
    }
}
