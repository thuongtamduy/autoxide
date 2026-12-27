//! Job `privacy.forget_gone` (mỗi khách một lần mỗi ngày): dọn dữ liệu của người dùng không còn tài khoản ở khách nào.
//!
//! Event `auth.user_deleted` dọn ngay, nhưng chỉ ở khách có tài khoản. Lần quét này hỏi mọi module đang giữ dữ liệu của ai
//! (`PersonalData::people`), rồi nhờ module tài khoản phát event đó ở khách này cho người không còn tài khoản
//! (`AccountPresence::forget_gone`), nên mọi module của khách xoá phần của mình. Nó lo phần event gốc không tới được:
//!
//! - người có tài khoản ở khách khác (khách cha, nền tảng, khách gốc của sandbox) đã để lại dữ liệu ở khách này;
//! - dòng ghi cho tài khoản đã xoá từ trước khi `settle.rs` có, hay do module khác ghi; giấy tờ trong sổ đồng ý của tài khoản xoá từ trước
//!   khi có hạn giữ (`consent_proof.rs`).
//!
//! Hỏi theo lô; chạy lại, hay hai máy cùng chạy, không đổi gì thêm. Module tài khoản không trả lời chắc chắn được (một
//! database không mở được, một khách đang dời) thì không dọn ai; lượt sau quét lại.
//!
//! Đầu lượt, xếp lại job cho yêu cầu của người đã xoá tài khoản mà còn mở (`finishing.rs`: module tắt lúc event tới, job hỏng hẳn). Mỗi người
//! một job riêng, nên một người lỗi hay chậm không chặn người sau.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, Schedule};
use autoxide_kernel::privacy::PeoplePage;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Consent, ConsentState, Request, Subject};
use crate::held::put_off;
use crate::service::PrivacyService;

/// Loại job (cũng là tên lịch).
pub(crate) const FORGET_GONE: &str = "privacy.forget_gone";

/// Số người mỗi lô.
const BATCH: u64 = 500;
/// Tài khoản vừa tạo thì chưa hỏi: module khác có thể ghi trước khi transaction tạo tài khoản commit. ID người dùng là UUIDv7, tự nêu lúc nó
/// được tạo, nên không cần module nào cho biết giờ của dòng.
const SETTLED: Duration = Duration::from_hours(24);
/// Số trang mỗi job; còn thì job kế đi tiếp từ đó. Khách có hàng trăm nghìn người thì không job nào chạy quá lâu, và một job hỏng không làm
/// lại từ đầu: người có ID lớn (tài khoản mới nhất) vẫn tới lượt.
const PAGES: usize = if cfg!(test) { 2 } else { 200 };
/// Chạy chừng này (giờ thật) thì cũng để job kế đi tiếp: bản cài có hàng trăm database riêng thì mỗi trang phải hỏi từng database, và job quá
/// trần [`TIME_LIMIT`] sẽ làm lại đúng đoạn đó mãi.
const SLICE: std::time::Duration = std::time::Duration::from_secs(600);
/// Trang đầu của mỗi job đọc qua các bảng lớn, nên cho lâu hơn trần thường của một job.
pub(crate) const TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(1800);

/// Ban đêm giờ Việt Nam, rải ra cho nhiều khách.
pub(crate) fn schedule() -> Schedule {
    Schedule::daily(FORGET_GONE, FORGET_GONE, "02:00", "Asia/Ho_Chi_Minh")
        .for_each_tenant()
        .spread_over(std::time::Duration::from_secs(3 * 3600))
}

/// Một trang ID những người dùng mà chính module này còn thứ để dọn (`forget.rs`). Chủ thể không tài khoản cũng có dòng ở đây: bỏ ra lúc hỏi
/// (`accounts::users_among`). Sổ đồng ý: chỉ dòng còn kèm giấy tờ hay tên người chưa có hạn giữ.
pub(crate) async fn people(tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
    let read = tenant.db().read_latest();
    let requests = read.find::<Request>().filter(Request::SUBJECT_DELETED_AT.is_null());
    let users = read.find::<Subject>().filter(Subject::KIND.eq(crate::subjects::USER.to_owned()));
    let proofs = read.find::<Consent>().filter(crate::consent_proof::open_ended());
    Ok(page.merge([
        page.read(read.find::<ConsentState>(), ConsentState::USER_ID).await?,
        page.read(requests, Request::USER_ID).await?,
        page.read(users, Subject::SUBJECT_ID).await?,
        page.read(proofs, Consent::USER_ID).await?,
    ]))
}

