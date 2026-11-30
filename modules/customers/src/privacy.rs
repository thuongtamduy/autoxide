//! Dữ liệu cá nhân trong hồ sơ khách (Luật 91/2025/QH15, NĐ 356/2025 — cần đối chiếu văn bản gốc):
//! bản xuất cho chính người mua, và xoá trường cá nhân khi tài khoản bị xoá — giữ con số tổng hợp
//! (tổng chi, số đơn) và lịch sử đơn không mang tên / số cho báo cáo và sổ cái. Nhận lại event cũng
//! không sao: lần sau không còn gì để đổi.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{
    cart_reminder, group_member, order_fact, profile, recent_view, wishlist_alert_batch,
    wishlist_alert_queue, wishlist_alert_setting, wishlist_item,
};

#[autoxide_kernel::async_trait]
impl PersonalData for CustomerPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let db = tenant.db();
        let read = db.read();
        let Some(row) = read
            .find::<profile::Model>()
            .filter(profile::Model::USER_ID.eq(Some(user_id)))
            .one()
            .await?
        else {
            return Ok(Value::Null);
        };
        let orders = read
            .find::<order_fact::Model>()
            .filter(order_fact::Model::PROFILE_ID.eq(row.id))
            .order_asc(order_fact::Model::PLACED_AT)
            .all()
            .await?;
        let groups = read
            .find::<group_member::Model>()
            .filter(group_member::Model::PROFILE_ID.eq(row.id))
            .all()
            .await?;
        let wishlist = read
            .find::<wishlist_item::Model>()
            .filter(wishlist_item::Model::PROFILE_ID.eq(row.id))
            .all()
            .await?;
        let views = read
            .find::<recent_view::Model>()
            .filter(recent_view::Model::PROFILE_ID.eq(row.id))
            .all()
            .await?;
        // Khoá chính (tenant_id, profile_id): handle đã lọc theo khách.
        let alerts = read
            .find::<wishlist_alert_setting::Model>()
            .filter(wishlist_alert_setting::Model::PROFILE_ID.eq(row.id))
            .one()
            .await?;
        Ok(json!({
            "wishlist_alerts": alerts.map(|alerts| json!({
                "back_in_stock": alerts.back_in_stock, "price_drop": alerts.price_drop,
                "updated_at": alerts.updated_at,
            })),
            "wishlist": wishlist.iter().map(|item| json!({
                "product_id": item.product_id, "variant_id": item.variant_id, "added_at": item.added_at,
            })).collect::<Vec<_>>(),
            "recently_viewed": views.iter().map(|view| json!({
                "product_id": view.product_id, "viewed_at": view.viewed_at,
            })).collect::<Vec<_>>(),
            "profile": {
                "id": row.id,
                "full_name": row.full_name,
                "phone": row.phone,
                "email": row.email,
                "birthday": row.birthday,
                "gender": row.gender,
                "tier": row.tier_code,
                "orders_count": row.orders_count,
                "total_spent_minor": row.total_spent_minor,
                "currency": row.currency,
                "custom_fields": serde_json::from_str::<Value>(&row.custom_fields).unwrap_or(Value::Null),
                "created_at": row.created_at,
            },
            "orders": orders.iter().map(|order| json!({
                "order_id": order.order_id,
                "number": order.number,
                "status": order.status,
                "net_minor": order.net_minor,
                "refunded_minor": order.refunded_minor,
                "currency": order.currency,
                "placed_at": order.placed_at,
            })).collect::<Vec<_>>(),
            "groups": groups.iter().map(|member| member.group_id).collect::<Vec<_>>(),
        }))
    }
}

/// Bản xuất và bên nghe `privacy::USER_DELETED`: chỉ cần database của khách, nên dùng được cả khi module
/// đang tắt (chế độ "nghỉ", bước 70 P9).
pub(crate) struct CustomerPrivacy;

#[autoxide_kernel::async_trait]
impl EventHandler for CustomerPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else {
            return Ok(());
        };
        let tenant = &event.tenant;
        let transaction = tenant.db().begin_write().await?;
        if let Some(row) = transaction
            .find::<profile::Model>()
            .filter(profile::Model::USER_ID.eq(Some(user_id)))
            .one()
            .await?
        {
            // Yêu thích, vừa xem, nhắc giỏ đang chờ là dữ liệu hành vi của người đó: xoá.
            transaction
                .delete::<wishlist_item::Model>()
                .filter(wishlist_item::Model::PROFILE_ID.eq(row.id))
                .exec()
                .await?;
            transaction
                .delete::<recent_view::Model>()
                .filter(recent_view::Model::PROFILE_ID.eq(row.id))
                .exec()
                .await?;
            transaction
                .delete::<cart_reminder::Model>()
                .filter(cart_reminder::Model::PROFILE_ID.eq(row.id))
                .exec()
                .await?;
            // Báo yêu thích: cài đặt, hàng đợi, lô đã gửi (gắn với tài khoản).
            transaction
                .delete::<wishlist_alert_setting::Model>()
                .filter(wishlist_alert_setting::Model::PROFILE_ID.eq(row.id))
                .exec()
                .await?;
            transaction
                .delete::<wishlist_alert_queue::Model>()
                .filter(wishlist_alert_queue::Model::PROFILE_ID.eq(row.id))
                .exec()
                .await?;
            transaction
                .delete::<wishlist_alert_batch::Model>()
                .filter(wishlist_alert_batch::Model::PROFILE_ID.eq(row.id))
                .exec()
                .await?;
        }
        // Bỏ mọi trường nhận diện; hồ sơ còn lại là một dòng ẩn danh (tổng chi, số đơn).
        transaction
            .update::<profile::Model>()
            .set(profile::Model::USER_ID, None)
            .set(profile::Model::PHONE_KEY, None)
            .set(profile::Model::PHONE, None)
            .set(profile::Model::EMAIL, None)
            .set(profile::Model::EMAIL_LOWER, None)
            .set(profile::Model::FULL_NAME, None)
            .set(profile::Model::FULL_NAME_SEARCH, None)
            .set(profile::Model::BIRTHDAY, None)
            .set(profile::Model::GENDER, None)
            .set(profile::Model::BIRTHDAY_MD, None)
            .set(profile::Model::CUSTOM_FIELDS, "{}".to_owned())
            .set(profile::Model::UPDATED_AT, crate::service::now())
            .filter(profile::Model::USER_ID.eq(Some(user_id)))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(())
    }
}
