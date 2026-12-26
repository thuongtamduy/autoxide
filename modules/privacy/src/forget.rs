//! Chủ thể không còn — tài khoản bị xoá (`auth.user_deleted`) hay chủ thể không tài khoản bị xoá
//! (`POST /privacy/subjects/{id}/erase`): đóng các yêu cầu còn mở của họ, xoá nội dung tự do của mọi yêu cầu của họ. Dòng
//! yêu cầu (loại, mốc thời gian) giữ làm bằng chứng đã xử lý đúng hạn.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{ConsentState, Request};
use crate::events::{self, RequestSnapshot};
use crate::requests::{CANCELLED, COMPLETED};

/// Câu kết quả của mọi yêu cầu của người đã xoá tài khoản (thay kết quả tự do bị xoá), cho người đọc; logic dựa vào cột
/// `subject_deleted_at`.
const ACCOUNT_DELETED: &str = "The account and its data were deleted.";
/// Như trên, cho chủ thể không tài khoản bị xoá.
const SUBJECT_ERASED: &str = "The data subject and their data were erased.";

/// Tài khoản `user_id` đã bị xoá (event `event_id`; `None`: `settle.rs` thấy tài khoản không còn): đóng yêu cầu của họ ([`close_gone`]), bỏ trạng thái đồng ý hiện
/// tại. `outbox`: `None` khi module đang tắt (chế độ "nghỉ" — không có outbox để ghi event, dữ liệu vẫn được xử lý
/// như khi bật).
pub(crate) async fn forget_user(
    outbox: Option<&Outbox>,
    tenant: &TenantContext,
    user_id: Uuid,
    event_id: Option<Uuid>,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    // Chờ lần trả lời đang ghi của người đó, để dọn cả nó.
    transaction.lock_key(&crate::consent::answer_key(user_id)).await?;
    let gone = Gone {
        actor: Actor::system(),
        resolution: ACCOUNT_DELETED,
        // Bằng chứng: event xoá tài khoản (audit log giữ nó) đã đóng yêu cầu xoá.
        evidence: account_deleted(event_id),
    };
    let closed = close_gone(&transaction, outbox, tenant, user_id, &gone).await?;
    if event_id.is_some() {
        name_event(&transaction, outbox, tenant, user_id, &gone).await?;
    }
    forget_answers(&transaction, user_id).await?;
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, closed, "privacy data of a deleted user handled");
    Ok(())
}

/// `settle.rs` thấy tài khoản mất trước khi event xoá tới: bằng chứng nó ghi chưa có ID event, điền vào đây (`gone.evidence`).
async fn name_event(
    transaction: &TenantTx,
    outbox: Option<&Outbox>,
    tenant: &TenantContext,
    user_id: Uuid,
    gone: &Gone,
) -> Result<(), Error> {
    let unnamed = transaction
        .find::<Request>()
        .filter(Request::USER_ID.eq(user_id))
        .filter(Request::EVIDENCE.eq(Some(account_deleted(None).to_string())))
        .order_asc(Request::ID)
        .for_update()
        .all()
        .await?;
    for before in &unnamed {
        let mut after = before.clone();
        after.evidence = Some(gone.evidence.to_string());
        after.updated_at = Timestamp::now();
        transaction
            .update::<Request>()
            .set(Request::EVIDENCE, after.evidence.clone())
            .set(Request::UPDATED_AT, after.updated_at)
            .filter(Request::ID.eq(before.id))
            .exec()
            .await?;
        if let Some(outbox) = outbox {
            let change =
                Change::updated(RequestSnapshot::from(before), RequestSnapshot::from(&after));
            let subject = events::request_subject(before.id);
            let event = events::RequestUpdated(change);
            outbox.record(transaction, tenant, gone.actor, subject, &event).await?;
        }
    }
    Ok(())
}

fn account_deleted(event_id: Option<Uuid>) -> Value {
    json!({"account_deleted": {"event_id": event_id}})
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
    };
    close_gone(transaction, Some(outbox), tenant, subject_id, &gone).await
}

/// Cách đóng yêu cầu của một chủ thể không còn.
struct Gone {
    actor: Actor,
    /// Câu kết quả thay mọi kết quả tự do.
    resolution: &'static str,
    /// Bằng chứng ghi vào yêu cầu xoá còn mở.
    evidence: Value,
}

/// Đóng yêu cầu còn mở của `user_id` (yêu cầu xoá `completed` kèm bằng chứng, còn lại `cancelled`), xoá nội dung tự
/// do (chi tiết, lý do gia hạn, kết quả, lý do gỡ hạn chế, tên người gửi thay) của MỌI yêu cầu của họ, ghi
/// `subject_deleted_at` (giữ lần đầu khi event tới lại). Trả số yêu cầu đã đóng.
async fn close_gone(
    transaction: &TenantTx,
    outbox: Option<&Outbox>,
    tenant: &TenantContext,
    user_id: Uuid,
    gone: &Gone,
) -> Result<usize, Error> {
    let open = transaction
        .find::<Request>()
        .filter(Request::USER_ID.eq(user_id))
        .filter(Request::CLOSED_AT.is_null())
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
    for before in &open {
        let mut after = before.clone();
        // Yêu cầu xoá: đã thực hiện qua đúng đường xoá. Yêu cầu khác: không còn đối tượng — huỷ, không ghi là đã làm.
        let delete = before.kind == "delete";
        after.status = if delete { COMPLETED } else { CANCELLED }.to_owned();
        after.resolution = Some(gone.resolution.to_owned());
        if delete {
            after.evidence = Some(gone.evidence.to_string());
        }
        after.closed_at = Some(at);
        after.responded_at = after.responded_at.or(Some(at));
        // Như dòng vừa ghi: địa chỉ và việc xác nhận nó đã xoá (event không được nói địa chỉ còn giữ).
        after.contact_email = None;
        after.contact_locale = None;
        after.contact_confirm_by = None;
        after.contact_confirmed_at = None;
        after.contact_confirmed_by = None;
        after.contact_confirm_reason = None;
        after.contact_counted_at = None;
        after.remind_at = None;
        after.updated_at = at;
        transaction
            .update::<Request>()
            .set(Request::STATUS, after.status.clone())
            .set(Request::RESOLUTION, after.resolution.clone())
            .set(Request::CLOSED_AT, after.closed_at)
            .set(Request::RESPONDED_AT, after.responded_at)
            .set(Request::REMIND_AT, None::<Timestamp>)
            .set(Request::UPDATED_AT, at)
            .set(Request::EVIDENCE, after.evidence.clone())
            .filter(Request::ID.eq(before.id))
            .exec()
            .await?;
        if let Some(outbox) = outbox {
            let change =
                Change::updated(RequestSnapshot::from(before), RequestSnapshot::from(&after));
            let subject = events::request_subject(before.id);
            outbox
                .record(transaction, tenant, gone.actor, subject, &events::RequestUpdated(change))
                .await?;
            let status = after.status.as_str();
            crate::restrictions::record_resumed(
                outbox,
                transaction,
                tenant,
                gone.actor,
                before,
                status,
            )
            .await?;
        }
    }
    Ok(open.len())
}
