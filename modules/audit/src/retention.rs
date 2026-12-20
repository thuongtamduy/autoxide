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
//! Dòng xoá tài khoản (`USER_DELETED`) là bằng chứng cho phép các dòng cùng tài khoản đã bỏ dữ liệu: trước khi xoá nó,
//! lô ghi (nếu chưa có) bằng chứng đã ký ở `audit_forgotten` — bảng không bị dọn — nên dòng đã bỏ dữ liệu nằm sau nó
//! vẫn kiểm được, và event tới rất muộn về tài khoản đó vẫn được ghi như đã bỏ dữ liệu. Đoạn dọn không phải chờ hay kéo
//! dài vì dòng xoá tài khoản.

use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::security::{DataKey, DataKeys, DataKeysOn};
use autoxide_kernel::unstable::tenancy::{TenantDirectory, TenantStatus};

use crate::chain::{self, ChainKeys, HEAD, Pruned, Verdict, Walker};
use crate::entity::{ChainHead, ChainedEntry};

/// Loại job (và tên lịch) dọn audit quá hạn.
pub(crate) const PURGE_JOB: &str = "audit.purge";

/// Mức sàn của thời hạn lưu theo luật, là dữ liệu có ngày hiệu lực (luật đổi thì thêm dòng, không sửa dòng cũ): ngày bắt
/// đầu hiệu lực (năm, tháng, ngày), số tháng tối thiểu, căn cứ. Sàn đang áp dụng là dòng có ngày hiệu lực muộn nhất không
/// sau hôm nay. Căn cứ và nguồn đã đọc: `docs/DECISIONS.md` mục "Thời hạn giữ audit".
pub(crate) const LEGAL_FLOORS: [LegalFloor; 1] = [LegalFloor {
    from: (2026, 8, 19),
    months: 12,
    basis: "Decree 333/2026/ND-CP Article 16(6)(c), Article 20(3)",
}];

/// Một mức sàn của thời hạn lưu (xem [`LEGAL_FLOORS`]).
pub(crate) struct LegalFloor {
    pub from: (i16, i8, i8),
    pub months: u32,
    pub basis: &'static str,
}

/// Mặc định của thời hạn lưu (tháng): mức sàn hiện hành lúc viết, cũng là mặc định của `AUTOXIDE_AUDIT_RETENTION_MONTHS`.
pub(crate) const MINIMUM_MONTHS: u32 = 12;

/// Mức sàn (tháng) và căn cứ có hiệu lực ngày `on`. Trước dòng sớm nhất: dùng dòng sớm nhất (không bao giờ thấp hơn).
pub(crate) fn legal_floor(on: Date) -> &'static LegalFloor {
    let mut chosen = &LEGAL_FLOORS[0];
    for floor in &LEGAL_FLOORS {
        let starts = Date::new(floor.from.0, floor.from.1, floor.from.2);
        if starts.is_some_and(|starts| starts <= on) {
            chosen = floor;
        }
    }
    chosen
}

/// Số tháng của [`legal_floor`].
pub(crate) fn minimum_months(on: Date) -> u32 {
    legal_floor(on).months
}

/// Trần của thời hạn lưu (tháng): 100 năm — đủ cho mọi luật giữ lâu hơn, vẫn là số hợp lý.
const MAXIMUM_MONTHS: u32 = 1200;

/// Số ngày tính cho một tháng: tháng dài nhất, nên mốc cắt không bao giờ sớm hơn N tháng dương lịch.
const DAYS_PER_MONTH: u32 = 31;

/// Số dòng xoá mỗi transaction.
const BATCH: u64 = 1000;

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
    let floor = legal_floor(Date::today_utc());
    reader.get_with(&RETENTION_MONTHS, |raw| parse_months(raw, floor))
}

