//! Dữ liệu cá nhân trong phiếu (Luật 91/2025/QH15): bản xuất cho người dùng, và ẩn danh hoá khi
//! tài khoản bị xoá — giữ phiếu (số, loại, trạng thái, mốc thời gian) cho thống kê, bỏ người hỏi và
//! nội dung người đó viết. Nhận lại event cũng không sao: lần sau không còn gì để đổi.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{message, ticket};
use crate::service::SupportService;

#[autoxide_kernel::async_trait]
impl PersonalData for SupportService {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for SupportService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        forget(event).await
    }
}

/// Phần dữ liệu cá nhân của `support` khi module đang tắt (chế độ nghỉ, bước 70 P9): cùng hàm với
/// lúc bật; chỉ cần database của khách, không cần service.
pub(crate) struct DormantPrivacy;

#[autoxide_kernel::async_trait]
impl PersonalData for DormantPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for DormantPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        forget(event).await
    }
}

/// Dữ liệu của người `user_id` cho bản xuất dữ liệu cá nhân.
async fn export(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let read = tenant.db().read();
    let tickets = read
        .find::<ticket::Model>()
        .filter(ticket::Model::REQUESTER_USER_ID.eq(Some(user_id)))
        .order_asc(ticket::Model::ID)
        .all()
        .await?;
    let mut out = Vec::new();
    for ticket in tickets {
        let messages = read
            .find::<message::Model>()
            .filter(message::Model::TICKET_ID.eq(ticket.id))
            .filter(message::Model::AUTHOR_USER_ID.eq(Some(user_id)))
            .order_asc(message::Model::ID)
            .all()
            .await?;
        out.push(json!({
            "id": ticket.id,
            "number": ticket.number,
            "subject": ticket.subject,
            "status": ticket.status,
            "created_at": ticket.created_at,
            "messages": messages.iter().map(|message| json!({
                "body": message.body,
                "created_at": message.created_at,
            })).collect::<Vec<_>>(),
        }));
    }
    Ok(Value::Array(out))
}

/// Tài khoản bị xoá (xem đầu file).
async fn forget(event: &Delivered) -> Result<(), Error> {
    let Some(user_id) = deleted_user(event) else {
        return Ok(());
    };
    let tenant = &event.tenant;
    let transaction = tenant.db().begin_write().await?;
    let tickets = transaction
        .find::<ticket::Model>()
        .filter(ticket::Model::REQUESTER_USER_ID.eq(Some(user_id)))
        .all()
        .await?;
    let ids: Vec<Uuid> = tickets.iter().map(|ticket| ticket.id).collect();
    if !ids.is_empty() {
        // Tin của người mua trong các phiếu đó: bỏ nội dung, giữ dòng (đếm, thời gian).
        transaction
            .update::<message::Model>()
            .set(message::Model::BODY, String::new())
            .set(message::Model::MEDIA_IDS, "[]".to_owned())
            .set(message::Model::AUTHOR_USER_ID, None)
            .filter(message::Model::TICKET_ID.is_in(ids.clone()))
            .filter(message::Model::AUTHOR_KIND.eq("customer".to_owned()))
            .exec()
            .await?;
        transaction
            .update::<ticket::Model>()
            .set(ticket::Model::REQUESTER_USER_ID, None)
            .set(ticket::Model::REQUESTER_EMAIL, None)
            .set(ticket::Model::REQUESTER_PHONE, None)
            .set(ticket::Model::REQUESTER_NAME, String::new())
            .set(ticket::Model::TOKEN_HASH, None)
            .set(ticket::Model::SATISFACTION_NOTE, None)
            .filter(ticket::Model::ID.is_in(ids))
            .exec()
            .await?;
    }
    transaction.commit().await?;
    tracing::info!(user_id = %user_id, tickets = tickets.len(), "support tickets of a deleted user anonymized");
    Ok(())
}
