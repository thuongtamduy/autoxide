//! Đóng yêu cầu xoá, hạn chế, phản đối của người đã xoá tài khoản, SAU khi mọi module nhận xong event xoá.
//!
//! `forget.rs` để các yêu cầu đó mở, bằng chứng nêu event phải chờ. Job [`FINISH`] hỏi kernel event đó đã tới mọi bên nhận chưa; chưa thì
//! hoãn (kernel giao lại không bao giờ bỏ cuộc). Rồi thì đếm phần còn lại trong bản xuất của người đó, như lúc nhân sự đóng tay
//! (`request_closing.rs`), và đóng:
//!
//! - yêu cầu xoá: `completed`, bằng chứng kèm phần còn lại — thứ luật hay thời hạn lưu của module bắt giữ (vd audit log);
//! - hạn chế, phản đối: không còn gì thì `cancelled` như mọi yêu cầu hết đối tượng; còn thì `completed`, tức vẫn có hiệu lực với phần còn lại.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::Request;
use crate::forget::{Closing, close};
use crate::requests::{CANCELLED, COMPLETED};
use crate::service::PrivacyService;

/// Loại job.
pub(crate) const FINISH: &str = "privacy.finish_deletion";

/// Số dòng mỗi lô khi xếp lại job.
const PEOPLE: u64 = 500;

const NOTHING_LEFT: &str = "The account and its data were deleted.";
const SOME_KEPT: &str = "The account was deleted. `evidence` lists what the modules still keep.";
const STILL_RESTRICTED: &str =
    "The account was deleted. The restriction stays in force for what the modules still keep.";

#[derive(Debug, Serialize, Deserialize)]
struct FinishDeletion {
    user_id: Uuid,
}

impl Job for FinishDeletion {
    const KIND: &'static str = FINISH;
}

/// Xếp job đóng yêu cầu của `user_id`, đang chờ event xoá `event_id`, trong `transaction`.
///
/// Mỗi người, mỗi event một job chờ: lượt quét hằng ngày xếp lại mà không thêm job thứ hai. Có event trong khoá vì một lần xoá nữa có thể tới
/// đúng lúc job của lần trước đã đóng xong mà hàng đợi chưa ghi nó xong; chung khoá thì job của lần sau bị bỏ.
pub(crate) async fn finish_later(
    jobs: &JobQueue,
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
    event_id: Option<Uuid>,
) -> Result<(), Error> {
    let job = FinishDeletion { user_id };
    let event = event_id.unwrap_or_default();
    let options =
        EnqueueOptions::default().unique_while_pending(format!("{FINISH}:{user_id}:{event}"));
    jobs.enqueue(transaction, tenant, &job, options).await?;
    Ok(())
}

/// Kết quả một lần [`PrivacyService::finish_deletion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finished {
    /// Không còn yêu cầu nào chờ.
    Yes,
    /// Còn module chưa dọn xong từ lúc này.
    NotYet(Timestamp),
}

