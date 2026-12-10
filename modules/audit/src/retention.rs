//! Thời hạn lưu audit log: job `audit.purge` (hằng ngày) xoá dòng ghi quá `AUTOXIDE_AUDIT_RETENTION_MONTHS` tháng.
//!
//! Căn cứ: Nghị định 333/2026/NĐ-CP (hướng dẫn Luật An ninh mạng) Điều 16 khoản 6 điểm c — thời gian lưu nhật ký hệ
//! thống bảo đảm truy xuất được ít nhất 12 tháng — và Điều 20 khoản 3 — nhật ký hệ thống phục vụ điều tra, xử lý vi
//! phạm lưu tối thiểu 12 tháng. Hiệu lực 19/08/2026 (Điều 30). Vì vậy 12 tháng vừa là mặc định vừa là mức sàn: đặt thấp
//! hơn thì chương trình không khởi động. Một tháng tính 31 ngày, nên mốc cắt không bao giờ ngắn hơn N tháng dương lịch.
//!
//! Xoá theo **đoạn đầu chuỗi** (số thứ tự nhỏ nhất trước, theo lô có index `(tenant_id, sequence)`), không bao giờ giữa
//! chuỗi: mỗi lô kiểm lại đoạn sắp xoá từ mốc neo hiện tại (đoạn đã bị sửa thì dừng, không "rửa" nó), rồi trong cùng
//! transaction xoá đoạn đó và dời mốc neo (`audit_chain.pruned_to` / `pruned_hash`, nằm trong chữ ký đầu chuỗi). Kiểm
//! chuỗi (`audit.verify`, doctor) bắt đầu từ mốc neo nên phần còn lại vẫn kiểm được.
//!
//! Dòng xoá tài khoản (`USER_DELETED`) là bằng chứng cho phép các dòng cùng tài khoản đã bỏ dữ liệu: không xoá nó khi
//! còn dòng sau nó đã bỏ dữ liệu cùng tài khoản mà chưa tới hạn — xoá cả hai cùng một lô, hay chờ.

use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::security::{DataKey, DataKeys, DataKeysOn};
use autoxide_kernel::unstable::tenancy::{TenantDirectory, TenantStatus};

use crate::chain::{self, ChainKeys, HEAD, Pruned, Verdict, Walker};
use crate::entity::{ChainHead, ChainedEntry};

/// Loại job (và tên lịch) dọn audit quá hạn.
pub(crate) const PURGE_JOB: &str = "audit.purge";

/// Mức sàn và mặc định của thời hạn lưu (tháng): NĐ 333/2026/NĐ-CP Đ16 k6 c, Đ20 k3.
pub(crate) const MINIMUM_MONTHS: u32 = 12;

/// Trần của thời hạn lưu (tháng): 100 năm — đủ cho mọi luật giữ lâu hơn, vẫn là số hợp lý.
const MAXIMUM_MONTHS: u32 = 1200;

/// Số ngày tính cho một tháng: tháng dài nhất, nên mốc cắt không bao giờ sớm hơn N tháng dương lịch.
const DAYS_PER_MONTH: u32 = 31;

/// Số dòng xoá mỗi transaction.
const BATCH: u64 = 1000;

/// Số dòng tối đa một lô được kéo dài thêm để giữ dòng xoá tài khoản cùng các dòng đã bỏ dữ liệu sau nó: xa hơn thì dừng
/// trước dòng xoá và báo trong log (event tới muộn thường chỉ sau vài phút; trần giữ transaction ghi ngắn).
const MAX_EXTEND: i64 = 50_000;

pub(crate) const RETENTION_MONTHS: Setting = Setting::new(
    "AUTOXIDE_AUDIT_RETENTION_MONTHS",
    "Months an audit log entry is kept before a daily job removes it (12 to 1200; a month counts \
     as 31 days). At least 12: Vietnam's Decree 333/2026/ND-CP (Article 16(6)(c), Article 20(3)) \
     requires keeping system logs for 12 months; set more when another law asks for longer. \
     Removing old entries keeps the rest of the hash chain verifiable.",
)
.with_default("12");