/// ID của một tài khoản vừa được tạo, sau `since`. ID không phải UUIDv7 thì không nêu giờ: coi như đã cũ.
fn just_created(id: Uuid, since: Timestamp) -> bool {
    let created = (id.get_version_num() == 7).then(|| id.get_timestamp()).flatten();
    created.is_some_and(|at| {
        i64::try_from(at.to_unix().0).unwrap_or(i64::MAX) >= since.as_unix_seconds()
    })
}

/// Phần còn lại của một lượt quét. Lịch hằng đêm xếp job không có `after`: từ đầu.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Sweep {
    #[serde(default)]
    after: Option<Uuid>,
}

impl Job for Sweep {
    const KIND: &'static str = FORGET_GONE;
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
        let sweep: Sweep = serde_json::from_value(job.payload.clone()).unwrap_or_default();
        if let Some(after) = sweep.after {
            return self.find_gone(tenant, after).await;
        }
        // Trước, và không tuỳ phần sau: đóng yêu cầu của người đã xoá không cần biết ai còn tài khoản, nên khách đang dời hay module tài
        // khoản lỗi không được giữ nó lại.
        let queued = self.0.finish_all_later(tenant).await;
        let found = self.find_gone(tenant, Uuid::nil()).await;
        if let Err(error) = &queued {
            // Chỉ trả được một lỗi: lỗi hoãn của phần sau quyết lúc chạy lại.
            tracing::error!(%error, "requests of deleted users cannot be queued to finish");
        }
        found.and(queued)
    }
}

impl ForgetGone {
    /// Tìm người không còn tài khoản mà khách còn giữ dữ liệu, có ID sau `after`, báo mọi module xoá. Sau [`PAGES`] trang thì xếp job đi tiếp.
    async fn find_gone(&self, tenant: &TenantContext, after: Uuid) -> Result<(), Error> {
        if self.0.accounts()?.is_none() {
            return Ok(());
        }
        let (mut forgotten, mut failed) = (0, BTreeSet::new());
        let started = std::time::Instant::now();
        let mut page = PeoplePage::new(after, BATCH);
        for turn in 0.. {
            // Ít nhất một trang mỗi job, nên lượt quét luôn đi tới.
            if turn == PAGES || (turn > 0 && started.elapsed() >= SLICE) {
                self.go_on_later(tenant, page.after()).await?;
                break;
            }
            // Mọi module, kể cả module đang tắt và module này: mỗi người hỏi một lần dù bao nhiêu module giữ dữ liệu của họ.
            let found = self.0.export.people(tenant, &page).await?;
            failed.extend(found.failed);
            let mut people = found.ids;
            let Some(last) = people.last() else { break };
            page = page.next(*last);
            let since = Timestamp::now() - SETTLED;
            people.retain(|id| !just_created(*id, since));
            forgotten += self.0.forget_gone_once(tenant, &people).await.map_err(put_off)?.len();
        }
        if forgotten > 0 {
            tracing::info!(
                people = forgotten,
                "data of people without an account any more is being removed"
            );
        }
        if failed.is_empty() {
            return Ok(());
        }
        // Người của các module khác đã dọn xong; job hỏng để được chạy lại và để người vận hành thấy.
        let modules = failed.into_iter().collect::<Vec<_>>().join(", ");
        Err(Error::internal(format!(
            "these modules could not list the people they hold data about: {modules}"
        )))
    }

    /// Xếp job quét tiếp những người có ID sau `after`.
    async fn go_on_later(&self, tenant: &TenantContext, after: Uuid) -> Result<(), Error> {
        let options =
            EnqueueOptions::default().unique_while_pending(format!("{FORGET_GONE}:after:{after}"));
        let transaction = tenant.db().begin_write().await?;
        self.0.jobs.enqueue(&transaction, tenant, &Sweep { after: Some(after) }, options).await?;
        transaction.commit().await
    }
}
