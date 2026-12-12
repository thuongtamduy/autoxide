//! Phần của `mail` trong bản xuất dữ liệu cá nhân (`GET /auth/me/export`, yêu cầu "xem" / "cung cấp" của `privacy`):
//! chủ thể có quyền biết dữ liệu nào về mình đang được xử lý (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 Điều 4 khoản 1).
//!
//! Mail không giữ ID người dùng — chỉ địa chỉ (sổ dội: địa chỉ rõ; nhật ký thư: địa chỉ che bớt và mã băm theo khách).
//! Nên phần này hỏi module tài khoản địa chỉ HIỆN TẠI của người đó (`autoxide_auth::api::Users`, lấy bằng `later` vì
//! `auth` đăng ký sau `mail`), rồi tra sổ dội theo địa chỉ và nhật ký thư theo mã băm (index
//! `(tenant_id, recipient_hash, id)`), đọc theo lô, không cắt.
//!
//! Nhật ký thư chỉ lấy thư từ lúc tài khoản được tạo: thư trước đó gửi tới chủ cũ của địa chỉ (người khác từng dùng nó)
//! không phải dữ liệu của người này.
//!
//! Giới hạn: địa chỉ cũ (trước khi người đó đổi email) không còn tra được; tài khoản ĐÃ CÓ đổi sang một địa chỉ người
//! khác từng dùng thì thư của chủ cũ sau ngày tạo tài khoản vẫn lẫn vào (`auth::api` không cho biết từ lúc nào địa chỉ
//! thuộc tài khoản); dòng sổ dội là trạng thái của địa chỉ, xuất nguyên. Chương trình không có module tài khoản, hay
//! tài khoản dịch vụ (không có email), thì phần này rỗng. Xoá khi tài khoản bị xoá: chưa làm — event `auth.user_deleted`
//! chỉ mang ID và tới sau khi tài khoản (cùng địa chỉ) đã mất; dữ liệu tự hết hạn theo `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS`
//! / `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS`, hay xoá theo địa chỉ qua `DELETE /api/v1/mail/bounces/{id}`.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::Later;
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::bounces::entity::MailBounce;
use crate::messages::MessageLog;
use crate::messages::entity::MailMessage;

/// Số dòng nhật ký thư đọc mỗi lô (test: nhỏ, để test đi qua nhiều lô).
const BATCH: u64 = if cfg!(test) { 3 } else { 1000 };

/// Nơi lấy module tài khoản: lúc bật thì `later` (auth đăng ký sau mail); lúc tắt (chế độ nghỉ) thì bản `auth` đang
/// bật đã công bố, hay không có.
pub(crate) enum UsersSource {
    Later(Later<dyn autoxide_auth::api::Users>),
    Fixed(Option<Arc<dyn autoxide_auth::api::Users>>),
}

impl UsersSource {
    fn get(&self) -> Result<Option<Arc<dyn autoxide_auth::api::Users>>, Error> {
        match self {
            UsersSource::Later(later) => later.get(),
            UsersSource::Fixed(users) => Ok(users.clone()),
        }
    }
}

pub(crate) struct MailPersonalData {
    pub users: UsersSource,
    pub messages: Arc<MessageLog>,
}

#[autoxide_kernel::async_trait]
impl PersonalData for MailPersonalData {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let Some(users) = self.users.get()? else { return Ok(Value::Null) };
        let Some(user) = users.find(tenant, user_id).await? else { return Ok(Value::Null) };
        if user.service_account || user.email.is_empty() {
            return Ok(Value::Null);
        }
        let address = crate::bounces::address_of(&user.email)
            .unwrap_or_else(|| user.email.trim().to_lowercase());
        let read = tenant.db().read();
        let bounce =
            read.find::<MailBounce>().filter(MailBounce::ADDRESS.eq(address.clone())).one().await?;
        let hash = self.messages.recipient_hash(tenant, &address).await?;
        let mut messages: Vec<MailMessage> = Vec::new();
        loop {
            // Thư trước khi tài khoản có mặt gửi tới chủ cũ của địa chỉ (địa chỉ đổi chủ), không phải người này.
            let mut select = read
                .find::<MailMessage>()
                .filter(MailMessage::RECIPIENT_HASH.eq(hash.clone()))
                .filter(MailMessage::CREATED_AT.gte(user.created_at));
            if let Some(last) = messages.last() {
                select = select.filter(MailMessage::ID.gt(last.id));
            }
            let batch = select.order_asc(MailMessage::ID).limit(BATCH).all().await?;
            let done = (batch.len() as u64) < BATCH;
            messages.extend(batch);
            if done {
                break;
            }
        }
        Ok(json!({
            "address": address,
            "bounce": bounce.map(|row| json!({
                "hard_count": row.hard_count, "first_at": row.first_at, "last_at": row.last_at,
                "last_code": row.last_code, "suppressed_at": row.suppressed_at,
                "suppressed_reason": row.suppressed_reason, "complaint_count": row.complaint_count,
                "last_complaint_at": row.last_complaint_at, "released_at": row.released_at,
            })),
            // Không có tiêu đề hay nội dung thư: nhật ký không bao giờ giữ chúng.
            "messages": messages.iter().map(|row| json!({
                "id": row.id, "recipient": row.recipient, "copy": row.copy, "template": row.template,
                "status": row.status, "provider_code": row.provider_code, "failure": row.failure,
                "created_at": row.created_at, "sent_at": row.sent_at,
            })).collect::<Vec<_>>(),
        }))
    }
}
