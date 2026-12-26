//! Chủ thể không còn — tài khoản bị xoá (`auth.user_deleted`) hay chủ thể không tài khoản bị xoá
//! (`POST /privacy/subjects/{id}/erase`): đóng các yêu cầu còn mở của họ, xoá nội dung tự do của mọi yêu cầu của họ. Dòng
//! yêu cầu (loại, mốc thời gian) giữ làm bằng chứng đã xử lý đúng hạn.
//!
//! Tài khoản bị xoá thì mỗi module dọn phần của mình khi event tới nó, không theo thứ tự nào. Yêu cầu nói về CHÍNH dữ liệu đó — xoá, hạn
//! chế, phản đối — vì thế còn mở tới khi mọi module dọn xong; `finishing.rs` đếm phần còn lại rồi mới đóng.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{ConsentState, Request};
use crate::events::{self, RequestSnapshot};
use crate::requests::{CANCELLED, COMPLETED};

/// Câu thay mọi kết quả tự do của người đã xoá tài khoản, cho người đọc; logic dựa vào cột `subject_deleted_at`.
const ACCOUNT_DELETED: &str = "The account was deleted.";
/// Như trên, cho chủ thể không tài khoản bị xoá.
const SUBJECT_ERASED: &str = "The data subject and their data were erased.";

/// Tài khoản `user_id` đã bị xoá (event `event_id`): bỏ trạng thái đồng ý hiện tại và nội dung tự do, đóng yêu cầu của họ ([`close_gone`])
/// trừ những yêu cầu [`waits`]. `outbox`, `jobs`: `None` khi module đang tắt (chế độ "nghỉ" — không có outbox để ghi event, không chạy job):
/// yêu cầu còn chờ thì lần quét hằng ngày làm nốt khi module bật lại.
pub(crate) async fn forget_user(
    outbox: Option<&Outbox>,
    jobs: Option<&JobQueue>,
    tenant: &TenantContext,
    user_id: Uuid,
    event_id: Uuid,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    // Chờ lần trả lời đang ghi của người đó, để dọn cả nó.
    transaction.lock_key(&crate::consent::answer_key(user_id)).await?;
    let gone = Gone {
        actor: Actor::system(),
        resolution: ACCOUNT_DELETED,
        // Event xoá tài khoản (audit log giữ nó): `finishing.rs` đọc lại để biết phải chờ event nào.
        evidence: json!({"account_deleted": {"event_id": event_id}}),
        when_deleted: true,
    };
    let (closed, waiting) = close_gone(&transaction, outbox, tenant, user_id, &gone).await?;
    forget_answers(&transaction, user_id).await?;
    if waiting > 0
        && let Some(jobs) = jobs
    {
        crate::finishing::finish_later(jobs, &transaction, tenant, user_id, Some(event_id)).await?;
    }
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, closed, waiting, "privacy data of a deleted user handled");
    Ok(())
}

/// Yêu cầu loại `kind` chờ mọi module dọn xong rồi mới đóng: đóng sớm là nói "đã xoá", hay cho xử lý tiếp, trong khi dữ liệu còn đó.
fn waits(kind: &str) -> bool {
    kind == "delete" || crate::restrictions::RESTRICTING_KINDS.contains(&kind)
}

/// Bỏ trạng thái đồng ý của `user_id`, đặt hạn cho phần kèm trong sổ. Gọi lại không đổi gì thêm.
async fn forget_answers(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction.delete::<ConsentState>().filter(ConsentState::USER_ID.eq(user_id)).exec().await?;
    crate::consent_proof::limit(transaction, user_id).await
}

/// Nhân sự đã xoá một chủ thể không tài khoản, và các module khác đã xoá phần của mình (`None`: không hỏi module nào).
pub(crate) struct ErasedBy<'a> {
    pub user_id: Uuid,
    pub modules: Option<&'a [&'static str]>,
}

