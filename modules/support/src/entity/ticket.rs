//! Bảng `support_tickets`: một phiếu hỗ trợ.

use autoxide_kernel::db::{Cond, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "support_tickets", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub number: String,
    pub requester_user_id: Option<Uuid>,
    pub requester_email: Option<String>,
    pub requester_phone: Option<String>,
    pub requester_name: String,
    pub locale: Option<String>,
    pub verified_at: Option<Timestamp>,
    pub token_hash: Option<String>,
    pub otp_hash: Option<String>,
    pub otp_expires_at: Option<Timestamp>,
    pub otp_attempts: i32,
    pub category: String,
    pub priority: String,
    pub status: String,
    pub resolution: Option<String>,
    pub subject: String,
    pub channel: String,
    pub assignee_user_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub first_response_due_at: Option<Timestamp>,
    pub resolve_due_at: Option<Timestamp>,
    pub first_responded_at: Option<Timestamp>,
    pub sla_paused_at: Option<Timestamp>,
    pub sla_paused_minutes: i64,
    pub solved_at: Option<Timestamp>,
    pub closed_at: Option<Timestamp>,
    pub breached: bool,
    pub case_id: Option<Uuid>,
    pub dispute_id: Option<Uuid>,
    pub follow_up_of: Option<Uuid>,
    pub escalated_to_platform: bool,
    pub satisfaction: Option<i16>,
    pub satisfaction_note: Option<String>,
    pub auto_reply_paused: bool,
    pub auto_replies_in_row: i32,
    pub last_message_at: Timestamp,
    pub reference: Option<String>,
    pub search_key: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Ghi mọi cột đổi được của phiếu `row` (`id`, `tenant_id`, `number`, `created_at` giữ nguyên), chỉ khi dòng còn
/// khớp `guard` (vd `UPDATED_AT.eq(…)`: kiểm phiên bản trong chính câu `UPDATE`, D-084). Trả số dòng đã ghi (0 / 1).
pub(crate) async fn save(
    transaction: &TenantTx,
    row: &Model,
    guard: Cond<Model>,
) -> Result<u64, Error> {
    transaction
        .update::<Model>()
        .set(Model::ORG_ID, row.org_id)
        .set(Model::REQUESTER_USER_ID, row.requester_user_id)
        .set(Model::REQUESTER_EMAIL, row.requester_email.clone())
        .set(Model::REQUESTER_PHONE, row.requester_phone.clone())
        .set(Model::REQUESTER_NAME, row.requester_name.clone())
        .set(Model::LOCALE, row.locale.clone())
        .set(Model::VERIFIED_AT, row.verified_at)
        .set(Model::TOKEN_HASH, row.token_hash.clone())
        .set(Model::OTP_HASH, row.otp_hash.clone())
        .set(Model::OTP_EXPIRES_AT, row.otp_expires_at)
        .set(Model::OTP_ATTEMPTS, row.otp_attempts)
        .set(Model::CATEGORY, row.category.clone())
        .set(Model::PRIORITY, row.priority.clone())
        .set(Model::STATUS, row.status.clone())
        .set(Model::RESOLUTION, row.resolution.clone())
        .set(Model::SUBJECT, row.subject.clone())
        .set(Model::CHANNEL, row.channel.clone())
        .set(Model::ASSIGNEE_USER_ID, row.assignee_user_id)
        .set(Model::TEAM_ID, row.team_id)
        .set(Model::FIRST_RESPONSE_DUE_AT, row.first_response_due_at)
        .set(Model::RESOLVE_DUE_AT, row.resolve_due_at)
        .set(Model::FIRST_RESPONDED_AT, row.first_responded_at)
        .set(Model::SLA_PAUSED_AT, row.sla_paused_at)
        .set(Model::SLA_PAUSED_MINUTES, row.sla_paused_minutes)
        .set(Model::SOLVED_AT, row.solved_at)
        .set(Model::CLOSED_AT, row.closed_at)
        .set(Model::BREACHED, row.breached)
        .set(Model::CASE_ID, row.case_id)
        .set(Model::DISPUTE_ID, row.dispute_id)
        .set(Model::FOLLOW_UP_OF, row.follow_up_of)
        .set(Model::ESCALATED_TO_PLATFORM, row.escalated_to_platform)
        .set(Model::SATISFACTION, row.satisfaction)
        .set(Model::SATISFACTION_NOTE, row.satisfaction_note.clone())
        .set(Model::AUTO_REPLY_PAUSED, row.auto_reply_paused)
        .set(Model::AUTO_REPLIES_IN_ROW, row.auto_replies_in_row)
        .set(Model::LAST_MESSAGE_AT, row.last_message_at)
        .set(Model::REFERENCE, row.reference.clone())
        .set(Model::SEARCH_KEY, row.search_key.clone())
        .set(Model::UPDATED_AT, row.updated_at)
        .filter(Model::ID.eq(row.id))
        .filter(guard)
        .exec()
        .await
}