/// Đọc `AUTOXIDE_AUDIT_RETENTION_MONTHS`: số nguyên từ [`MINIMUM_MONTHS`] tới 1200.
pub(crate) fn read_months(reader: &mut ConfigReader<'_>) -> Result<u32, Invalid> {
    reader.get_with(&RETENTION_MONTHS, parse_months)
}

fn parse_months(raw: &str) -> Result<u32, String> {
    match raw.trim().parse::<u32>() {
        Ok(months) if months < MINIMUM_MONTHS => Err(format!(
            "must be at least {MINIMUM_MONTHS}: Vietnam's Decree 333/2026/ND-CP (Article 16(6)(c), \
             Article 20(3)) requires keeping system logs for {MINIMUM_MONTHS} months"
        )),
        Ok(months) if months <= MAXIMUM_MONTHS => Ok(months),
        _ => Err(format!(
            "must be a whole number of months between {MINIMUM_MONTHS} and {MAXIMUM_MONTHS}"
        )),
    }
}

/// Số ngày giữ ứng với `months` (khai cho sổ thời hạn lưu).
pub(crate) fn days(months: u32) -> u32 {
    months * DAYS_PER_MONTH
}

/// Mốc cắt: dòng ghi (`recorded_at`, nằm trong HMAC của chuỗi) TRƯỚC lúc này thì quá hạn.
pub(crate) fn cutoff(now: Timestamp, months: u32) -> Timestamp {
    now - autoxide_kernel::time::Duration::from_days(i64::from(days(months)))
}

/// Lịch dọn: hằng ngày, một job cho cả database.
pub(crate) fn schedule() -> Schedule {
    Schedule::new(PURGE_JOB, PURGE_JOB, Duration::from_secs(86_400))
}

/// Job dọn: tìm khách có chuỗi trên database, dọn chuỗi của từng khách trong chính khách đó.
pub(crate) struct PurgeJob {
    pub keys: DataKeys,
    pub tenants: TenantDirectory,
    pub months: u32,
}

#[autoxide_kernel::async_trait]
impl JobHandler for PurgeJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let cutoff = cutoff(Timestamp::now(), self.months);
        // Danh sách khách có chuỗi: đọc bản đã commit mới nhất (như job ký checkpoint); mỗi khách sau đó dọn qua
        // `tenant.db()` — đúng placement hiện tại.
        let tenants: Vec<(TenantKey,)> = job
            .sweep_all_tenants(&crate::cross_tenant::PURGE_EXPIRED)?
            .read_latest()
            .find::<ChainHead>()
            .filter(ChainHead::NAME.eq(HEAD.to_owned()))
            .filter(ChainHead::SEQUENCE.gt(0))
            .select((ChainHead::TENANT_ID,))
            .all()
            .await?;
        // Một khách hỏng không chặn khách khác: ghi log, làm tiếp, báo lỗi ở cuối để job thử lại.
        let mut failed = 0;
        for (key,) in tenants {
            let id = TenantId::from_uuid(key.as_uuid());
            let tenant = match self
                .tenants
                .open_other_tenant(id, &crate::cross_tenant::PURGE_EXPIRED)
                .await
            {
                // Khách đang dời / khởi tạo: để lượt sau. Khách đã xoá / gộp: không còn chuỗi để dọn ở đây.
                Ok(tenant) => match tenant.status() {
                    TenantStatus::Active | TenantStatus::Suspended | TenantStatus::Maintenance => {
                        tenant
                    }
                    _ => continue,
                },
                Err(error) => {
                    failed += 1;
                    tracing::error!(tenant_id = %id, code = error.code(), "audit purge cannot open a tenant");
                    continue;
                }
            };
            match prune(&tenant, &self.keys.for_tenant(&tenant), cutoff, BATCH).await {
                Ok(0) => {}
                Ok(removed) => {
                    tracing::info!(tenant_id = %id, removed, "audit entries past retention removed");
                }
                Err(error) => {
                    failed += 1;
                    tracing::error!(tenant_id = %id, %error, "audit purge failed for a tenant");
                }
            }
        }
        if failed > 0 {
            return Err(Error::internal(format!(
                "the audit purge failed for {failed} tenant(s); see the log"
            )));
        }
        Ok(())
    }
}

