//! Yêu cầu hạn chế / phản đối xử lý (Luật 91/2025/QH15 Điều 4, Điều 10; Nghị định 356/2025 Điều 5 khoản 2): suy ra từ
//! `privacy_request`, không có bảng riêng.
//!
//! - Có hiệu lực từ lúc GHI yêu cầu (chặt hơn hạn trả lời của nghị định): `has_consent` trả `false`, `is_restricted`
//!   trả `true`; event `privacy.processing_restricted` báo module đang xử lý định kỳ dừng lại.
//! - Từ chối (đóng `rejected`) hay huỷ (`cancelled`, tài khoản bị xoá) thì gỡ; event `privacy.processing_resumed`.
//!   Hoàn tất (`completed`) thì giữ, tới khi nhân sự gỡ (`POST /privacy/requests/{id}/lift`, tool
//!   `lift_privacy_restriction`, cần `privacy.requests.manage`): trạng thái `lifted`, ghi ai / lúc nào / vì sao, cùng
//!   event `privacy.processing_resumed`. Lý do gỡ là việc của bên kiểm soát (chủ thể rút yêu cầu, căn cứ hạn chế không
//!   còn — Luật 91/2025/QH15 Điều 4 khoản 1, Điều 10; Nghị định 356/2025/NĐ-CP Điều 5 khoản 2); gọi lại khi đã gỡ trả nguyên yêu cầu.
//! - Không nêu mục đích = mọi mục đích. Người đó ĐỒNG Ý lại một mục đích sau yêu cầu thì gỡ cho mục đích ấy (ý chí
//!   mới nhất thắng); rút đồng ý không gỡ.
//! - So "trước / sau" bằng thời điểm GHI yêu cầu (thời gian trong ID UUIDv7), không bằng `received_at`: nhân sự có thể
//!   ghi một yêu cầu nhận từ trước (`received_at` lùi về quá khứ) — so bằng nó thì yêu cầu ghi sau lần đồng ý lại bị
//!   coi là cũ hơn, event báo dừng mà `has_consent` vẫn `true`. Trạng thái đồng ý cũng ghi bằng giờ máy chủ, nên hai
//!   mốc so được với nhau.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantLatest, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::children::Requires;
use crate::entity::{ConsentState, Purpose, Request};
use crate::events::{self, RestrictionSnapshot};
use crate::permissions::REQUESTS_MANAGE;
use crate::requests::{COMPLETED, IN_PROGRESS, LIFTED, RECEIVED, request_not_found};
use crate::service::{PrivacyService, invalid, staff, text};

/// Loại yêu cầu làm dừng xử lý cho một mục đích (hay mọi mục đích).
pub(crate) const RESTRICTING_KINDS: [&str; 2] = ["restrict", "object"];
/// Trạng thái mà yêu cầu hạn chế / phản đối còn hiệu lực: đang mở, hay đã làm xong.
const RESTRICTING_STATUSES: [&str; 3] = [RECEIVED, IN_PROGRESS, COMPLETED];

/// `request` là yêu cầu hạn chế / phản đối.
pub(crate) fn is_restricting(request: &Request) -> bool {
    RESTRICTING_KINDS.contains(&request.kind.as_str())
}

/// Yêu cầu hạn chế / phản đối còn hiệu lực của `user_id` (mọi mục đích) — vài dòng mỗi người, theo index
/// `(tenant_id, user_id, id)`. Đọc bản vừa commit: quyết định xử lý dữ liệu dựa vào đây.
pub(crate) async fn restrictions(
    read: &TenantLatest<'_>,
    user_id: Uuid,
) -> Result<Vec<Request>, Error> {
    read.find::<Request>().filter(Request::USER_ID.eq(user_id)).filter(restricting()).all().await
}

/// Mọi yêu cầu "dừng xử lý" (hạn chế, phản đối, rút đồng ý) của một người áp cho một mục đích, và lần đồng ý gần nhất của họ: thứ một lần
/// đồng ý agent ghi thay không được vượt qua.
pub(crate) struct Stops {
    requests: Vec<Request>,
    purpose_id: Uuid,
    consented_at: Option<Timestamp>,
}

