//! Job `privacy.forget_gone` (mỗi khách một lần mỗi ngày): dọn dữ liệu của người dùng không còn tài khoản ở khách nào.
//!
//! Event `auth.user_deleted` dọn ngay, nhưng chỉ ở khách có tài khoản. Lần quét này lo phần event không tới được:
//!
//! - người có tài khoản ở khách khác (khách cha, nền tảng, khách gốc của sandbox) đã để lại dữ liệu ở khách này;
//! - dòng ghi cho tài khoản đã xoá từ trước khi `settle.rs` có, hay do module khác ghi; giấy tờ trong sổ đồng ý của tài khoản xoá từ trước
//!   khi có hạn giữ (`consent_proof.rs`).
//!
//! Hỏi theo lô, dọn như event: chạy lại, hay hai máy cùng chạy, không đổi gì thêm. Module tài khoản không trả lời chắc chắn được (một
//! database không mở được, một khách đang dời) thì không dọn ai; lượt sau quét lại.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::entity::{Consent, ConsentState, Request, Subject};
use crate::service::PrivacyService;
use crate::settle::put_off;

/// Loại job (cũng là tên lịch).
pub(crate) const FORGET_GONE: &str = "privacy.forget_gone";

/// Số người mỗi lô.
const BATCH: u64 = 500;
/// Dòng mới hơn mức này thì chưa hỏi: module khác có thể ghi trước khi tài khoản được tạo xong.
const SETTLED: Duration = Duration::from_hours(24);

/// Ban đêm giờ Việt Nam, rải ra cho nhiều khách.
pub(crate) fn schedule() -> Schedule {
    Schedule::daily(FORGET_GONE, FORGET_GONE, "02:00", "Asia/Ho_Chi_Minh")
        .for_each_tenant()
        .spread_over(std::time::Duration::from_secs(3 * 3600))
}

/// Bảng có người dùng cần hỏi.
#[derive(Debug, Clone, Copy)]
enum Source {
    Consents,
    Requests,
    Subjects,
    /// Sổ đồng ý: chỉ dòng còn kèm giấy tờ hay tên người chưa có hạn giữ.
    Proofs,
}

impl Source {
    /// Lô người kế tiếp sau `after`, theo thứ tự ID người (index `(tenant_id, user_id, …)`).
    async fn next(self, tenant: &TenantContext, after: Uuid) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let before = Timestamp::now() - SETTLED;
        let rows: Vec<(Uuid,)> = match self {
            Source::Consents => {
                read.find::<ConsentState>()
                    .filter(ConsentState::USER_ID.gt(after))
                    .filter(ConsentState::UPDATED_AT.lt(before))
                    .select((ConsentState::USER_ID,))
                    .group_by(ConsentState::USER_ID)
                    .order_asc(ConsentState::USER_ID)
                    .limit(BATCH)
                    .all()
                    .await?
            }
            Source::Requests => {
                read.find::<Request>()
                    .filter(Request::USER_ID.gt(after))
                    .filter(Request::SUBJECT_DELETED_AT.is_null())
                    .filter(Request::UPDATED_AT.lt(before))
                    .select((Request::USER_ID,))
                    .group_by(Request::USER_ID)
                    .order_asc(Request::USER_ID)
                    .limit(BATCH)
                    .all()
                    .await?
            }
            Source::Subjects => {
                read.find::<Subject>()
                    .filter(Subject::SUBJECT_ID.gt(after))
                    .filter(Subject::KIND.eq(crate::subjects::USER.to_owned()))
                    .filter(Subject::UPDATED_AT.lt(before))
                    .select((Subject::SUBJECT_ID,))
                    .group_by(Subject::SUBJECT_ID)
                    .order_asc(Subject::SUBJECT_ID)
                    .limit(BATCH)
                    .all()
                    .await?
            }
            Source::Proofs => {
                read.find::<Consent>()
                    .filter(Consent::USER_ID.gt(after))
                    .filter(crate::consent_proof::open_ended())
                    .filter(Consent::RECORDED_AT.lt(before))
                    .select((Consent::USER_ID,))
                    .group_by(Consent::USER_ID)
                    .order_asc(Consent::USER_ID)
                    .limit(BATCH)
                    .all()
                    .await?
            }
        };
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }
}

/// Chạy job [`FORGET_GONE`].
pub(crate) struct ForgetGone(pub(crate) Arc<PrivacyService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ForgetGone {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("privacy.forget_gone needs a tenant"))?;
        if self.0.accounts()?.is_none() {
            return Ok(());
        }
        let mut forgotten = 0_u64;
        for source in [Source::Consents, Source::Requests, Source::Subjects, Source::Proofs] {
            let mut after = Uuid::nil();
            loop {
                let people = source.next(tenant, after).await?;
                let Some(last) = people.last().copied() else { break };
                after = last;
                for user_id in self.0.gone_among(tenant, people).await.map_err(put_off)? {
                    self.0.forget_gone(tenant, user_id).await?;
                    forgotten += 1;
                }
            }
        }
        if forgotten > 0 {
            tracing::info!(forgotten, "privacy data of people without an account any more removed");
        }
        Ok(())
    }
}
