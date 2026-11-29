//! Chuỗi băm của audit log (D-183): sửa, xoá hay chèn một dòng cũ đều bị phát hiện.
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
//! phát hiện. **Mỗi khách một chuỗi** (bước 33, D-276): số thứ tự, đầu chuỗi và việc kiểm đều theo
//! khách; dữ liệu của khách này không chen vào chuỗi của khách khác. Ghi một dòng mới khoá đầu chuỗi tới hết transaction, nên các dòng nối đuôi nhau
//! trên cả SQLite và Postgres.
//!
//! **Xoá dữ liệu cá nhân vẫn giữ được chuỗi:** khi tài khoản bị xoá, audit bỏ `before` / `after` /
//! `details` của các dòng về tài khoản đó nhưng giữ `payload_hash` (chuỗi chỉ băm `payload_hash`,
//! không băm dữ liệu). Lúc kiểm, dòng đã bỏ dữ liệu chỉ được chấp nhận khi chuỗi có event xoá tài
//! khoản cùng `subject` — bỏ dữ liệu của dòng khác vẫn bị báo.
//!
//! Cách băm dưới đây là định dạng lưu trữ: đổi nó làm mọi chuỗi đã ghi thành "bị sửa". Cần đổi
//! thì thêm phiên bản mới (tiền tố `audit-v2`), không sửa bản `v1`.

use autoxide_kernel::db::{
    AcceptedBy, Access, ControlPlane, Handle, Queries as _, Tenant, TenantKey, Tx,
};
use autoxide_kernel::doctor::{Finding, Probe};
use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::time::{Precision, Timestamp};
use std::collections::HashSet;
use uuid::Uuid;

use crate::entity::{AuditEntry, ChainHead};

/// Khoá chính của dòng duy nhất trong `audit_chain`.
pub(crate) const HEAD: &str = "entries";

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