fn parse_months(raw: &str, floor: &LegalFloor) -> Result<u32, String> {
    let minimum = floor.months;
    match raw.trim().parse::<u32>() {
        Ok(months) if months < minimum => Err(format!(
            "must be at least {minimum}: Vietnam's {} requires keeping system logs for {minimum} months",
            floor.basis
        )),
        Ok(months) if months <= MAXIMUM_MONTHS => Ok(months),
        _ => {
            Err(format!("must be a whole number of months between {minimum} and {MAXIMUM_MONTHS}"))
        }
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
        // Thời hạn đã cấu hình, không ngắn hơn mức sàn của luật đang có hiệu lực hôm nay (sàn có thể đã tăng sau lúc khởi
        // động).
        let months = self.months.max(minimum_months(Date::today_utc()));
        let cutoff = cutoff(Timestamp::now(), months);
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
                // Khách đang dời / khởi tạo: để lượt sau. Khách đã gộp: dòng của nó đã ghi lại ở khách nhận và bị dọn
                // lúc gộp (`relocation.rs`).
                Ok(tenant) => match tenant.status() {
                    TenantStatus::Active | TenantStatus::Suspended | TenantStatus::Maintenance => {
                        tenant
                    }
                    // Khách đã xoá hẳn: phần giữ lại theo luật xoá theo tuổi, không kiểm chuỗi (`erased.rs`).
                    TenantStatus::Deleted => {
                        let done = match crate::erased::clear(&tenant, BATCH).await {
                            Ok(_) => {
                                let keys = self.keys.for_tenant(&tenant);
                                crate::erased::prune(&tenant, &keys, cutoff, BATCH).await
                            }
                            Err(error) => Err(error),
                        };
                        match done {
                            Ok(0) => {}
                            Ok(removed) => {
                                tracing::info!(tenant_id = %id, removed, "audit entries of an erased tenant removed");
                            }
                            Err(error) => {
                                failed += 1;
                                tracing::error!(tenant_id = %id, %error, "audit purge failed for an erased tenant");
                            }
                        }
                        continue;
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

/// Xoá mọi dòng ghi trước `cutoff` ở đầu chuỗi của khách `tenant`, mỗi transaction tối đa `batch` dòng. Trả số dòng đã
/// xoá. Chạy lại vô hại.
pub(crate) async fn prune(
    tenant: &TenantContext,
    keys: &DataKeysOn,
    cutoff: Timestamp,
    batch: u64,
) -> Result<u64, Error> {
    // Khoá lấy trước transaction: không gọi nhà cung cấp khoá khi đang giữ transaction ghi.
    let known = chain::keys_of(keys).await?;
    let key = chain::signing_key(keys, &known).await?;
    prune_from(tenant, keys, key, known, cutoff, batch).await
}

/// [`prune`] với khoá đã nạp (`key`, `known`). Khoá bị xoay giữa hai lô (đầu chuỗi ký bằng khoá chưa nạp): nạp lại mọi
/// khoá từ `keys` rồi chạy lại lô đó một lần, như bộ ghi.
async fn prune_from(
    tenant: &TenantContext,
    keys: &DataKeysOn,
    mut key: DataKey,
    mut known: ChainKeys,
    cutoff: Timestamp,
    batch: u64,
) -> Result<u64, Error> {
    let mut removed = 0;
    loop {
        let done = match prune_batch(tenant, &key, &known, cutoff, batch).await? {
            Some(done) => done,
            None => {
                known = chain::keys_of(keys).await?;
                key = chain::signing_key(keys, &known).await?;
                prune_batch(tenant, &key, &known, cutoff, batch)
                    .await?
                    .ok_or_else(|| chain::head_refused(chain::HeadState::UnknownKey))?
            }
        };
        removed += done;
        if done == 0 {
            return Ok(removed);
        }
    }
}

/// Một lô của [`prune`]: một transaction, khoá đầu chuỗi suốt lô (bộ ghi chờ, không chen vào giữa). `None`: đầu chuỗi
/// ký bằng khoá không có trong `known` (khoá vừa xoay; chưa xoá gì). Lượt xoay khoá chưa xong (còn bằng chứng chờ ký
/// lại): lỗi, không xoá gì — dời mốc neo bằng khoá mới thì các bằng chứng đó không còn được nhận.
async fn prune_batch(
    tenant: &TenantContext,
    key: &DataKey,
    known: &ChainKeys,
    cutoff: Timestamp,
    batch: u64,
) -> Result<Option<u64>, Error> {
    let id = TenantKey::new(tenant.id());
    let db = tenant.db();
    db.write_with_retry(move || async move {
        let transaction = db.begin_write().await?;
        let head = chain::lock_head(&transaction, id).await?;
        let v2_from = match chain::head_state(&head, id, known) {
            chain::HeadState::Signed(v2_from) => v2_from,
            chain::HeadState::UnknownKey => {
                transaction.rollback().await?;
                return Ok(None);
            }
            state => return Err(chain::head_refused(state)),
        };
        if crate::forgotten::handover_pending(&transaction, id, &head, known).await? {
            transaction.rollback().await?;
            return Err(crate::forgotten::rotation_unfinished(id));
        }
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
        let segment: Vec<ChainedEntry> = rows
            .into_iter()
            .enumerate()
            .take_while(|(index, row)| {
                row.recorded_at < cutoff && row.sequence == Some(start + 1 + *index as i64)
            })
            .map(|(_, row)| row)
            .collect();
        let Some(last) = segment.last() else {
            transaction.rollback().await?;
            return Ok(Some(0));
        };
        let (end, hash) = (last.sequence.unwrap_or(start), last.chain_hash.clone().unwrap_or_default());
        // Đọc danh sách tài khoản đã xoá SAU các dòng: dòng đã bỏ dữ liệu mình thấy thì event xoá của nó đã commit trước.
        // Chỉ subject của dòng đã bỏ dữ liệu trong đoạn (không đọc mọi tài khoản đã xoá của khách mỗi lô).
        // Kèm bằng chứng bỏ dữ liệu riêng từng dòng (`forgotten::entry_proof`).
        let mut cleared: Vec<String> = segment
            .iter()
            .filter(|row| row.before.is_none() && row.after.is_none() && row.details.is_none())
            .flat_map(|row| {
                row.subject.clone().into_iter().chain([crate::forgotten::entry_proof(row.id)])
            })
            .collect();
        cleared.sort_unstable();
        cleared.dedup();
        let forgotten = crate::forgotten::subjects(&transaction, id, known, &head, Some(cleared)).await?;
        let mut walker = Walker::new(id, known, v2_from, forgotten, pruned.as_ref());
        let rows: Vec<ChainedEntry> = segment.iter().map(|row| (*row).clone()).collect();
        let origins = chain::origin_macs(&transaction, id, &rows).await?;
        for row in &segment {
            let origin = origins.get(&row.id).map(String::as_str);
            if let Err(Verdict::Broken { sequence, reason, .. }) = walker.step(row, origin) {
                transaction.rollback().await?;
                return Err(Error::internal(format!(
                    "the audit log of tenant {} was tampered with at entry #{sequence} ({reason}): nothing is \
                     removed; run `autoxide doctor`",
                    tenant.id()
                )));
            }
        }
        // Dòng xoá tài khoản sắp bị xoá (đã kiểm ở trên): giữ bằng chứng của nó ở `audit_forgotten`.
        let erased: Vec<String> = segment
            .iter()
            .filter(|row| row.action == USER_DELETED)
            .filter_map(|row| row.subject.clone())
            // Subject mang tiền tố bằng chứng dòng không phải tài khoản: không ghi thành bằng chứng riêng dòng đã ký.
            .filter(|subject| !subject.starts_with(crate::forgotten::ENTRY_PROOF))
            .collect();
        crate::forgotten::remember(&transaction, id, key, erased).await?;
        let deleted = transaction
            .delete::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(id))
            .filter(ChainedEntry::SEQUENCE.gt(Some(start)))
            .filter(ChainedEntry::SEQUENCE.lte(Some(end)))
            .exec()
            .await?;
        // Bằng chứng bỏ dữ liệu riêng dòng của các dòng vừa xoá: không còn dòng nào cần nó.
        let gone: Vec<String> =
            segment.iter().map(|row| crate::forgotten::entry_proof(row.id)).collect();
        transaction
            .delete::<crate::entity::ForgottenSubject>()
            .filter(crate::entity::ForgottenSubject::TENANT_ID.eq(id))
            .filter(crate::entity::ForgottenSubject::SUBJECT.is_in(gone))
            .exec()
            .await?;
        if deleted != segment.len() as u64 {
            transaction.rollback().await?;
            return Err(Error::internal("the audit chain changed while old entries were removed"));
        }
        chain::move_pruned(&transaction, id, key, known, &head, &Pruned { sequence: end, hash }).await?;
        transaction.commit().await?;
        Ok(Some(deleted))
    })
    .await
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod tests;