/// Chủ thể không tài khoản `subject_id` bị nhân sự `by` xoá: đóng yêu cầu của họ trong transaction của lệnh xoá.
pub(crate) async fn erase_subject_requests(
    transaction: &TenantTx,
    outbox: &Outbox,
    tenant: &TenantContext,
    actor: Actor,
    subject_id: Uuid,
    by: ErasedBy<'_>,
) -> Result<usize, Error> {
    let gone = Gone {
        actor,
        resolution: SUBJECT_ERASED,
        evidence: json!({"subject_erased": {"by": by.user_id, "modules": by.modules}}),
        when_deleted: false,
    };
    let (closed, _) = close_gone(transaction, Some(outbox), tenant, subject_id, &gone).await?;
    Ok(closed)
}

/// Cách đóng yêu cầu của một chủ thể không còn.
struct Gone {
    actor: Actor,
    /// Câu kết quả thay mọi kết quả tự do.
    resolution: &'static str,
    /// Bằng chứng ghi vào yêu cầu xoá còn mở.
    evidence: Value,
    /// Các module khác chưa dọn: yêu cầu [`waits`] còn mở.
    when_deleted: bool,
}

/// Đóng yêu cầu còn mở của `user_id` (yêu cầu xoá `completed` kèm bằng chứng, còn lại `cancelled`), xoá nội dung tự
/// do (chi tiết, lý do gia hạn, kết quả, lý do gỡ hạn chế, tên người gửi thay) của MỌI yêu cầu của họ, ghi
/// `subject_deleted_at` (giữ lần đầu khi event tới lại). Trả số yêu cầu đã đóng, và số còn chờ ([`Gone::when_deleted`]).
async fn close_gone(
    transaction: &TenantTx,
    outbox: Option<&Outbox>,
    tenant: &TenantContext,
    user_id: Uuid,
    gone: &Gone,
) -> Result<(usize, usize), Error> {
    let open = transaction
        .find::<Request>()
        .filter(Request::USER_ID.eq(user_id))
        .filter(Request::CLOSED_AT.is_null())
        .order_asc(Request::ID)
        .for_update()
        .all()
        .await?;
    let at = Timestamp::now();
    transaction
        .update::<Request>()
        .set(Request::DETAILS, String::new())
        .set(Request::EXTENSION_REASON, None::<String>)
        .set(Request::RESOLUTION, Some(gone.resolution.to_owned()))
        .set(Request::LIFT_REASON, None::<String>)
        .set(Request::GUARDIAN_NAME, None::<String>)
        .set(Request::CONTACT_EMAIL, None::<String>)
        .set(Request::CONTACT_LOCALE, None::<String>)
        .set(Request::CONTACT_CONFIRM_BY, None::<autoxide_kernel::time::Timestamp>)
        .set(Request::CONTACT_CONFIRMED_AT, None::<autoxide_kernel::time::Timestamp>)
        .set(Request::CONTACT_CONFIRMED_BY, None::<Uuid>)
        .set(Request::CONTACT_CONFIRM_REASON, None::<String>)
        .set(Request::CONTACT_COUNTED_AT, None::<autoxide_kernel::time::Timestamp>)
        // Nội dung đổi thì phiên bản (`ETag`) đổi, cả với yêu cầu đã đóng từ trước.
        .set(Request::UPDATED_AT, at)
        .filter(Request::USER_ID.eq(user_id))
        .exec()
        .await?;
    transaction
        .update::<Request>()
        .set(Request::SUBJECT_DELETED_AT, Some(at))
        .filter(Request::USER_ID.eq(user_id))
        .filter(Request::SUBJECT_DELETED_AT.is_null())
        .exec()
        .await?;
    let mut waiting = 0;
    for before in &open {
        if gone.when_deleted && waits(&before.kind) {
            wait(transaction, outbox, tenant, before, gone, at).await?;
            waiting += 1;
            continue;
        }
        // Yêu cầu xoá: đã thực hiện qua đúng đường xoá. Yêu cầu khác: không còn đối tượng — huỷ, không ghi là đã làm.
        let delete = before.kind == "delete";
        let closing = Closing {
            actor: gone.actor,
            status: if delete { COMPLETED } else { CANCELLED },
            resolution: gone.resolution,
            evidence: delete.then_some(&gone.evidence),
        };
        close(transaction, outbox, tenant, before, &closing).await?;
    }
    Ok((open.len() - waiting, waiting))
}

