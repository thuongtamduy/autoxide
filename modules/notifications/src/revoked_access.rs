//! Nghe `auth.access_revoked` (hợp đồng `autoxide_kernel::unstable::accounts`): tài khoản bị khoá hết cửa vào vì có
//! thể người lạ đã giữ nó (`locked_out`: chủ hộp thư nhận tài khoản tự đăng ký, báo "không phải tôi", SCIM đổi email;
//! `recovered`: lấy lại qua mail đặt lại mật khẩu) thì kênh đẩy người đó đã gắn — đăng ký web push của trình duyệt, token
//! thiết bị di động — không còn đáng tin: xoá, chủ tài khoản gắn lại sau khi đăng nhập.
//!
//! Riêng `locked_out` còn đặt lại tuỳ chọn nhận (bật / tắt theo loại, nhóm) và cài đặt gửi (giờ yên lặng, gom tin) về
//! mặc định: người đăng ký trước chủ hộp thư có thể đã tắt thông báo hay dồn mail vào bản tổng hợp, chủ thật không
//! đặt những lựa chọn đó. `recovered` giữ lựa chọn (chủ tài khoản đã dùng nó trước, lựa chọn có thể là của họ). Hộp
//! thư giữ nguyên. Nhận lại cùng event thì xoá lần nữa: không đổi gì.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::{DeliverySetting, DeviceToken, Preference, PushSubscription};

/// Lý do của `auth.access_revoked` khiến kênh đẩy bị gỡ.
const UNTRUSTED: [&str; 2] = ["locked_out", "recovered"];

/// Lý do khiến tuỳ chọn nhận và cài đặt gửi bị đặt lại: tài khoản do người khác đăng ký trước chủ hộp thư.
const CLAIMED: &str = "locked_out";

pub(crate) struct AccessRevokedListener;

#[autoxide_kernel::async_trait]
impl EventHandler for AccessRevokedListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = autoxide_kernel::unstable::accounts::revoked_user(event) else {
            return Ok(());
        };
        let reason = event
            .payload
            .get("after")
            .and_then(|after| after.get("reason"))
            .and_then(|reason| reason.as_str());
        let Some(reason) = reason.filter(|reason| UNTRUSTED.contains(reason)) else {
            return Ok(());
        };
        forget_untrusted(&event.tenant, user, reason == CLAIMED).await
    }
}

/// Xoá mọi đăng ký web push và token thiết bị của `user` (và tuỳ chọn, cài đặt gửi khi `reset_choices`) trong một
/// transaction.
async fn forget_untrusted(
    tenant: &TenantContext,
    user: Uuid,
    reset_choices: bool,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    let subscriptions = transaction
        .delete::<PushSubscription>()
        .filter(PushSubscription::USER_ID.eq(user))
        .exec()
        .await?;
    let devices =
        transaction.delete::<DeviceToken>().filter(DeviceToken::USER_ID.eq(user)).exec().await?;
    let (preferences, settings) = if reset_choices {
        let preferences =
            transaction.delete::<Preference>().filter(Preference::USER_ID.eq(user)).exec().await?;
        let settings = transaction
            .delete::<DeliverySetting>()
            .filter(DeliverySetting::USER_ID.eq(user))
            .exec()
            .await?;
        (preferences, settings)
    } else {
        (0, 0)
    };
    transaction.commit().await?;
    if subscriptions + devices + preferences + settings > 0 {
        tracing::info!(user_id = %user, subscriptions, devices, preferences, settings, "untrusted notification choices removed after access was revoked");
    }
    Ok(())
}