impl Stops {
    /// Đọc trong `transaction` của lần ghi, TRƯỚC khi ghi câu trả lời mới (khoá luôn dòng trạng thái), sau khi giữ
    /// `consent::answer_key`: không yêu cầu dừng nào chen vào được.
    pub(crate) async fn of(
        transaction: &TenantTx,
        user_id: Uuid,
        purpose: &Purpose,
        requires: Requires,
    ) -> Result<Self, Error> {
        let state = transaction
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(user_id))
            .filter(ConsentState::PURPOSE_ID.eq(purpose.id))
            .for_update()
            .one()
            .await?;
        let requests = transaction
            .find::<Request>()
            .filter(Request::USER_ID.eq(user_id))
            .filter(Request::KIND.is_in(crate::intake::STOP_KINDS.map(str::to_owned)))
            .all()
            .await?;
        let consented_at = state.and_then(|state| crate::consent::consented_at(&state, requires));
        Ok(Stops { requests, purpose_id: purpose.id, consented_at })
    }

    /// Người đó nói "dừng" từ lúc `since` (bên gọi đã trừ biên lệch giờ): yêu cầu ghi từ lúc đó (dù đã bị từ chối hay gỡ: đó vẫn là lời của chính họ, sau lúc
    /// xin), hay yêu cầu rút ghi từ trước mà lúc đó còn đang mở. Đóng nó sau lúc xin không mở đường lại: yêu cầu không nêu mục đích
    /// chỉ rút những đồng ý đang có, nên mục đích chưa từng trả lời không có dòng rút nào trong sổ.
    pub(crate) fn said_since(&self, since: Timestamp) -> bool {
        let open_then = self.requests.iter().any(|request| {
            !is_restricting(request)
                && request.closed_at.is_none_or(|at| at >= since)
                && request.purpose_id.is_none_or(|id| id == self.purpose_id)
        });
        open_then || restricts(&self.requests, self.purpose_id, Some(since))
    }

    /// Yêu cầu hạn chế / phản đối đang chặn mục đích, ghi lúc nào cũng vậy: như `is_restricted`, thêm biên lệch giờ — một lần
    /// đồng ý chỉ gỡ được phản đối khi chắc chắn đến sau nó.
    pub(crate) fn in_force(&self) -> bool {
        let held = |request: &&Request| {
            is_restricting(request) && RESTRICTING_STATUSES.contains(&request.status.as_str())
        };
        let held: Vec<Request> = self.requests.iter().filter(held).cloned().collect();
        let consented_at = self.consented_at.map(|at| at - crate::consent::CLOCK_SKEW);
        restricts(&held, self.purpose_id, consented_at)
    }
}

/// Yêu cầu hạn chế / phản đối còn hiệu lực.
fn restricting() -> Cond<Request> {
    Cond::all()
        .with(Request::KIND.is_in(RESTRICTING_KINDS.map(str::to_owned)))
        .with(Request::STATUS.is_in(RESTRICTING_STATUSES.map(str::to_owned)))
}

/// Như [`restrictions`], cho nhiều chủ thể một câu (`consent_batch.rs`).
pub(crate) async fn restrictions_of(
    read: &TenantLatest<'_>,
    user_ids: impl IntoIterator<Item = Uuid>,
) -> Result<Vec<Request>, Error> {
    read.find::<Request>()
        .filter(Request::USER_ID.is_in(user_ids))
        .filter(restricting())
        .all()
        .await
}

/// Trong `requests` (của [`restrictions`]) có yêu cầu chặn mục đích `purpose_id`: nêu đúng mục đích đó hay không nêu
/// mục đích nào (mọi mục đích), và GHI sau lần đồng ý gần nhất của người đó với mục đích (`consented_at`).
pub(crate) fn restricts(
    requests: &[Request],
    purpose_id: Uuid,
    consented_at: Option<Timestamp>,
) -> bool {
    // ID UUIDv7 chỉ chính xác tới mili giây: so ở đơn vị mili giây, cùng mili giây thì coi như yêu cầu ghi sau (nghiêng
    // về phía hạn chế — an toàn hơn cho chủ thể).
    requests.iter().any(|request| {
        request.purpose_id.is_none_or(|id| id == purpose_id)
            && consented_at.is_none_or(|at| recorded_millis(request) >= at.as_unix_millis())
    })
}

/// Lúc yêu cầu được ghi (mili giây Unix): thời gian trong ID UUIDv7 (sinh lúc ghi). ID không mang thời gian (không xảy
/// ra với ID do module sinh) thì lấy `received_at`.
pub(crate) fn recorded_millis(request: &Request) -> i64 {
    request
        .id
        .get_timestamp()
        .and_then(|stamp| {
            let (seconds, nanos) = stamp.to_unix();
            Some(i64::try_from(seconds).ok()? * 1000 + i64::from(nanos / 1_000_000))
        })
        .unwrap_or_else(|| request.received_at.as_unix_millis())
}

