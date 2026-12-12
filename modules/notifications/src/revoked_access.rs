//! Nghe `auth.access_revoked` (hợp đồng `autoxide_kernel::unstable::accounts`): tài khoản bị khoá hết cửa vào vì có
//! thể người lạ đã giữ nó (`locked_out`: chủ hộp thư nhận tài khoản tự đăng ký, báo "không phải tôi", SCIM đổi email;
//! `recovered`: lấy lại qua mail đặt lại mật khẩu) thì kênh đẩy người đó đã gắn — đăng ký web push của trình duyệt, token
//! thiết bị di động — không còn đáng tin: xoá, chủ tài khoản gắn lại sau khi đăng nhập. Hộp thư, tuỳ chọn giữ nguyên.
//! Nhận lại cùng event thì xoá lần nữa: không đổi gì.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::{DeviceToken, PushSubscription};

/// Lý do của `auth.access_revoked` khiến kênh đẩy bị gỡ.
const UNTRUSTED: [&str; 2] = ["locked_out", "recovered"];

pub(crate) struct AccessRevokedListener;

#[autoxide_kernel::async_trait]
impl EventHandler for AccessRevokedListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = autoxide_kernel::unstable::accounts::revoked_user(event) else {
            return Ok(());
        };
        let reason = event.payload.get("after").and_then(|after| after.get("reason"));
        if !reason
            .and_then(|reason| reason.as_str())
            .is_some_and(|reason| UNTRUSTED.contains(&reason))
        {
            return Ok(());
        }
        forget_push_channels(&event.tenant, user).await
    }
}

/// Xoá mọi đăng ký web push và token thiết bị của `user` trong một transaction.
async fn forget_push_channels(tenant: &TenantContext, user: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    let subscriptions = transaction
        .delete::<PushSubscription>()
        .filter(PushSubscription::USER_ID.eq(user))
        .exec()
        .await?;
    let devices =
        transaction.delete::<DeviceToken>().filter(DeviceToken::USER_ID.eq(user)).exec().await?;
    transaction.commit().await?;
    if subscriptions + devices > 0 {
        tracing::info!(user_id = %user, subscriptions, devices, "push channels removed after access was revoked");
    }
    Ok(())
}
