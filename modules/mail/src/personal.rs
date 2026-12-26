//! Phần của `mail` trong bản xuất dữ liệu cá nhân (`GET /auth/me/export`, yêu cầu "xem" / "cung cấp" của `privacy`):
//! chủ thể có quyền biết dữ liệu nào về mình đang được xử lý (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 Điều 4 khoản 1).
//!
//! - **Theo tài khoản:** thư bên gửi nêu tài khoản nhận (`Mail::to_user`, cột `user_id`) và dòng sổ dội gắn với tài
//!   khoản đó (thư gần nhất dội / bị khiếu nại thuộc tài khoản) — đúng của người này kể cả sau khi họ đổi email, không
//!   lẫn chủ cũ hay chủ mới của địa chỉ. Index một phần `(tenant_id, user_id, id)`.
//! - **Theo địa chỉ hiện tại** (thư không gắn tài khoản: thư ghi trước khi có cột, thư bên gửi không nêu tài khoản):
//!   hỏi module tài khoản địa chỉ HIỆN TẠI (`autoxide_auth::api::Users`, lấy bằng `later` vì `auth` đăng ký sau `mail`),
//!   tra nhật ký theo mã băm (index `(tenant_id, recipient_hash, id)`) chỉ từ lúc tài khoản được tạo — thư trước đó gửi
//!   tới chủ cũ của địa chỉ; và dòng sổ dội của địa chỉ đó.
//!
//! Thư riêng tư (`crate::private`) không có dòng ở nhật ký chung nên không vào bản xuất: người đọc bản xuất (vd người
//! quản trị xử lý yêu cầu "cung cấp") không được biết thư gửi tới ai, và thư đó đã tới chính người nhận.
//!
//! Đọc theo lô, không cắt. Giới hạn còn lại chỉ với thư không gắn tài khoản: địa chỉ cũ không còn tra được, địa chỉ đổi
//! chủ sau ngày tạo tài khoản thì thư của chủ cũ lẫn vào. Xoá khi tài khoản bị xoá: `erasure.rs`.

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::Later;
use autoxide_kernel::privacy::{PeoplePage, PersonalData};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::bounces::entity::MailBounce;
use crate::messages::MessageLog;
use crate::messages::entity::MailMessage;
use crate::private::entity::PrivateRecipient;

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

/// Mọi dòng nhật ký khớp `condition`, theo thứ tự ID, đọc từng lô [`BATCH`] dòng.
async fn messages_where(
    tenant: &TenantContext,
    condition: impl Fn() -> Cond<MailMessage>,
) -> Result<Vec<MailMessage>, Error> {
    let read = tenant.db().read();
    let mut rows: Vec<MailMessage> = Vec::new();
    loop {
        let mut select = read.find::<MailMessage>().filter(condition());
        if let Some(last) = rows.last() {
            select = select.filter(MailMessage::ID.gt(last.id));
        }
        let batch = select.order_asc(MailMessage::ID).limit(BATCH).all().await?;
        let done = (batch.len() as u64) < BATCH;
        rows.extend(batch);
        if done {
            return Ok(rows);
        }
    }
}

#[autoxide_kernel::async_trait]
impl PersonalData for MailPersonalData {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let user = match self.users.get()? {
            Some(users) => users.find(tenant, user_id).await?,
            None => None,
        };
        // Địa chỉ hiện tại của tài khoản (tài khoản dịch vụ không có email).
        let current =
            user.filter(|user| !user.service_account && !user.email.is_empty()).map(|user| {
                let address = crate::bounces::address_of(&user.email)
                    .unwrap_or_else(|| user.email.trim().to_lowercase());
                (address, user.created_at)
            });
        let mut messages =
            messages_where(tenant, || Cond::all().with(MailMessage::USER_ID.eq(Some(user_id))))
                .await?;
        let mut bounce_condition = Cond::any().with(MailBounce::USER_ID.eq(Some(user_id)));
        if let Some((address, created_at)) = &current {
            let hashes = self.messages.recipient_hashes(tenant, address).await?;
            // Thư không gắn tài khoản tới địa chỉ hiện tại, từ lúc tài khoản có mặt (trước đó: chủ cũ của địa chỉ).
            let unlinked = messages_where(tenant, || {
                Cond::all()
                    .with(MailMessage::USER_ID.is_null())
                    .with(MailMessage::RECIPIENT_HASH.is_in(hashes.clone()))
                    .with(MailMessage::CREATED_AT.gte(*created_at))
            })
            .await?;
            messages.extend(unlinked);
            messages.sort_by_key(|row| row.id);
            bounce_condition = bounce_condition.with(MailBounce::ADDRESS.eq(address.clone()));
        }
        let bounces = tenant
            .db()
            .read()
            .find::<MailBounce>()
            .filter(bounce_condition)
            .order_asc(MailBounce::ID)
            .all()
            .await?;
        if current.is_none() && messages.is_empty() && bounces.is_empty() {
            return Ok(Value::Null);
        }
        Ok(json!({
            "address": current.map(|(address, _)| address),
            // Mỗi địa chỉ một dòng: địa chỉ hiện tại, và địa chỉ (có thể đã đổi) của thư gắn tài khoản bị dội.
            "bounces": bounces.iter().map(|row| json!({
                "address": row.address,
                "hard_count": row.hard_count, "first_at": row.first_at, "last_at": row.last_at,
                "last_code": row.last_code, "suppressed_at": row.suppressed_at,
                "suppressed_reason": row.suppressed_reason, "complaint_count": row.complaint_count,
                "last_complaint_at": row.last_complaint_at, "released_at": row.released_at,
            })).collect::<Vec<_>>(),
            // Không có tiêu đề hay nội dung thư: nhật ký không bao giờ giữ chúng.
            "messages": messages.iter().map(|row| json!({
                "id": row.id,
                "recipient": row.recipient, "copy": row.copy, "template": row.template,
                "status": row.status, "provider_code": row.provider_code, "failure": row.failure,
                "created_at": row.created_at, "sent_at": row.sent_at,
            })).collect::<Vec<_>>(),
        }))
    }

    /// Người mà `erasure::forget` còn dòng gắn với tài khoản để xoá hay gỡ liên kết. Thư không gắn tài khoản không nêu ai.
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        Ok(page.merge([
            page.read(read.find::<MailMessage>(), MailMessage::USER_ID).await?,
            page.read(read.find::<MailBounce>(), MailBounce::USER_ID).await?,
            page.read(read.find::<PrivateRecipient>(), PrivateRecipient::USER_ID).await?,
        ]))
    }
}
