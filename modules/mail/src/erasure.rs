//! Tài khoản bị xoá (`auth.user_deleted`, chỉ mang ID): xoá thư và dòng sổ dội gắn với tài khoản đó (cột `user_id`,
//! bên gửi nêu qua `Mail::to_user`). Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 (quyền xoá dữ liệu của chủ thể); event
//! không mang email, nên không có địa chỉ thô nào nằm lại trong outbox, webhook hay nhật ký kiểm toán.
//!
//! - Nhật ký thư: xoá mọi dòng `user_id` = tài khoản; thư riêng tư đang chờ tới tài khoản đó (`crate::private`) cũng
//!   xoá, job của nó không gửi.
//! - Sổ dội: xoá dòng gắn tài khoản; TRỪ dòng đang chặn vì khiếu nại spam hay chặn tay — đó là lời từ chối nhận thư của
//!   chính chủ địa chỉ, xoá thì thư lại đi tới họ (như lịch dọn theo hạn, `bounces/mod.rs`). Dòng ấy chỉ bỏ liên kết với
//!   tài khoản (`user_id` rỗng) và hết hạn theo luật của sổ dội; xoá hẳn theo yêu cầu qua `DELETE /mail/bounces/{id}`.
//! - Thư không gắn tài khoản (ghi trước khi có cột, hay bên gửi không nêu) không tra được từ ID: hết hạn theo
//!   `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS`.
//!
//! Nhận lại cùng event: không còn dòng nào khớp, không đổi gì. Chạy cả khi module tắt (chế độ nghỉ).

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::deleted_user;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::bounces::Reason;
use crate::bounces::entity::MailBounce;
use crate::messages::entity::MailMessage;
use crate::private::entity::PrivateRecipient;

/// Nghe `auth.user_deleted`, lúc module bật cũng như tắt (chỉ cần database).
pub(crate) struct ForgetUser;

#[autoxide_kernel::async_trait]
impl EventHandler for ForgetUser {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else { return Ok(()) };
        forget(&event.tenant, user_id).await
    }
}

/// Xoá dữ liệu mail của tài khoản `user_id` ở khách `tenant` trong một transaction ngắn (theo index `user_id`).
pub(crate) async fn forget(tenant: &TenantContext, user_id: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    // Thư riêng tư đang chờ tới tài khoản này (cùng ID với dòng nhật ký): xoá trước dòng nhật ký — job chạy sau đó thất
    // bại `mail.recipient_forgotten`, không gửi.
    let waiting: Vec<(Uuid,)> = transaction
        .find::<MailMessage>()
        .filter(MailMessage::USER_ID.eq(Some(user_id)))
        .filter(MailMessage::RECIPIENT.eq(String::new()))
        .select((MailMessage::ID,))
        .all()
        .await?;
    if !waiting.is_empty() {
        transaction
            .delete::<PrivateRecipient>()
            .filter(PrivateRecipient::ID.is_in(waiting.into_iter().map(|(id,)| id)))
            .exec()
            .await?;
    }
    let messages = transaction
        .delete::<MailMessage>()
        .filter(MailMessage::USER_ID.eq(Some(user_id)))
        .exec()
        .await?;
    let bounces = transaction
        .delete::<MailBounce>()
        .filter(MailBounce::USER_ID.eq(Some(user_id)))
        .filter(
            Cond::any()
                .with(MailBounce::SUPPRESSED_AT.is_null())
                .with(MailBounce::SUPPRESSED_REASON.eq(Some(Reason::Bounces.as_str().to_owned()))),
        )
        .exec()
        .await?;
    // Lời từ chối nhận thư còn lại: giữ, bỏ liên kết với tài khoản đã xoá.
    let kept = transaction
        .update::<MailBounce>()
        .set(MailBounce::USER_ID, None)
        .filter(MailBounce::USER_ID.eq(Some(user_id)))
        .exec()
        .await?;
    transaction.commit().await?;
    if messages + bounces + kept > 0 {
        tracing::info!(user_id = %user_id, messages, bounces, kept, "mail data of a deleted user removed");
    }
    Ok(())
}