/// Xoá mọi dòng ghi trước `cutoff` ở đầu chuỗi của khách `tenant`, mỗi transaction tối đa `batch` dòng (lô có thể dài
/// hơn để không tách dòng xoá tài khoản khỏi dòng đã bỏ dữ liệu sau nó). Trả số dòng đã xoá. Chạy lại vô hại.
pub(crate) async fn prune(
    tenant: &TenantContext,
    keys: &DataKeysOn,
    cutoff: Timestamp,
    batch: u64,
) -> Result<u64, Error> {
    // Khoá lấy trước transaction: không gọi nhà cung cấp khoá khi đang giữ transaction ghi.
    let key = chain::active_key(keys).await?;
    let known = chain::keys_of(keys).await?;
    let mut removed = 0;
    loop {
        let done = prune_batch(tenant, &key, &known, cutoff, batch).await?;
        removed += done;
        if done == 0 {
            return Ok(removed);
        }
    }
}

/// Một lô của [`prune`]: một transaction, khoá đầu chuỗi suốt lô (bộ ghi chờ, không chen vào giữa).
async fn prune_batch(
    tenant: &TenantContext,
    key: &DataKey,
    known: &ChainKeys,
    cutoff: Timestamp,
    batch: u64,
) -> Result<u64, Error> {
    let id = TenantKey::new(tenant.id());
    let db = tenant.db();
    db.write_with_retry(move || async move {
        let transaction = db.begin_write().await?;
        let head = chain::lock_head(&transaction, id).await?;
        let chain::HeadState::Signed(v2_from) = chain::head_state(&head, id, known) else {
            return Err(chain::head_refused(chain::head_state(&head, id, known)));
        };
        let pruned = chain::pruned_of(&head).map_err(|()| chain::head_refused(chain::HeadState::Forged))?;
        let start = pruned.as_ref().map_or(0, |pruned| pruned.sequence);
        // Dòng chèn ngoài chuỗi (`sequence` trống) là dấu bị sửa (kiểm chuỗi báo nó): không dọn gì cho tới khi người vận
        // hành xem — một dòng xoá tài khoản giả như vậy không được làm "bằng chứng" để xoá đoạn đã bị bỏ dữ liệu.
        let unchained = transaction
            .find::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(id))
            .filter(ChainedEntry::SEQUENCE.is_null())
            .exists()
            .await?;
        if unchained {
            transaction.rollback().await?;
            return Err(Error::internal(format!(
                "the audit log of tenant {} has an entry inserted outside the chain: nothing is removed; run \
                 `autoxide doctor`",
                tenant.id()
            )));
        }
        // Lô đầu chuỗi theo index `(tenant_id, sequence)`; giữ phần liền mạch đã quá hạn.
        let rows = transaction
            .find::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(id))
            .filter(ChainedEntry::SEQUENCE.gt(Some(start)))
            .order_asc(ChainedEntry::SEQUENCE)
            .limit(batch)
            .all()
            .await?;
        let mut segment: Vec<ChainedEntry> = rows
            .into_iter()
            .enumerate()
            .take_while(|(index, row)| {
                row.recorded_at < cutoff && row.sequence == Some(start + 1 + *index as i64)
            })
            .map(|(_, row)| row)
            .collect();
        keep_deletion_proof(&transaction, id, &mut segment, cutoff).await?;
        let Some(last) = segment.last() else {
            transaction.rollback().await?;
            return Ok(0);
        };
        let (end, hash) = (last.sequence.unwrap_or(start), last.chain_hash.clone().unwrap_or_default());
        // Đọc danh sách tài khoản đã xoá SAU các dòng: dòng đã bỏ dữ liệu mình thấy thì event xoá của nó đã commit trước.
        // Chỉ subject của dòng đã bỏ dữ liệu trong đoạn (không đọc mọi tài khoản đã xoá của khách mỗi lô).
        let mut cleared: Vec<String> = segment
            .iter()
            .filter(|row| row.before.is_none() && row.after.is_none() && row.details.is_none())
            .filter_map(|row| row.subject.clone())
            .collect();
        cleared.sort_unstable();
        cleared.dedup();
        let forgotten = chain::forgotten_subjects(&transaction, id, Some(cleared)).await?;
        let mut walker = Walker::new(id, known, v2_from, forgotten, pruned.as_ref());
        for row in &segment {
            if let Err(Verdict::Broken { sequence, reason, .. }) = walker.step(row) {
                transaction.rollback().await?;
                return Err(Error::internal(format!(
                    "the audit log of tenant {} was tampered with at entry #{sequence} ({reason}): nothing is \
                     removed; run `autoxide doctor`",
                    tenant.id()
                )));
            }
        }
        let deleted = transaction
            .delete::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(id))
            .filter(ChainedEntry::SEQUENCE.gt(Some(start)))
            .filter(ChainedEntry::SEQUENCE.lte(Some(end)))
            .exec()
            .await?;
        if deleted != segment.len() as u64 {
            transaction.rollback().await?;
            return Err(Error::internal("the audit chain changed while old entries were removed"));
        }
        chain::move_pruned(&transaction, id, key, known, &head, &Pruned { sequence: end, hash }).await?;
        transaction.commit().await?;
        Ok(deleted)
    })
    .await
}

