//! Bảng `bookings_bookings`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "bookings_bookings", scope = tenant)]
pub struct Model {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub service_id: Uuid,
    pub resource_id: Uuid,
    pub session_id: Option<Uuid>,
    pub seats: i32,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub status: String,
    pub customer_user_id: Option<Uuid>,
    pub customer_name: String,
    pub customer_phone: Option<String>,
    pub customer_email: Option<String>,
    pub note: String,
    pub locale: Option<String>,
    pub price_minor: i64,
    pub currency: String,
    pub deposit_minor: i64,
    pub deposit_status: String,
    pub refund_minor: i64,
    pub payment_id: Option<Uuid>,
    pub hold_expires_at: Option<Timestamp>,
    pub reminded_24h_at: Option<Timestamp>,
    pub reminded_2h_at: Option<Timestamp>,
    pub cancelled_at: Option<Timestamp>,
    pub cancel_reason: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Ghi mọi cột đổi được của lịch `row` (`id`, `tenant_id`, `created_at` giữ nguyên), chỉ khi dòng còn khớp `guard`
/// (vd trạng thái chưa đổi: kiểm trong chính câu `UPDATE`). `None`: không dòng nào khớp.
pub(crate) async fn save(
    transaction: &autoxide_kernel::db::TenantTx,
    row: &Model,
    guard: autoxide_kernel::db::Cond<Model>,
) -> Result<Option<Model>, autoxide_kernel::error::Error> {
    let saved = transaction
        .update::<Model>()
        .set(Model::ORG_ID, row.org_id)
        .set(Model::SERVICE_ID, row.service_id)
        .set(Model::RESOURCE_ID, row.resource_id)
        .set(Model::SESSION_ID, row.session_id)
        .set(Model::SEATS, row.seats)
        .set(Model::STARTS_AT, row.starts_at)
        .set(Model::ENDS_AT, row.ends_at)
        .set(Model::STATUS, row.status.clone())
        .set(Model::CUSTOMER_USER_ID, row.customer_user_id)
        .set(Model::CUSTOMER_NAME, row.customer_name.clone())
        .set(Model::CUSTOMER_PHONE, row.customer_phone.clone())
        .set(Model::CUSTOMER_EMAIL, row.customer_email.clone())
        .set(Model::NOTE, row.note.clone())
        .set(Model::LOCALE, row.locale.clone())
        .set(Model::PRICE_MINOR, row.price_minor)
        .set(Model::CURRENCY, row.currency.clone())
        .set(Model::DEPOSIT_MINOR, row.deposit_minor)
        .set(Model::DEPOSIT_STATUS, row.deposit_status.clone())
        .set(Model::REFUND_MINOR, row.refund_minor)
        .set(Model::PAYMENT_ID, row.payment_id)
        .set(Model::HOLD_EXPIRES_AT, row.hold_expires_at)
        .set(Model::REMINDED_24H_AT, row.reminded_24h_at)
        .set(Model::REMINDED_2H_AT, row.reminded_2h_at)
        .set(Model::CANCELLED_AT, row.cancelled_at)
        .set(Model::CANCEL_REASON, row.cancel_reason.clone())
        .set(Model::CREATED_BY, row.created_by)
        .set(Model::UPDATED_AT, row.updated_at)
        .filter(Model::ID.eq(row.id))
        .filter(guard)
        .returning()
        .await?;
    Ok(saved.into_iter().next())
}
