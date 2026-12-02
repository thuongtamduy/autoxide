//! Dữ liệu cá nhân trong lịch hẹn (Luật Bảo vệ dữ liệu cá nhân; rà soát bảo mật 2026-11).
//!
//! - Bản xuất của người dùng có các lịch họ đặt bằng tài khoản (dịch vụ, giờ, trạng thái, tên / số /
//!   email đã khai, tiền cọc).
//! - Tài khoản bị xoá: lịch vẫn giữ (tiền cọc, hoàn tiền là chứng từ), nhưng bỏ tên, số, email, ghi
//!   chú và mối nối tới tài khoản; nhân viên gắn tài khoản đó thôi gắn (tài nguyên vẫn còn cho lịch
//!   của cửa hàng).

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{booking, resource};
use crate::service::now;

/// Phần dữ liệu cá nhân của `bookings`.
pub(crate) struct BookingPrivacy;

#[autoxide_kernel::async_trait]
impl PersonalData for BookingPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let rows = tenant
            .db()
            .read()
            .find::<booking::Model>()
            .filter(booking::Model::CUSTOMER_USER_ID.eq(Some(user_id)))
            .order_asc(booking::Model::ID)
            .all()
            .await?;
        let bookings: Vec<Value> = rows
            .iter()
            .map(|row| {
                json!({
                    "id": row.id,
                    "service_id": row.service_id,
                    "starts_at": row.starts_at,
                    "ends_at": row.ends_at,
                    "status": row.status,
                    "seats": row.seats,
                    "name": row.customer_name,
                    "phone": row.customer_phone,
                    "email": row.customer_email,
                    "note": row.note,
                    "price_minor": row.price_minor,
                    "deposit_minor": row.deposit_minor,
                    "currency": row.currency,
                    "created_at": row.created_at,
                })
            })
            .collect();
        Ok(json!({ "bookings": bookings }))
    }
}

/// Tài khoản bị xoá: xoá thông tin cá nhân khỏi lịch của người đó và gỡ nhân viên khỏi tài khoản,
/// trong khách của event. Nhận lại event không sao: lần sau không còn dòng nào khớp.
#[autoxide_kernel::async_trait]
impl EventHandler for BookingPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else {
            return Ok(());
        };
        let tenant = &event.tenant;
        let transaction = tenant.db().begin_write().await?;
        let now = now();
        let bookings = transaction
            .update::<booking::Model>()
            .set(booking::Model::CUSTOMER_NAME, String::new())
            .set(booking::Model::CUSTOMER_PHONE, None)
            .set(booking::Model::CUSTOMER_EMAIL, None)
            .set(booking::Model::NOTE, String::new())
            .set(booking::Model::CUSTOMER_USER_ID, None)
            .set(booking::Model::UPDATED_AT, now)
            .filter(booking::Model::CUSTOMER_USER_ID.eq(Some(user_id)))
            .exec()
            .await?;
        let staff = transaction
            .update::<resource::Model>()
            .set(resource::Model::USER_ID, None)
            .set(resource::Model::UPDATED_AT, now)
            .filter(resource::Model::USER_ID.eq(Some(user_id)))
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(
            user_id = %user_id,
            bookings,
            staff,
            "booking data of a deleted user removed"
        );
        Ok(())
    }
}