/// Không tách dòng xoá tài khoản khỏi các dòng đã bỏ dữ liệu cùng tài khoản nằm SAU đoạn: kiểm chuỗi cần nó để nhận các
/// dòng đó. Kéo dài đoạn tới dòng cuối như vậy khi mọi dòng tới đó đều quá hạn; không thì cắt đoạn trước dòng xoá.
async fn keep_deletion_proof(
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: TenantKey,
    segment: &mut Vec<ChainedEntry>,
    cutoff: Timestamp,
) -> Result<(), Error> {
    // Đoạn không được vượt qua dòng xoá tài khoản đã phải cắt bỏ (kéo dài lại qua nó sẽ lặp mãi).
    let mut ceiling = i64::MAX;
    loop {
        let Some(last) = segment.last().and_then(|row| row.sequence) else { return Ok(()) };
        let mut needed = None;
        for (index, row) in segment.iter().enumerate() {
            let Some(subject) = row.subject.clone().filter(|_| row.action == USER_DELETED) else {
                continue;
            };
            let later = transaction
                .find::<ChainedEntry>()
                .filter(ChainedEntry::TENANT_ID.eq(tenant))
                .filter(ChainedEntry::SUBJECT.eq(Some(subject)))
                .filter(ChainedEntry::SEQUENCE.gt(Some(last)))
                .filter(ChainedEntry::BEFORE.is_null())
                .filter(ChainedEntry::AFTER.is_null())
                .filter(ChainedEntry::DETAILS.is_null())
                .order_desc(ChainedEntry::SEQUENCE)
                .limit(1)
                .one()
                .await?;
            if let Some(sequence) = later.and_then(|row| row.sequence) {
                needed = Some((index, sequence));
                break;
            }
        }
        let Some((index, through)) = needed else { return Ok(()) };
        // Trước khi nạp: dòng cuối cần kéo tới phải quá hạn (một lần tra theo index) và không quá xa.
        let reachable = through < ceiling
            && through - last <= MAX_EXTEND
            && transaction
                .find::<ChainedEntry>()
                .filter(ChainedEntry::TENANT_ID.eq(tenant))
                .filter(ChainedEntry::SEQUENCE.eq(Some(through)))
                .filter(ChainedEntry::RECORDED_AT.lt(cutoff))
                .exists()
                .await?;
        if !reachable {
            if through - last > MAX_EXTEND {
                tracing::warn!(
                    tenant_id = %tenant.as_uuid(),
                    through,
                    "an account deletion entry waits for an erased entry far after it; old audit entries stay"
                );
            }
            ceiling = segment[index].sequence.unwrap_or(last);
            segment.truncate(index);
            continue;
        }
        let more = transaction
            .find::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(tenant))
            .filter(ChainedEntry::SEQUENCE.gt(Some(last)))
            .filter(ChainedEntry::SEQUENCE.lte(Some(through)))
            .order_asc(ChainedEntry::SEQUENCE)
            .all()
            .await?;
        let whole = more.len() as i64 == through - last
            && more.iter().enumerate().all(|(offset, row)| {
                row.recorded_at < cutoff && row.sequence == Some(last + 1 + offset as i64)
            });
        if whole {
            segment.extend(more);
        } else {
            ceiling = segment[index].sequence.unwrap_or(last);
            segment.truncate(index);
        }
    }
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod tests;
