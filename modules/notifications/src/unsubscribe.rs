//! Huỷ nhận một chạm (RFC 8058) cho email của loại tin tắt được: thư mang `List-Unsubscribe: <https://…>` và
//! `List-Unsubscribe-Post: List-Unsubscribe=One-Click`; hộp thư (Gmail, Apple Mail…) hiện nút "Huỷ đăng ký" và gửi
//! `POST` tới link đó. Endpoint công khai đọc token, tắt email của đúng loại tin đó cho đúng người nhận (tuỳ chọn
//! `kind:<khoá>` / `email`, như người đó tự tắt ở `PUT /me/preferences`).
//!
//! Token: `link_token` của kernel (khách không mặc định có tiền tố `t<ID khách>.`) + phần thô hex =
//! `<ID người dùng 32 hex><8 hex đầu SHA-256 của khoá loại tin><32 hex HMAC-SHA256>`. HMAC ký bằng khoá riêng của khách
//! (`SecretKey::derive_for`), nên token của khách này mang sang khách khác không mở được. Không hạn dùng: thư cũ vẫn huỷ
//! được (RFC 8058 khuyên link dùng được lâu); token chỉ làm được đúng một việc — tắt một loại email của một người —
//! và gọi lại không đổi gì thêm. Chỉ `POST`: trình quét link (GET) không huỷ thay người nhận (RFC 8058 §4).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{NoContent, Path, Routes, State, endpoint};
use autoxide_kernel::response::Problem;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::Mail;
use autoxide_kernel::unstable::provider::{constant_time_eq, hex, hmac_sha256};
use autoxide_kernel::unstable::tenancy::{OptionalTenant, link_token};
use uuid::Uuid;

use crate::api::{Category, Channel, NotificationKind};
use crate::me::PreferenceChange;
use crate::service::NotificationsService;

/// Mục đích của khoá ký token huỷ nhận.
const PURPOSE: &str = "notifications.unsubscribe";

/// Độ dài phần thô của token: ID người dùng (32 hex) + băm khoá loại tin (8 hex) + chữ ký (32 hex).
const RAW_LEN: usize = 32 + 8 + 32;

/// 8 hex đầu SHA-256 của khoá loại tin: token ngắn (vừa 200 ký tự của link token cả khi có tiền tố khách) mà vẫn chỉ
/// đúng một loại; loại thật tìm lại trong các loại đã khai, chữ ký ký cả khoá đầy đủ.
fn kind_hash(key: &str) -> String {
    use sha2::Digest as _;
    hex(&sha2::Sha256::digest(key.as_bytes())).chars().take(8).collect()
}

fn message(user: Uuid, key: &str) -> Vec<u8> {
    format!("unsubscribe|{user}|kind:{key}|email").into_bytes()
}

fn signature(secret: &[u8; 32], user: Uuid, key: &str) -> String {
    hex(&hmac_sha256(secret, &message(user, key))).chars().take(32).collect()
}

/// Loại tin có link huỷ nhận: loại tắt được (giao dịch). Tin bảo mật không tắt được thì không có link.
pub(crate) fn has_unsubscribe(kind: &NotificationKind) -> bool {
    kind.category == Category::Transactional
}

impl NotificationsService {
    /// Thêm header huỷ nhận một chạm vào email loại `kind` gửi tới tài khoản `user`. Không có link (máy chủ chưa đặt
    /// `AUTOXIDE_HTTP_PUBLIC_URL`, không có khoá bí mật, loại tin bảo mật, tin tới địa chỉ thô) thì giữ nguyên thư.
    pub(crate) async fn with_unsubscribe(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        user: Option<Uuid>,
        mail: Mail,
    ) -> Result<Mail, Error> {
        // Không có module tài khoản: endpoint không có ai để tắt, nên không hứa link.
        let (Some(user), Some(base), Some(secret), Some(_)) =
            (user, self.links.server_url(), self.secret.as_ref(), self.users.as_ref())
        else {
            return Ok(mail);
        };
        // RFC 8058: link một chạm phải là `https` (hộp thư bỏ qua link khác); máy phát triển chạy `http://` thì không gắn.
        if !has_unsubscribe(kind) || !base.starts_with("https://") {
            return Ok(mail);
        }
        let key = kind.key();
        let signing = secret.derive_for(tenant.id(), PURPOSE).await?;
        let raw = format!("{}{}{}", user.simple(), kind_hash(key), signature(&signing, user, key));
        let token = link_token(tenant, &raw);
        let url = format!("{base}/api/v1/notifications/public/unsubscribe/{token}");
        Ok(mail
            .header("List-Unsubscribe", format!("<{url}>"))
            .header("List-Unsubscribe-Post", "List-Unsubscribe=One-Click"))
    }

