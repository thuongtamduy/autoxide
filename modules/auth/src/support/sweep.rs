//! Lượt quét của hỗ trợ (5 phút một lần): yêu cầu vào chờ quá hạn → `expired`; lần cấp vừa hết hạn → event
//! `auth.support_access_expired` (ghi ở khách nền tảng, `relay` chuyển sang khách).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use uuid::Uuid;

use super::requests::{EXPIRED, PENDING, SupportRequestRow};
use super::{SupportGrantRow, SupportService, describe, subject};
use crate::events;

impl SupportService {
    /// Lượt quét: yêu cầu chờ quá hạn → `expired`; lần cấp vừa hết hạn → event `auth.support_access_expired` ở khách
    /// (mốc kết thúc trong nhật ký của khách), một lần mỗi lần cấp.
    pub(crate) async fn sweep(&self) -> Result<(), Error> {
        let platform = self.platform()?;
        let now = Timestamp::now();
        let transaction = platform.db().begin_write().await?;
        // Khoá theo `id` trước khi đổi (cùng thứ tự với `close_all_support`): hai bên chồng nhau ở yêu cầu vừa quá hạn thì
        // một bên chờ bên kia, không khoá chéo.
        let expired: Vec<Uuid> = transaction
            .find::<SupportRequestRow>()
            .filter(SupportRequestRow::STATUS.eq(PENDING.to_owned()))
            .filter(SupportRequestRow::EXPIRES_AT.lte(now))
            .for_update()
            .order_asc(SupportRequestRow::ID)
            .all()
            .await?
            .into_iter()
            .map(|request| request.id)
            .collect();
        if !expired.is_empty() {
            transaction
                .update::<SupportRequestRow>()
                .set(SupportRequestRow::STATUS, EXPIRED.to_owned())
                .filter(SupportRequestRow::ID.is_in(expired))
                .filter(SupportRequestRow::STATUS.eq(PENDING.to_owned()))
                .exec()
                .await?;
        }
        transaction.commit().await?;
        let ended = platform
            .db()
            .read_latest()
            .find::<SupportGrantRow>()
            .filter(SupportGrantRow::EXPIRY_RECORDED.eq(false))
            .filter(SupportGrantRow::EXPIRES_AT.lte(now))
            .filter(SupportGrantRow::REVOKED_AT.is_null())
            .limit(SWEEP_LIMIT)
            .all()
            .await?;
        for grant in ended {
            let claim = platform.db().begin_write().await?;
            let claimed = claim
                .update::<SupportGrantRow>()
                .set(SupportGrantRow::EXPIRY_RECORDED, true)
                .filter(SupportGrantRow::ID.eq(grant.id))
                .filter(SupportGrantRow::EXPIRY_RECORDED.eq(false))
                .exec()
                .await?;
            // Ghi ở khách nền tảng cùng transaction với dấu "đã ghi hết hạn"; `relay` chuyển sang khách.
            if claimed == 1 {
                let event = events::SupportAccessExpired(Change::created(describe(&grant)));
                self.outbox
                    .record(&claim, &platform, Actor::system(), subject(grant.id), &event)
                    .await?;
            }
            claim.commit().await?;
        }
        Ok(())
    }
}

/// Số lần cấp tối đa mỗi lượt quét; còn thì lượt sau.
const SWEEP_LIMIT: u64 = 500;

/// Loại job (cũng là tên lịch) của lượt quét.
pub(crate) const SWEEP: &str = "auth.support_access_sweep";

/// Chạy 5 phút một lần.
pub(crate) fn sweep_schedule() -> Schedule {
    Schedule::new(SWEEP, SWEEP, std::time::Duration::from_secs(300))
}

/// Job `auth.support_access_sweep`.
pub(crate) struct SupportSweep(pub Arc<SupportService>);

#[autoxide_kernel::async_trait]
impl JobHandler for SupportSweep {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        self.0.sweep().await
    }
}
