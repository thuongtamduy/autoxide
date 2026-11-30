//! Dữ liệu cá nhân của đăng ký báo có hàng lại (Luật Bảo vệ dữ liệu cá nhân; rà soát bảo mật
//! 2026-11): bản xuất của người dùng có các đăng ký gắn tài khoản của họ; tài khoản bị xoá thì xoá
//! các đăng ký đó (đăng ký chỉ phục vụ việc báo tin, không phải chứng từ cần giữ).
//!
//! Đăng ký của khách vãng lai (email / số điện thoại, không tài khoản) không gắn với người dùng nào:
//! họ dừng bằng link trong tin.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::restock_alert;

/// Phần dữ liệu cá nhân của báo có hàng lại.
pub(crate) struct AlertPrivacy;

#[autoxide_kernel::async_trait]
impl PersonalData for AlertPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let rows = tenant
            .db()
            .read()
            .find::<restock_alert::Model>()
            .filter(restock_alert::Model::USER_ID.eq(Some(user_id)))
            .order_asc(restock_alert::Model::ID)
            .all()
            .await?;
        let alerts: Vec<Value> = rows
            .iter()
            .map(|row| {
                json!({
                    "variant_id": row.variant_id,
                    "store_id": (!row.store_key.is_nil()).then_some(row.store_key),
                    "status": row.status,
                    "created_at": row.created_at,
                    "confirmed_at": row.confirmed_at,
                    "sent_count": row.sent_count,
                })
            })
            .collect();
        Ok(json!({ "restock_alerts": alerts }))
    }
}

/// Tài khoản bị xoá: xoá các đăng ký gắn tài khoản đó, trong khách của event. Nhận lại event
/// không sao: lần sau không còn gì để xoá.
#[autoxide_kernel::async_trait]
impl EventHandler for AlertPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else {
            return Ok(());
        };
        let tenant = &event.tenant;
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction
            .delete::<restock_alert::Model>()
            .filter(restock_alert::Model::USER_ID.eq(Some(user_id)))
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, alerts = deleted, "restock alerts of a deleted user removed");
        Ok(())
    }
}
