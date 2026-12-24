//! Lịch kiểm chuỗi băm định kỳ: chuỗi bị sửa thì tự lộ ra (event `audit.chain_broken`), không chờ ai bấm kiểm.
//!
//! Kiểm một chuỗi là đọc mọi dòng của khách, nên tải có trần: mỗi khách một lần mỗi tuần, ngày trong tuần lấy theo ID khách
//! (mỗi đêm khoảng một phần bảy số khách), chạy ban đêm giờ Việt Nam và rải ra bốn giờ (lịch theo khách của kernel). Khách
//! vừa được kiểm tay thì đêm đó bỏ qua; khách lỡ lượt (máy chủ tắt) thì kiểm vào đêm sau.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::time::{Duration, Timestamp};

use crate::entity::Verification;
use crate::service::AuditService;

/// Loại job (cũng là tên lịch), mỗi khách một job mỗi đêm. Khác [`crate::verification::VERIFY_JOB`] (người bấm): job này
/// tự quyết đêm nay có tới lượt khách không.
pub(crate) const SCHEDULED_CHECK: &str = "audit.scheduled_check";

const DAYS: i64 = 7;
/// Đã kiểm trong khoảng này (kể cả kiểm tay) thì chưa kiểm lại.
const RECENT: Duration = Duration::from_hours(24 * (DAYS - 1) - 12);
/// Quá khoảng này chưa kiểm lại là đã lỡ lượt: kiểm ngay đêm nay.
const MISSED: Duration = Duration::from_hours(24 * DAYS + 12);

pub(crate) fn schedule() -> Schedule {
    Schedule::daily(SCHEDULED_CHECK, SCHEDULED_CHECK, "01:00", "Asia/Ho_Chi_Minh")
        .for_each_tenant()
        .spread_over(std::time::Duration::from_secs(4 * 3600))
}

pub(crate) struct ScheduledCheck(pub Arc<AuditService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ScheduledCheck {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("audit.scheduled_check needs a tenant"))?;
        let last = tenant.db().read_latest().find::<Verification>().one().await?;
        let now = Timestamp::now();
        // Chỉ kết quả còn đúng chữ ký, không ở tương lai, mới được hoãn lần kiểm: người sửa database không tắt được lịch
        // bằng cách ghi một giờ kiểm mới vào dòng kết quả.
        let last = match last {
            Some(row) if self.0.proof(tenant).await?.holds(&row) => row.checked_at,
            Some(_) => Some(Timestamp::MIN),
            None => None,
        };
        let last = last.map(|at| if at > now { Timestamp::MIN } else { at });
        if !is_due(tenant.id().as_uuid().as_u128(), last, now) {
            return Ok(());
        }
        self.0.record_check(tenant).await
    }
}

/// Đêm nay (`now`) có kiểm khách `tenant` không, khi lần kiểm gần nhất xong lúc `last`.
fn is_due(tenant: u128, last: Option<Timestamp>, now: Timestamp) -> bool {
    if let Some(last) = last {
        if last > now - RECENT {
            return false;
        }
        if last < now - MISSED {
            return true;
        }
    }
    // Phần cuối của UUIDv7 là ngẫu nhiên: chia đều khách cho các ngày. Lịch chạy 18:00–22:00 UTC nên cả đêm cùng một ngày.
    let day = now.as_unix_seconds().div_euclid(86_400);
    day.rem_euclid(DAYS) == (tenant % 7) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mỗi tuần đúng một đêm; vừa kiểm thì bỏ qua, lỡ lượt thì kiểm ngay.
    #[test]
    fn moi_khach_mot_dem_moi_tuan() {
        let start = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        for tenant in 0..20u128 {
            let nights = (0..7).map(|night| start + Duration::from_hours(24 * night));
            assert_eq!(nights.filter(|now| is_due(tenant, None, *now)).count(), 1);
        }
        // Kiểm đều: mỗi lần kiểm cách lần trước đúng một tuần, dù chạy sớm hay muộn vài giờ trong đêm.
        let (mut last, mut checks) = (None, Vec::new());
        for night in 0..35 {
            let now = start + Duration::from_hours(24 * night + night % 4);
            if is_due(3, last, now) {
                last = Some(now);
                checks.push(night);
            }
        }
        assert_eq!(checks.len(), 5, "{checks:?}");
        assert!(checks.windows(2).all(|pair| pair[1] - pair[0] == 7), "{checks:?}");
        let ago = |hours| Some(start - Duration::from_hours(hours));
        assert!((0..7).all(|tenant| !is_due(tenant, ago(30), start)));
        assert!((0..7).all(|tenant| is_due(tenant, ago(24 * 9), start)));
    }
}