    /// Tắt email của loại tin trong token cho người trong token. Token sai, khách không tìm được hay loại tin không
    /// còn khai: `notifications.unsubscribe_invalid` (như nhau, không lộ điều gì đúng).
    pub(crate) async fn unsubscribe(
        &self,
        request: Option<&TenantContext>,
        token: &str,
    ) -> Result<(), Error> {
        let reason = &crate::cross_tenant::UNSUBSCRIBE;
        let Some((tenant, raw)) = self.directory.resolve_link_token(reason, request, token).await?
        else {
            return Err(invalid());
        };
        let secret = self.secret.as_ref().ok_or_else(invalid)?;
        if raw.len() != RAW_LEN || !raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let (user, rest) = raw.split_at(32);
        let (hash, tag) = rest.split_at(8);
        let user = Uuid::try_parse(user).map_err(|_| invalid())?;
        let tag = tag.to_ascii_lowercase();
        let keys = secret.verification_keys_for(tenant.id(), PURPOSE).await?;
        // Loại tin: trong các loại tắt được đã khai, loại có băm khớp VÀ chữ ký khớp với một khoá (khoá cũ còn nhận sau
        // khi đổi khoá gốc).
        let kind = self.kinds.all().into_iter().filter(has_unsubscribe).find(|kind| {
            kind_hash(kind.key()) == hash.to_ascii_lowercase()
                && keys.iter().any(|key| {
                    constant_time_eq(signature(key, user, kind.key()).as_bytes(), tag.as_bytes())
                })
        });
        let Some(kind) = kind else {
            return Err(invalid());
        };
        // Tài khoản đã xoá (dữ liệu cá nhân đã xoá theo yêu cầu): không ghi lại tuỳ chọn gắn ID của họ; trả như thành
        // công (không lộ tài khoản còn hay không). Máy chủ không có module tài khoản thì không có ai để tắt.
        let Some(users) = &self.users else {
            return Ok(());
        };
        if users.find(&tenant, user).await?.is_none() {
            return Ok(());
        }
        // Khách lấy từ token: không qua chốt "khách chỉ đọc" của kernel lúc lấy khách của request.
        autoxide_kernel::unstable::tenancy::ensure_writable_from_token(&tenant, &self.entitlements)
            .await?;
        let change = PreferenceChange {
            target: format!("kind:{}", kind.key()),
            channel: Channel::Email.as_str().to_owned(),
            enabled: false,
        };
        self.store_preferences(&tenant, user, Actor::system(), &[change]).await?;
        tracing::info!(user_id = %user, kind = kind.key(), "notification email turned off from the mail");
        Ok(())
    }
}

fn invalid() -> Error {
    Error::bad_request(
        "notifications.unsubscribe_invalid",
        "This unsubscribe link is not valid. Turn notification emails off in your notification settings instead.",
    )
}

pub(crate) fn routes(service: Arc<NotificationsService>) -> Routes {
    routes![unsubscribe].with_state(service)
}

/// Turn off one kind of notification email from the mail itself.
///
/// The one-click unsubscribe of RFC 8058: notification emails of a kind people may turn off carry
/// `List-Unsubscribe: <…/public/unsubscribe/{token}>` and `List-Unsubscribe-Post: List-Unsubscribe=One-Click`, and the
/// mailbox POSTs here (body `List-Unsubscribe=One-Click`, ignored). It turns email off for that kind and that
/// recipient, like `PUT /me/preferences` with `kind:<key>` / `email` / `false`; calling again changes nothing. Needs
/// no sign-in and no tenant header: the token names its tenant and is signed with that tenant's key. Only POST: a link
/// scanner that GETs the address unsubscribes nobody.
#[endpoint(
    post,
    path = "/public/unsubscribe/{token}",
    public,
    operation_id = "unsubscribe_from_email",
    params(("token" = String, Path, description = "The token from the mail's `List-Unsubscribe` header.")),
    responses(
        (status = 204, description = "That kind of email is turned off for the recipient."),
        (status = 400, description = "The token is wrong, or names a tenant or a kind that no longer exists; code `notifications.unsubscribe_invalid`.", body = Problem),
        (status = 403, description = "The tenant is read-only; code `tenant_read_only`.", body = Problem),
    )
)]
async fn unsubscribe(
    State(service): State<Arc<NotificationsService>>,
    OptionalTenant(tenant): OptionalTenant,
    Path(token): Path<String>,
) -> Result<NoContent, Error> {
    service.unsubscribe(tenant.as_ref(), &token).await?;
    Ok(NoContent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_vua_do_dai_va_chu_ky_theo_loai() {
        let key = [7u8; 32];
        let user = Uuid::from_u128(42);
        let raw = format!(
            "{}{}{}",
            user.simple(),
            kind_hash("shop.shipped"),
            signature(&key, user, "shop.shipped")
        );
        assert_eq!(raw.len(), RAW_LEN);
        assert!(!raw.contains('.'));
        // Tiền tố khách (`t` + 32 hex + `.`) + phần thô vừa giới hạn 200 ký tự của link token.
        assert!(1 + 32 + 1 + raw.len() <= 200);
        assert_ne!(signature(&key, user, "shop.shipped"), signature(&key, user, "shop.paid"));
        assert_ne!(
            signature(&key, user, "shop.shipped"),
            signature(&[8u8; 32], user, "shop.shipped")
        );
    }
}