/// Ảnh của yêu cầu cho event: kèm khoá mục đích (module khác hỏi `has_consent` theo khoá).
async fn snapshot(transaction: &TenantTx, request: &Request) -> Result<RestrictionSnapshot, Error> {
    let purpose_key = match request.purpose_id {
        Some(id) => transaction
            .find::<Purpose>()
            .filter(Purpose::ID.eq(id))
            .one()
            .await?
            .map(|purpose| purpose.key),
        None => None,
    };
    Ok(RestrictionSnapshot {
        request_id: request.id,
        user_id: request.user_id,
        kind: request.kind.clone(),
        purpose_id: request.purpose_id,
        purpose_key,
    })
}

/// Ghi `privacy.processing_restricted` cho yêu cầu vừa ghi (cùng transaction), nếu nó là yêu cầu hạn chế / phản đối.
pub(crate) async fn record_restricted(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    actor: Actor,
    request: &Request,
) -> Result<(), Error> {
    if !is_restricting(request) {
        return Ok(());
    }
    let event = events::ProcessingRestricted(snapshot(transaction, request).await?);
    let subject = events::request_subject(request.id);
    outbox.record(transaction, tenant, actor, subject, &event).await
}

/// Ghi `privacy.processing_resumed` khi yêu cầu hạn chế / phản đối đang có hiệu lực (`before`) bị từ chối hay huỷ
/// (`after_status`) — cùng transaction. Không làm gì với yêu cầu loại khác hay khi trạng thái mới vẫn giữ hạn chế.
pub(crate) async fn record_resumed(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    actor: Actor,
    before: &Request,
    after_status: &str,
) -> Result<(), Error> {
    if !is_restricting(before)
        || !RESTRICTING_STATUSES.contains(&before.status.as_str())
        || RESTRICTING_STATUSES.contains(&after_status)
    {
        return Ok(());
    }
    let event = events::ProcessingResumed(snapshot(transaction, before).await?);
    let subject = events::request_subject(before.id);
    outbox.record(transaction, tenant, actor, subject, &event).await
}

impl PrivacyService {
    /// Gỡ yêu cầu hạn chế / phản đối đã hoàn tất `id`, lý do `reason`: trạng thái `lifted`, event
    /// `privacy.processing_resumed`. Cần `privacy.requests.manage` ở nút gốc. Đã gỡ: trả nguyên yêu cầu (gọi lại an
    /// toàn), bất kể `expected` (`If-Match`).
    pub(crate) async fn lift_restriction(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reason: String,
        expected: Option<Timestamp>,
    ) -> Result<Request, Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let mut problems: Vec<FieldError> = Vec::new();
        let reason = text(&mut problems, "reason", &reason, 1, 1000);
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng: hai lệnh gỡ cùng lúc không ghi hai event.
        let before = transaction
            .find::<Request>()
            .filter(Request::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| request_not_found(id))?;
        if !is_restricting(&before) {
            return Err(Error::conflict(
                "privacy.request_not_restricting",
                "Request `{id}` is not a request to restrict or object to processing; only those can be lifted.",
            )
            .with_param("id", id));
        }
        if before.status == LIFTED {
            return Ok(before);
        }
        autoxide_kernel::unstable::version::require(before.updated_at, expected)?;
        // Tài khoản của chủ thể đã bị xoá (dữ liệu tự do của họ đã dọn): không còn gì để tiếp tục xử lý, và không ghi
        // lại lý do tự do sau khi đã dọn.
        if before.subject_deleted_at.is_some() {
            return Err(Error::conflict(
                "privacy.request_subject_deleted",
                "The account of the subject of request `{id}` was deleted; there is no processing to resume.",
            )
            .with_param("id", id));
        }
        if before.status != COMPLETED {
            return Err(Error::conflict(
                "privacy.request_not_completed",
                "Request `{id}` is `{status}`. Only a completed restriction or objection is lifted; close an open one \
                 as `rejected` instead.",
            )
            .with_param("id", id)
            .with_param("status", &before.status));
        }
        let at = Timestamp::now();
        let mut after = before.clone();
        after.status = LIFTED.to_owned();
        after.lifted_at = Some(at);
        after.lifted_by = Some(principal.user_id());
        after.lift_reason = Some(reason);
        after.updated_at = at;
        self.save_request(&transaction, tenant, principal, &before, &after).await?;
        record_resumed(&self.outbox, &transaction, tenant, Actor::from(principal), &before, LIFTED)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }
}