impl<'a> Link<'a> {
    pub(crate) fn of(row: &'a AuditEntry, sequence: i64, payload_hash: &'a str) -> Self {
        Link {
            sequence,
            id: row.id,
            module: &row.module,
            action: &row.action,
            actor_user_id: row.actor_user_id,
            actor_api_key_id: row.actor_api_key_id,
            actor_kind: row.actor_kind.as_deref(),
            subject: row.subject.as_deref(),
            occurred_at: row.occurred_at,
            recorded_at: row.recorded_at,
            payload_hash,
        }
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

/// Mã băm của `link` nối sau dòng có mã băm `previous` (`""` cho dòng đầu tiên).
pub(crate) fn chain_hash(previous: &str, link: &Link<'_>) -> String {
    let mut text = String::from("audit-v1");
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
    autoxide_kernel::secret::sha256(&text)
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

/// Gieo đầu chuỗi trống (số thứ tự 0) cho khách `tenant`. Chạy lại vô hại: đã có thì giữ nguyên.
pub(crate) async fn seed_head<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    let row =
        ChainHead { tenant_id: tenant, name: HEAD.to_owned(), sequence: 0, hash: String::new() };
    transaction
        .insert(row)
        .on_conflict_do_nothing([ChainHead::TENANT_ID.key(), ChainHead::NAME.key()])
        .exec()
        .await?;
    Ok(())
}

/// Dời đầu chuỗi của khách `tenant` tới dòng vừa thêm.
pub(crate) async fn advance<A: Access>(
    transaction: &Tx<A>,
    tenant: TenantKey,
    sequence: i64,
    hash: &str,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    let updated = transaction
        .update::<ChainHead>()
        .set(ChainHead::SEQUENCE, sequence)
        .set(ChainHead::HASH, hash.to_owned())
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

/// Kiểm cả chuỗi của khách `tenant` từ dòng đầu tới đầu chuỗi, dừng ở dòng hỏng đầu tiên. `handle` thường là một
/// snapshot (mọi lần đọc thấy cùng một trạng thái).
pub(crate) async fn verify<H: Handle>(handle: &H, tenant: TenantKey) -> Result<Verdict, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    // Subject đã có event xoá tài khoản: dòng về chúng được phép đã bỏ dữ liệu.
    let forgotten: HashSet<String> = handle
        .find::<AuditEntry>()
        .filter(AuditEntry::TENANT_ID.eq(tenant))
        .filter(AuditEntry::ACTION.eq(USER_DELETED.to_owned()))
        .filter(AuditEntry::SUBJECT.is_not_null())
        .select((AuditEntry::SUBJECT,))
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
            .find::<AuditEntry>()
            .filter(AuditEntry::TENANT_ID.eq(tenant))
            .filter(AuditEntry::SEQUENCE.gte(Some(expected)))
            .order_asc(AuditEntry::SEQUENCE)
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
            let hash = chain_hash(&previous, &Link::of(row, sequence, stored_payload));
            if hash != stored_chain {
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
        .find::<AuditEntry>()
        .filter(AuditEntry::TENANT_ID.eq(tenant))
        .filter(AuditEntry::SEQUENCE.is_null())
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
    let head = handle
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::NAME.eq(HEAD.to_owned()))
        .one()
        .await?
        .ok_or_else(|| Error::internal("audit_chain has no head row"))?;
    if head.sequence != expected - 1 || head.hash != previous {
        return Ok(Verdict::Broken {
            sequence: expected,
            id: None,
            reason: "entries at the end of the log are missing (deleted)",
        });
    }
    Ok(Verdict::Intact(u64::try_from(expected - 1).unwrap_or_default()))
}

/// Bước kiểm `audit.chain` của `autoxide doctor`: kiểm chuỗi của từng khách trên từng database.
pub(crate) struct ChainProbe {
    pub databases: autoxide_kernel::tenancy::DatabaseRegistry,
    /// Handle control-plane của `audit`: mở handle quét mọi khách trên từng database (đếm theo module).
    pub control: ControlPlane,
}

impl ChainProbe {
    /// Kiểm mọi chuỗi trên `database`: (số dòng đã kiểm, chỗ hỏng đầu tiên nếu có).
    async fn check(
        &self,
        database: &autoxide_kernel::database::Database,
    ) -> Result<(u64, Option<String>), Error> {
        // Một bức ảnh nhất quán: dòng mới ghi giữa chừng không làm lệch đầu chuỗi với các dòng. Bước kiểm đọc
        // chuỗi của mọi khách nên dùng handle quét mọi khách (có lý do, đếm trong số đo của kernel).
        let snapshot = self
            .control
            .all_tenants_in(database, "verify every tenant's audit hash chain")
            .begin_snapshot()
            .await?;
        let tenants: Vec<(TenantKey,)> =
            snapshot.find::<ChainHead>().select((ChainHead::TENANT_ID,)).all().await?;
        let mut total = 0;
        for (tenant,) in tenants {
            match verify(&snapshot, tenant).await? {
                Verdict::Intact(count) => total += count,
                Verdict::Broken { sequence, id, reason } => {
                    let at = id.map_or_else(String::new, |id| format!(" (id {id})"));
                    let tenant = tenant.as_uuid();
                    snapshot.finish().await?;
                    return Ok((
                        total,
                        Some(format!("tenant {tenant}: entry #{sequence}{at} — {reason}")),
                    ));
                }
            }
        }
        snapshot.finish().await?;
        Ok((total, None))
    }
}

#[autoxide_kernel::async_trait]
impl Probe for ChainProbe {
    async fn probe(&self) -> Finding {
        let databases = match self.databases.databases().await {
            Ok(databases) => databases,
            Err(error) => return Finding::failed(format!("cannot list the databases: {error}")),
        };
        let mut total = 0;
        for (_, name, database) in databases {
            match self.check(&database).await {
                Ok((count, None)) => total += count,
                Ok((_, Some(broken))) => {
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
        Finding::ok(format!("The audit log hash chains are intact ({total} entries)."))
    }
}

#[cfg(test)]
#[path = "chain_tests.rs"]
pub(crate) mod tests;