impl PrivacyService {
    /// Xếp lại job cho mọi người còn yêu cầu chờ mà không còn job nào: module tắt lúc event tới, job đã hỏng hẳn. Không đóng tại chỗ: đếm phần
    /// còn lại của một người có thể lâu, và job của từng người có thời hạn, lịch thử lại riêng, không ai chặn ai.
    pub(crate) async fn finish_all_later(&self, tenant: &TenantContext) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let waiting: Vec<(Uuid, Option<String>)> = tenant
                .db()
                .read_latest()
                .find::<Request>()
                .filter(Request::USER_ID.gt(after))
                .filter(is_waiting())
                .select((Request::USER_ID, Request::EVIDENCE))
                .order_asc(Request::USER_ID)
                .limit(PEOPLE)
                .all()
                .await?;
            let Some((last, _)) = waiting.last() else { return Ok(()) };
            after = *last;
            let transaction = tenant.db().begin_write().await?;
            // Mọi yêu cầu còn chờ của một người nêu cùng một event (`forget.rs`): hàng đợi bỏ lần xếp trùng.
            for (user_id, evidence) in &waiting {
                let event_id = awaited_event(evidence.as_deref());
                finish_later(&self.jobs, &transaction, tenant, *user_id, event_id).await?;
            }
            transaction.commit().await?;
        }
    }

    /// Đóng các yêu cầu còn chờ của `user_id`, người đã xoá tài khoản. Gọi lại không đổi gì thêm.
    pub(crate) async fn finish_deletion(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Finished, Error> {
        let read = tenant.db().read_latest();
        let waiting = read.find::<Request>().filter(waiting_of(user_id)).all().await?;
        if waiting.is_empty() {
            return Ok(Finished::Yes);
        }
        let events: BTreeSet<Uuid> = waiting
            .iter()
            .filter_map(|request| awaited_event(request.evidence.as_deref()))
            .collect();
        for event_id in &events {
            if !is_finished(tenant, *event_id).await? {
                let since = waiting.iter().filter_map(|request| request.subject_deleted_at).min();
                return Ok(Finished::NotYet(since.unwrap_or_else(Timestamp::now)));
            }
        }
        let remaining = self.remaining_elsewhere(tenant, user_id).await?;
        let checked_at = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        // Cùng khoá đầu tiên với `forget.rs`: một event xoá nữa tới lúc này thì xếp hàng, không khoá chéo các dòng yêu cầu.
        transaction.lock_key(&crate::consent::answer_key(user_id)).await?;
        let open = transaction
            .find::<Request>()
            .filter(waiting_of(user_id))
            .order_asc(Request::ID)
            .for_update()
            .all()
            .await?;
        let mut newer = false;
        for request in &open {
            let event_id = awaited_event(request.evidence.as_deref());
            // Một lần xoá khác vừa tới giữa hai lần đọc: chưa hỏi event đó. Làm lại.
            if event_id.is_some_and(|id| !events.contains(&id)) {
                newer = true;
                continue;
            }
            let evidence = json!({"account_deleted": {
                "event_id": event_id, "checked_at": checked_at, "remaining": remaining,
            }});
            let (status, resolution) = match (request.kind == "delete", remaining.is_empty()) {
                (true, true) => (COMPLETED, NOTHING_LEFT),
                (true, false) => (COMPLETED, SOME_KEPT),
                (false, true) => (CANCELLED, NOTHING_LEFT),
                (false, false) => (COMPLETED, STILL_RESTRICTED),
            };
            let closing =
                Closing { actor: Actor::system(), status, resolution, evidence: Some(&evidence) };
            close(&transaction, Some(&self.outbox), tenant, request, &closing).await?;
        }
        transaction.commit().await?;
        Ok(if newer { Finished::NotYet(checked_at) } else { Finished::Yes })
    }

    /// Phần dữ liệu các module khác còn giữ về tài khoản `user_id` (module → số mục trong bản xuất), bỏ module không còn gì. Không có phần
    /// của chính `privacy`: sổ đồng ý và yêu cầu là bằng chứng phải giữ. Đọc bản vừa commit: con số này thành bằng chứng, và quyết hạn chế còn
    /// hiệu lực không.
    pub(crate) async fn remaining_elsewhere(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<BTreeMap<&'static str, usize>, Error> {
        let data = self.export.export_latest(tenant, user_id).await?;
        Ok(data
            .iter()
            .filter(|(module, _)| **module != "privacy")
            .map(|(module, part)| (*module, entries(part)))
            .filter(|(_, count)| *count > 0)
            .collect())
    }
}

/// Yêu cầu còn chờ của `user_id`: còn mở mà chủ thể đã xoá tài khoản.
fn waiting_of(user_id: Uuid) -> Cond<Request> {
    is_waiting().with(Request::USER_ID.eq(user_id))
}

fn is_waiting() -> Cond<Request> {
    Cond::all().with(Request::CLOSED_AT.is_null()).with(Request::SUBJECT_DELETED_AT.is_not_null())
}

/// ID event xoá tài khoản mà một yêu cầu chờ, đọc từ bằng chứng của nó (`forget.rs` ghi).
fn awaited_event(evidence: Option<&str>) -> Option<Uuid> {
    let evidence: Value = serde_json::from_str(evidence?).ok()?;
    evidence["account_deleted"]["event_id"].as_str()?.parse().ok()
}

/// Mọi module đã nhận xong event `event_id`.
async fn is_finished(tenant: &TenantContext, event_id: Uuid) -> Result<bool, Error> {
    // Tên event là `<module phát>.<việc>`.
    let emitter = USER_DELETED.split('.').next().unwrap_or_default();
    autoxide_kernel::unstable::event::finished_everywhere(tenant, emitter, event_id).await
}

/// Số mục trong phần dữ liệu của một module: phần tử của danh sách, trường có giá trị của đối tượng (đếm sâu); `null`
/// không tính.
fn entries(part: &Value) -> usize {
    match part {
        Value::Null => 0,
        Value::Array(items) => items.len(),
        Value::Object(fields) => fields.values().map(entries).sum(),
        _ => 1,
    }
}

/// Chạy job [`FINISH`].
pub(crate) struct Finisher(pub(crate) Arc<PrivacyService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Finisher {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let FinishDeletion { user_id } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("privacy: a finishing job without a tenant"))?;
        match self.0.finish_deletion(tenant, user_id).await? {
            Finished::Yes => Ok(()),
            Finished::NotYet(since) => Err(crate::held::wait(crate::held::MODULES, since).into()),
        }
    }
}