/// Yêu cầu `before` còn mở tới khi mọi module nhận xong event xoá nêu trong bằng chứng.
async fn wait(
    transaction: &TenantTx,
    outbox: Option<&Outbox>,
    tenant: &TenantContext,
    before: &Request,
    gone: &Gone,
    at: Timestamp,
) -> Result<(), Error> {
    let mut after = without_contact(before);
    after.resolution = None;
    after.evidence = Some(gone.evidence.to_string());
    after.updated_at = at;
    save(transaction, outbox, tenant, gone.actor, before, &after).await
}

/// Cách đóng một yêu cầu của chủ thể không còn.
pub(crate) struct Closing<'a> {
    pub actor: Actor,
    pub status: &'static str,
    pub resolution: &'static str,
    pub evidence: Option<&'a Value>,
}

/// Đóng yêu cầu `before` (dòng đã khoá, nội dung tự do đã xoá).
pub(crate) async fn close(
    transaction: &TenantTx,
    outbox: Option<&Outbox>,
    tenant: &TenantContext,
    before: &Request,
    closing: &Closing<'_>,
) -> Result<(), Error> {
    let at = Timestamp::now();
    let mut after = without_contact(before);
    after.status = closing.status.to_owned();
    after.resolution = Some(closing.resolution.to_owned());
    if let Some(evidence) = closing.evidence {
        after.evidence = Some(evidence.to_string());
    }
    after.closed_at = Some(at);
    after.responded_at = after.responded_at.or(Some(at));
    after.remind_at = None;
    after.updated_at = at;
    save(transaction, outbox, tenant, closing.actor, before, &after).await?;
    if let Some(outbox) = outbox {
        let status = after.status.as_str();
        crate::restrictions::record_resumed(
            outbox,
            transaction,
            tenant,
            closing.actor,
            before,
            status,
        )
        .await?;
    }
    Ok(())
}

/// `request` như dòng [`close_gone`] vừa ghi: địa chỉ và việc xác nhận nó đã xoá (event không được nói địa chỉ còn giữ).
fn without_contact(request: &Request) -> Request {
    Request {
        contact_email: None,
        contact_locale: None,
        contact_confirm_by: None,
        contact_confirmed_at: None,
        contact_confirmed_by: None,
        contact_confirm_reason: None,
        contact_counted_at: None,
        ..request.clone()
    }
}

async fn save(
    transaction: &TenantTx,
    outbox: Option<&Outbox>,
    tenant: &TenantContext,
    actor: Actor,
    before: &Request,
    after: &Request,
) -> Result<(), Error> {
    transaction
        .update::<Request>()
        .set(Request::STATUS, after.status.clone())
        .set(Request::RESOLUTION, after.resolution.clone())
        .set(Request::CLOSED_AT, after.closed_at)
        .set(Request::RESPONDED_AT, after.responded_at)
        .set(Request::REMIND_AT, after.remind_at)
        .set(Request::UPDATED_AT, after.updated_at)
        .set(Request::EVIDENCE, after.evidence.clone())
        .filter(Request::ID.eq(before.id))
        .exec()
        .await?;
    if let Some(outbox) = outbox {
        let change = Change::updated(RequestSnapshot::from(before), RequestSnapshot::from(after));
        let subject = events::request_subject(before.id);
        outbox.record(transaction, tenant, actor, subject, &events::RequestUpdated(change)).await?;
    }
    Ok(())
}
