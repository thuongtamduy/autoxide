//! Thư cảnh báo bảo mật tới chủ tài khoản khi một cửa vào tài khoản đổi: bật / tắt xác thực hai bước, thay mã dự
//! phòng, dùng một mã dự phòng, thêm passkey, tạo API key, liên kết đăng nhập ngoài (OIDC), refresh token bị dùng lại hay
//! token của phiên đã kết thúc bị gửi lại, refresh token của client OAuth bị dùng lại (kể cả sau khi đã thu hồi), duyệt
//! client OAuth / MCP, khoá mã MFA vì sai nhiều, khoá đăng nhập vì sai mật khẩu nhiều, tạo token SCIM (tới người tạo),
//! đăng nhập từ quốc gia chưa từng thấy.
//!
//! Vì sao: kẻ chiếm được một phiên có thể âm thầm tự mở cửa riêng (passkey, API key, liên kết OIDC) hay gỡ MFA; thư báo
//! cho chủ biết để kịp đổi mật khẩu. Đổi mật khẩu đã có thư của `notifications`, đổi email có thư tới địa chỉ cũ
//! (`email_report.rs`).
//!
//! Cách làm: `auth` nghe chính event của mình (`StartContext::subscribe`). Event ghi trong CÙNG transaction với thay
//! đổi, nên thao tác rollback thì không có thư, và thư gửi SAU commit, ngoài transaction ghi. Gửi lỗi thì bộ phát event
//! thử lại sau — thao tác chính đã xong, không bị chặn. Event giao lại: `dedupe_key` theo ID event — `mail` bỏ thư thứ
//! hai cùng khoá. Refresh token dùng lại, token của phiên đã kết thúc, refresh token OAuth dùng lại: mỗi loại tối đa một
//! thư mỗi người mỗi giờ tính từ thư gần nhất (bảng `auth_throttle`), để kẻ phát lại token nhiều lần không làm ngập hộp
//! thư.
//!
//! Thư không bao giờ mang secret: không token, không mã, không API key (cả phần đầu `prefix`); tên người dùng tự đặt
//! (passkey, API key) viết trên một dòng, cắt ngắn, không còn dạng link (xem `clip`).

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, Event, EventHandler, Subscription};
use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::{MailTemplate, Mailer};
use autoxide_kernel::unstable::throttle::Throttle;
use serde_json::Value;
use uuid::Uuid;

use crate::events;
use crate::session::entity::RefreshTokenRow;
use crate::user::UserService;

// Câu cuối chung của mọi thư: "nếu không phải bạn thì làm gì". `macro_rules!` vì `concat!` chỉ nhận chữ viết sẵn.
macro_rules! not_you {
    () => {
        "\n\nIf this was you, there is nothing to do.\n\nIf it was NOT you, someone may know your password or hold \
         one of your sessions. Sign in now and change your password (this ends every other session), then check \
         your two-step sign-in, passkeys, API keys and linked sign-ins. If you cannot sign in, reset your password \
         by email or ask an administrator of your organization."
    };
}

// Câu "từ đâu" của thư không biết thiết bị: event không mang IP hay thiết bị (core không lưu IP).
macro_rules! sessions_hint {
    () => {
        " To see where your account is signed in, open the list of your sessions (`GET \
         /api/v1/auth/me/sessions`)."
    };
}

const MFA_ENABLED: MailTemplate = MailTemplate::new(
    "auth.mail.security_mfa_enabled",
    "Two-step sign-in was turned on",
    concat!(
        "Two-step sign-in (an authenticator app code) was turned on for your account {email} at {at} UTC.",
        sessions_hint!(),
        not_you!()
    ),
);

const MFA_DISABLED: MailTemplate = MailTemplate::new(
    "auth.mail.security_mfa_disabled",
    "Two-step sign-in was turned off",
    concat!(
        "Two-step sign-in was turned off for your account {email} at {at} UTC. Its recovery codes no longer \
         work.",
        sessions_hint!(),
        not_you!()
    ),
);

const MFA_DISABLED_BY_ADMIN: MailTemplate = MailTemplate::new(
    "auth.mail.security_mfa_disabled_by_admin",
    "An administrator turned off two-step sign-in",
    concat!(
        "An administrator of your organization turned off two-step sign-in for your account {email} at {at} UTC. \
         Its recovery codes no longer work. Turn two-step sign-in on again when you can.",
        not_you!()
    ),
);

const RECOVERY_CODES: MailTemplate = MailTemplate::new(
    "auth.mail.security_recovery_codes",
    "New recovery codes were made",
    concat!(
        "New recovery codes for two-step sign-in were made for your account {email} at {at} UTC. The old codes \
         no longer work.",
        sessions_hint!(),
        not_you!()
    ),
);

const PASSKEY_ADDED: MailTemplate = MailTemplate::new(
    "auth.mail.security_passkey_added",
    "A passkey was added to your account",
    concat!(
        "A passkey named \"{name}\" was added to your account {email} at {at} UTC. It can sign in to the account \
         without the password.",
        sessions_hint!(),
        not_you!()
    ),
);

const PHONE_VERIFIED: MailTemplate = MailTemplate::new(
    "auth.mail.security_phone_verified",
    "The phone number of your account changed",
    concat!(
        "The verified phone number of your account {email} became {phone} at {at} UTC. Text messages (SMS) for your \
         account go to that number from now on.",
        sessions_hint!(),
        not_you!()
    ),
);

const PHONE_REMOVED: MailTemplate = MailTemplate::new(
    "auth.mail.security_phone_removed",
    "The phone number of your account was removed",
    concat!(
        "The phone number {phone} was removed from your account {email} at {at} UTC. No text message (SMS) goes to \
         your account any more.",
        sessions_hint!(),
        not_you!()
    ),
);

const API_KEY_CREATED: MailTemplate = MailTemplate::new(
    "auth.mail.security_api_key_created",
    "An API key was created for your account",
    concat!(
        "An API key named \"{name}\" was created for your account {email} at {at} UTC. It acts for you until \
         {expires} UTC, or until it is revoked; a key that waits for approval works only once approved.",
        sessions_hint!(),
        not_you!()
    ),
);

const SERVICE_API_KEY_CREATED: MailTemplate = MailTemplate::new(
    "auth.mail.security_service_api_key_created",
    "You created an API key for a service account",
    concat!(
        "Your account {email} created an API key named \"{name}\" for the service account \"{account}\" at {at} \
         UTC. It acts for that service account until {expires} UTC, or until it is revoked; a key that waits \
         for approval works only once approved.",
        sessions_hint!(),
        not_you!()
    ),
);

const IDENTITY_LINKED: MailTemplate = MailTemplate::new(
    "auth.mail.security_identity_linked",
    "A sign-in with {provider} was linked to your account",
    concat!(
        "A sign-in with {provider} was linked to your account {email} at {at} UTC. Whoever holds that {provider} \
         account can now sign in to yours.",
        sessions_hint!(),
        not_you!()
    ),
);

const REFRESH_TOKEN_REUSED: MailTemplate = MailTemplate::new(
    "auth.mail.security_refresh_token_reused",
    "A session of your account was ended for safety",
    concat!(
        "At {at} UTC a sign-in token of your account {email} was used a second time. This can mean that the token \
         was stolen, or that an app refreshed the same session twice. The session was ended for safety, so that \
         device must sign in again.\n\nCountry where the session was opened: {country}.",
        not_you!()
    ),
);

const REVOKED_TOKEN_USED: MailTemplate = MailTemplate::new(
    "auth.mail.security_revoked_token_used",
    "An ended session of your account tried to continue",
    concat!(
        "At {at} UTC a device tried to continue a session of your account {email} that had already been ended \
         (from your list of sessions, by a password change or by an administrator). It was refused. If you ended \
         sessions or changed your password recently, this is most likely one of your own devices that had not yet \
         noticed.\n\nCountry where the session was opened: {country}.",
        not_you!()
    ),
);

const OAUTH_REFRESH_TOKEN_REUSED: MailTemplate = MailTemplate::new(
    "auth.mail.security_oauth_refresh_token_reused",
    "An app's access to your account was revoked for safety",
    concat!(
        "At {at} UTC the app \"{client}\", which you allowed to act for your account {email}, sent a sign-in \
         token that had already been used. This can mean that the token was stolen, or that the app \
         refreshed its access twice at once. Its access was revoked for safety: the app must ask for your approval \
         again before it can act for you. Approve it again only if you started the connection yourself. To see the \
         apps you allowed, open the list of your app approvals (`GET /api/v1/auth/me/oauth-grants`).\n\nWeb \
         address the app identifies itself with: {host}.",
        not_you!()
    ),
);

const OAUTH_REVOKED_TOKEN_REUSED: MailTemplate = MailTemplate::new(
    "auth.mail.security_oauth_revoked_token_reused",
    "An app whose access was revoked tried to use your account again",
    concat!(
        "At {at} UTC a sign-in token of the app \"{client}\", whose access to your account {email} had already \
         been revoked, was sent again. That token had already been used before the access was revoked, so it may \
         have been stolen. It was refused: the app cannot act for you. Approve the app again only if you start the \
         connection yourself. To see the apps you allowed, open the list of your app approvals (`GET \
         /api/v1/auth/me/oauth-grants`).\n\nWeb address the app identifies itself with: {host}.",
        not_you!()
    ),
);

const RECOVERY_CODE_USED: MailTemplate = MailTemplate::new(
    "auth.mail.security_recovery_code_used",
    "A recovery code was used",
    concat!(
        "A recovery code was used in place of a two-step sign-in code for your account {email} at {at} UTC. \
         Each code works once. Unused recovery codes left: {remaining}. If you lost your authenticator app, or few \
         codes are left, make new recovery codes (or set up two-step sign-in again).",
        sessions_hint!(),
        not_you!()
    ),
);

const OAUTH_GRANTED: MailTemplate = MailTemplate::new(
    "auth.mail.security_oauth_granted",
    "An app can now act for your account",
    concat!(
        "At {at} UTC your account {email} allowed the app \"{client}\" to act for you for {days} days. It can use \
         your permissions without your password until then, or until you revoke it in the list of your app \
         approvals (`GET /api/v1/auth/me/oauth-grants`).",
        not_you!()
    ),
);

const MFA_LOCKED: MailTemplate = MailTemplate::new(
    "auth.mail.security_mfa_locked",
    "Too many wrong two-step sign-in codes",
    concat!(
        "At {at} UTC too many wrong two-step sign-in codes were entered for your account {email}, so codes are not \
         checked until {until} UTC. Whoever typed them got past the password step, or holds one of your sessions.",
        sessions_hint!(),
        not_you!()
    ),
);

const LOGIN_THROTTLED: MailTemplate = MailTemplate::new(
    "auth.mail.security_login_throttled",
    "Sign-in to your account was paused after wrong passwords",
    concat!(
        "At {at} UTC too many wrong passwords were tried for your account {email}, so password sign-in was paused \
         for {minutes} minutes (from that network, or from every network you have not used before). Someone may be \
         guessing your password. A long password that you use nowhere else, and two-step sign-in, keep it safe.",
        not_you!()
    ),
);

const SCIM_TOKEN_CREATED: MailTemplate = MailTemplate::new(
    "auth.mail.security_scim_token_created",
    "You created a SCIM token",
    concat!(
        "At {at} UTC your account {email} created a SCIM token named \"{name}\". An identity provider holding it can \
         create, change and disable accounts of your organization with your permissions, until it is revoked.",
        sessions_hint!(),
        not_you!()
    ),
);

const NEW_COUNTRY: MailTemplate = MailTemplate::new(
    "auth.mail.security_new_country",
    "New sign-in to your account from {country}",
    concat!(
        "At {at} UTC your account {email} signed in from a country it was not signed in from before: {country}. \
         If you are travelling or use a VPN, this is expected.",
        sessions_hint!(),
        not_you!()
    ),
);

const VIEW_AS_STARTED: MailTemplate = MailTemplate::new(
    "auth.mail.security_view_as_started",
    "Someone is viewing your account",
    concat!(
        "At {at} UTC {viewer} started viewing your account {email} read-only, until {until} UTC at the latest. They \
         see what you see, and cannot change anything or act for you. Viewing session: {session} (an administrator \
         can list every request made in it).",
        not_you!()
    ),
);

const VIEW_AS_BY_SUPPORT: MailTemplate = MailTemplate::new(
    "auth.mail.security_view_as_by_support",
    "Support is viewing your account",
    concat!(
        "At {at} UTC platform support staff started viewing your account {email} read-only, until {until} UTC at the \
         latest. They see what you see, and cannot change anything or act for you. Viewing session: {session} \
         (an administrator can list every request made in it).",
        not_you!()
    ),
);

/// Event mà thư này nghe.
const LISTENED: [&str; 18] = [
    <events::MfaEnabled as Event>::NAME,
    <events::MfaDisabled as Event>::NAME,
    <events::RecoveryCodesReplaced as Event>::NAME,
    <events::PasskeyAdded as Event>::NAME,
    <events::ApiKeyCreated as Event>::NAME,
    <events::IdentityLinked as Event>::NAME,
    <events::RefreshTokenReused as Event>::NAME,
    <events::RevokedRefreshTokenUsed as Event>::NAME,
    <events::RecoveryCodeUsed as Event>::NAME,
    <events::OauthRefreshTokenReused as Event>::NAME,
    <events::OauthGranted as Event>::NAME,
    <events::MfaLocked as Event>::NAME,
    <events::LoginThrottled as Event>::NAME,
    <events::ScimTokenCreated as Event>::NAME,
    <events::NewCountrySignIn as Event>::NAME,
    <events::ViewAsStarted as Event>::NAME,
    <events::PhoneVerified as Event>::NAME,
    <events::PhoneRemoved as Event>::NAME,
];

/// Độ dài tối đa của tên do người dùng đặt (passkey, API key, tài khoản dịch vụ) trong thư.
const NAME_MAX: usize = 60;

/// Bên gửi thư cảnh báo bảo mật.
pub(crate) struct SecurityMail {
    pub users: Arc<UserService>,
    pub mailer: Arc<dyn Mailer>,
    pub translations: Translations,
    /// Cài đặt theo nút (`organizations`, nếu có): ngôn ngữ của khách cho người chưa chọn ngôn ngữ.
    pub orgs: Option<Arc<dyn autoxide_organizations::api::OrgDirectory>>,
}

/// Mỗi event ở [`LISTENED`] một subscription, cùng một bên xử lý.
pub(crate) fn subscriptions(mail: SecurityMail) -> Vec<Subscription> {
    let handler = Arc::new(mail);
    LISTENED.iter().map(|name| Subscription::new(name, handler.clone())).collect()
}

#[autoxide_kernel::async_trait]
impl EventHandler for SecurityMail {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(alert) = self.alert(event).await? else {
            return Ok(());
        };
        self.send(&event.tenant, event, alert).await
    }
}

/// Một thư cần gửi: tới ai, theo mẫu nào, điền gì, khoá chống trùng nào.
struct Alert {
    user_id: Uuid,
    template: MailTemplate,
    params: Vec<(&'static str, String)>,
    dedupe: String,
    /// Khoá giới hạn "tối đa một thư mỗi [`ALERT_EVERY`] kể từ thư gần nhất" (cảnh báo có thể bị kẻ gian kích hoạt lặp
    /// lại); `None`: không giới hạn.
    limit: Option<String>,
}

/// Cảnh báo có giới hạn: tối đa một thư mỗi loại mỗi người trong khoảng này, tính từ thư gần nhất.
const ALERT_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

impl SecurityMail {
    /// Thư cho `event`; `None`: event này không cần thư (liên kết lúc tự đăng ký, payload lạ).
    async fn alert(&self, event: &Delivered) -> Result<Option<Alert>, Error> {
        let payload = &event.payload;
        let default_dedupe = format!("auth.security:{}", event.id);
        let mut params = Vec::new();
        let mut limit = None;
        let (user_id, template, dedupe) = match event.name.as_str() {
            name if name == <events::MfaEnabled as Event>::NAME => {
                (subject_user(event), MFA_ENABLED, default_dedupe)
            }
            name if name == <events::MfaDisabled as Event>::NAME => {
                // Gỡ trong lúc khoá mọi cửa vào (chủ hộp thư nhận tài khoản chưa xác minh, SCIM nhận / đổi địa chỉ):
                // chủ không tự tắt và mật khẩu cũng đã bị gỡ; thư "đã tắt MFA" ở đây sai ngữ cảnh.
                if payload["after"]["locked_out"].as_bool() == Some(true) {
                    return Ok(None);
                }
                let by_admin = payload["after"]["by_administrator"].as_bool().unwrap_or(false);
                let template = if by_admin { MFA_DISABLED_BY_ADMIN } else { MFA_DISABLED };
                (subject_user(event), template, default_dedupe)
            }
            name if name == <events::RecoveryCodesReplaced as Event>::NAME => {
                (subject_user(event), RECOVERY_CODES, default_dedupe)
            }
            name if name == <events::RecoveryCodeUsed as Event>::NAME => {
                let remaining = payload["after"]["remaining"].as_u64().unwrap_or_default();
                params.push(("remaining", remaining.to_string()));
                (subject_user(event), RECOVERY_CODE_USED, default_dedupe)
            }
            name if name == <events::PasskeyAdded as Event>::NAME => {
                params.push(("name", one_line(&payload["after"]["name"])));
                (subject_user(event), PASSKEY_ADDED, default_dedupe)
            }
            name if name == <events::IdentityLinked as Event>::NAME => {
                // Tài khoản vừa tạo bằng chính lần đăng nhập ngoài này: không có chủ cũ nào cần báo.
                if payload["after"]["reason"].as_str() == Some("signup") {
                    return Ok(None);
                }
                params.push(("provider", one_line(&payload["after"]["provider"])));
                (subject_user(event), IDENTITY_LINKED, default_dedupe)
            }
            name if name == <events::ApiKeyCreated as Event>::NAME => {
                return self.api_key_alert(event, default_dedupe).await;
            }
            name if name == <events::RefreshTokenReused as Event>::NAME
                || name == <events::RevokedRefreshTokenUsed as Event>::NAME =>
            {
                let session =
                    payload["after"]["session_id"].as_str().and_then(|id| id.parse().ok());
                let user = subject_user(event);
                let country = match (user, session) {
                    (Some(user), Some(session)) => {
                        self.session_origin(&event.tenant, user, session).await?
                    }
                    _ => None,
                };
                // Chỉ quốc gia (mã hai chữ từ header của proxy tin cậy). `User-Agent` là chữ client tự khai: đưa vào
                // thư bảo mật thật thì kẻ biết mật khẩu chèn được câu lừa đảo kèm link.
                let country = country
                    .filter(|c| c.len() == 2 && c.chars().all(|c| c.is_ascii_alphabetic()))
                    .unwrap_or_else(|| "-".to_owned());
                params.push(("country", country));
                // Tối đa một thư mỗi loại mỗi người mỗi giờ: kẻ phát lại token nhiều lần, hay mở nhiều phiên rồi phát lại
                // từng phiên, không làm ngập hộp thư của chủ. Mỗi loại một khoá: thư nhẹ ("phiên đã kết thúc") đến trước
                // không chặn được thư nặng ("dùng lại token") trong cùng giờ.
                let (kind, template) = if event.name == <events::RefreshTokenReused as Event>::NAME
                {
                    ("refresh_token_reused", REFRESH_TOKEN_REUSED)
                } else {
                    ("revoked_token_used", REVOKED_TOKEN_USED)
                };
                limit = user.map(|user| limit_key(kind, user));
                (user, template, default_dedupe)
            }
            name if name == <events::OauthRefreshTokenReused as Event>::NAME => {
                // Tên client do chính client tự khai (đăng ký động, chưa kiểm): một dòng, cắt ngắn, không thành link —
                // kẻ đăng ký client không chèn được câu lừa đảo vào thư bảo mật thật. Host cũng qua `one_line`.
                params.push(("client", one_line(&payload["after"]["client_name"])));
                // Client đăng ký động không có địa chỉ web (`client_host` rỗng): ghi `-`.
                let host = one_line(&payload["after"]["client_host"]);
                params.push(("host", if host.is_empty() { "-".to_owned() } else { host }));
                // Tối đa một thư mỗi mẫu mỗi người mỗi giờ (như refresh token của phiên): kẻ cầm token của nhiều grant
                // phát lại từng cái không làm ngập hộp thư.
                let user = subject_user(event);
                // Grant đã bị thu hồi từ trước (người dùng, quản trị…) và token đã xoay vòng của nó bị gửi lại: lần này
                // không thu hồi gì, thư nói đúng như vậy. Mỗi mẫu một khoá: kẻ cầm token cũ của grant đã thu hồi không
                // "đốt" được suất của thư dùng lại thật (grant còn sống bị thu hồi ngay).
                let (kind, template) =
                    if payload["after"]["already_revoked"].as_bool() == Some(true) {
                        ("oauth_revoked_token_reused", OAUTH_REVOKED_TOKEN_REUSED)
                    } else {
                        ("oauth_refresh_token_reused", OAUTH_REFRESH_TOKEN_REUSED)
                    };
                limit = user.map(|user| limit_key(kind, user));
                (user, template, default_dedupe)
            }
            name if name == <events::OauthGranted as Event>::NAME => {
                // Duyệt client là quyền bền (tới 90 ngày): kẻ chiếm phiên duyệt client của chúng thì chủ phải biết. Tên
                // client do client tự khai: một dòng, cắt ngắn, không thành link.
                params.push(("client", one_line(&payload["after"]["client_name"])));
                params.push((
                    "days",
                    payload["after"]["days"].as_i64().unwrap_or_default().to_string(),
                ));
                let user = payload["after"]["user_id"].as_str().and_then(|id| id.parse().ok());
                (user, OAUTH_GRANTED, default_dedupe)
            }
            name if name == <events::MfaLocked as Event>::NAME => {
                params.push(("until", readable(&payload["after"]["locked_until"])));
                // Kẻ gõ sai liên tục kích hoạt lại được: tối đa một thư mỗi người mỗi giờ.
                let user = subject_user(event);
                limit = user.map(|user| limit_key("mfa_locked", user));
                (user, MFA_LOCKED, default_dedupe)
            }
            name if name == <events::LoginThrottled as Event>::NAME => {
                let seconds = payload["after"]["retry_after_seconds"].as_u64().unwrap_or_default();
                params.push(("minutes", seconds.div_ceil(60).max(1).to_string()));
                // Người lạ bật khoá được bất kỳ lúc nào: tối đa một thư mỗi người mỗi giờ.
                let user = subject_user(event);
                limit = user.map(|user| limit_key("login_throttled", user));
                (user, LOGIN_THROTTLED, default_dedupe)
            }
            name if name == <events::ScimTokenCreated as Event>::NAME => {
                // Token SCIM làm việc bằng quyền của người tạo: báo người tạo (không có thì người vận hành, bỏ qua).
                params.push(("name", one_line(&payload["after"]["name"])));
                (event.actor.user_id, SCIM_TOKEN_CREATED, default_dedupe)
            }
            name if name == <events::NewCountrySignIn as Event>::NAME => {
                let country = payload["after"]["country"]
                    .as_str()
                    .filter(|c| c.len() == 2 && c.chars().all(|c| c.is_ascii_uppercase()))
                    .unwrap_or("-")
                    .to_owned();
                params.push(("country", country));
                let user = subject_user(event);
                limit = user.map(|user| limit_key("new_country", user));
                (user, NEW_COUNTRY, default_dedupe)
            }
            name if name == <events::ViewAsStarted as Event>::NAME => {
                return self.view_as_alert(event, default_dedupe).await;
            }
            name if name == <events::PhoneVerified as Event>::NAME => {
                // SMS của tài khoản đi tới số mới: kẻ chiếm phiên (hay quản trị viên) đổi số thì chủ phải biết. Chỉ dạng
                // che của số trong thư.
                params.push(("phone", masked_phone(&payload["after"]["phone"])));
                (subject_user(event), PHONE_VERIFIED, default_dedupe)
            }
            name if name == <events::PhoneRemoved as Event>::NAME => {
                // Bỏ trong lúc khoá mọi cửa vào: chủ không tự làm, thư "đã xoá số" sai ngữ cảnh (như MFA).
                if payload["after"]["reason"].as_str() == Some("locked_out") {
                    return Ok(None);
                }
                params.push(("phone", masked_phone(&payload["before"]["phone"])));
                (subject_user(event), PHONE_REMOVED, default_dedupe)
            }
            _ => return Ok(None),
        };
        Ok(user_id.map(|user_id| Alert { user_id, template, params, dedupe, limit }))
    }

    /// API key mới: báo chủ key; key của tài khoản dịch vụ (không email) thì báo người tạo.
    async fn api_key_alert(
        &self,
        event: &Delivered,
        dedupe: String,
    ) -> Result<Option<Alert>, Error> {
        let after = &event.payload["after"];
        let Some(owner) = after["user_id"].as_str().and_then(|id| id.parse::<Uuid>().ok()) else {
            return Ok(None);
        };
        let mut params =
            vec![("name", one_line(&after["name"])), ("expires", readable(&after["expires_at"]))];
        let Some(account) = self.users.get_latest(&event.tenant, owner).await? else {
            return Ok(None);
        };
        if !account.service_account {
            let template = API_KEY_CREATED;
            return Ok(Some(Alert { user_id: owner, template, params, dedupe, limit: None }));
        }
        let Some(creator) = event.actor.user_id else {
            // Người vận hành tạo bằng CLI: không có hộp thư để báo.
            return Ok(None);
        };
        params.push(("account", clip(&account.name, NAME_MAX)));
        let template = SERVICE_API_KEY_CREATED;
        Ok(Some(Alert { user_id: creator, template, params, dedupe, limit: None }))
    }

    /// Phiên "xem như" mở: báo người bị xem (nhân viên bị xem không cần đồng ý, nên ít nhất phải được biết). Người xem
    /// là nhân sự nền tảng (lần cấp hỗ trợ) thì gọi chung "platform support"; không thì tên của họ ở khách này (chữ tự
    /// đặt: một dòng, cắt ngắn, không thành link).
    async fn view_as_alert(
        &self,
        event: &Delivered,
        dedupe: String,
    ) -> Result<Option<Alert>, Error> {
        let after = &event.payload["after"];
        let Some(target) = after["target_id"].as_str().and_then(|id| id.parse::<Uuid>().ok())
        else {
            return Ok(None);
        };
        let actor = after["actor_id"].as_str().and_then(|id| id.parse::<Uuid>().ok());
        // Mã phiên xem: quản trị viên lọc nhật ký request theo `view_session_id` để thấy từng thao tác của người xem.
        let session = after["session_id"].as_str().unwrap_or_default().to_owned();
        let mut params = vec![("until", readable(&after["expires_at"])), ("session", session)];
        let named = match actor {
            Some(actor) if after["support_grant_id"].is_null() => {
                self.users.get_latest(&event.tenant, actor).await?
            }
            _ => None,
        };
        let template = match named {
            Some(user) => {
                params.push(("viewer", format!("\"{}\"", clip(&user.name, NAME_MAX))));
                VIEW_AS_STARTED
            }
            None => VIEW_AS_BY_SUPPORT,
        };
        Ok(Some(Alert { user_id: target, template, params, dedupe, limit: None }))
    }

    /// Quốc gia lúc mở phiên `session`, nếu có ghi.
    async fn session_origin(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        session: Uuid,
    ) -> Result<Option<String>, Error> {
        // Lọc cả người dùng: khớp index (`tenant_id`, `user_id`, `family_id`) của danh sách phiên.
        let row = tenant
            .db()
            .read_latest()
            .find::<RefreshTokenRow>()
            .filter(RefreshTokenRow::USER_ID.eq(user))
            .filter(RefreshTokenRow::FAMILY_ID.eq(session))
            .order_asc(RefreshTokenRow::ID)
            .one()
            .await?;
        Ok(row.and_then(|row| row.country))
    }

    async fn send(
        &self,
        tenant: &TenantContext,
        event: &Delivered,
        alert: Alert,
    ) -> Result<(), Error> {
        // Đọc bản vừa commit: bản sao trễ có thể chưa thấy tài khoản vừa tạo (thư mất hẳn) hay còn email cũ.
        let Some(user) = self.users.get_latest(tenant, alert.user_id).await? else {
            // Tài khoản đã xoá: không còn ai để báo.
            return Ok(());
        };
        // Tài khoản dịch vụ không có hộp thư; tài khoản bị khoá không đăng nhập được, nên không có gì để làm.
        if user.service_account || user.disabled_at.is_some() || user.email.is_empty() {
            return Ok(());
        }
        // Tự đăng ký mà chưa xác minh email: hộp thư chưa chắc của người đăng ký. Không gửi, không thì ai cũng dùng
        // địa chỉ người khác để bắn thư "cảnh báo bảo mật" (kèm chữ tự chọn) tới đó.
        let read = tenant.db().read_latest();
        if crate::pending_registration::is_pending_in(&read, user.id).await? {
            return Ok(());
        }
        let language = match user.locale.as_deref().and_then(Language::from_tag) {
            Some(language) => language,
            None => self.tenant_language(tenant).await,
        };
        let at = event.occurred_at.format("%Y-%m-%d %H:%M").to_string();
        let mut params: Vec<(&str, &str)> = vec![("email", user.email.as_str()), ("at", &at)];
        params.extend(alert.params.iter().map(|(key, value)| (*key, value.as_str())));
        let mail = alert
            .template
            .mail(&user.email, &self.translations, language, &params)
            .account()
            .to_user(user.id)
            .dedupe_key(alert.dedupe);
        let Some(key) = alert.limit else {
            return self.mailer.send(tenant, mail).await;
        };
        // Giới hạn tính từ thư gần nhất (cửa sổ bắt đầu lúc thư được gửi), không theo khung giờ đồng hồ: hai event
        // cách nhau vài giây hai bên mốc xx:00 không thành hai thư. Mỗi lượt lấy một suất bằng MỘT câu "thêm hay cộng"
        // của kernel: nhiều event giao đồng thời (nhiều máy chủ) chỉ một lượt nhận suất, trên cả hai database.
        let limiter = Throttle::new("auth", 1, ALERT_EVERY)?;
        if limiter.take(tenant, &key, 1).await?.granted == 0 {
            return Ok(());
        }
        if let Err(error) = self.mailer.send(tenant, mail).await {
            // Gửi lỗi thì trả suất: bộ phát event giao lại event này, lần sau gửi được. `dedupe_key` theo ID event
            // giữ cho lần giao lại không thành thư thứ hai.
            limiter.clear(tenant, &key).await?;
            return Err(error);
        }
        Ok(())
    }
}

impl SecurityMail {
    /// Ngôn ngữ của khách (`organizations.language` ở nút gốc) cho người chưa chọn ngôn ngữ; chưa đặt, không có
    /// `organizations` hay đọc lỗi thì tiếng Anh — thư cảnh báo không chờ cài đặt.
    async fn tenant_language(&self, tenant: &TenantContext) -> Language {
        let Some(orgs) = &self.orgs else { return Language::En };
        let root = autoxide_kernel::tenancy::root_of(tenant.id());
        match orgs.setting(tenant, root, "organizations.language").await {
            Ok(found) => found
                .and_then(|found| found.value)
                .as_ref()
                .and_then(Value::as_str)
                .and_then(Language::from_tag)
                .unwrap_or(Language::En),
            Err(error) => {
                tracing::warn!(error = %error, "could not read the tenant language for a security mail");
                Language::En
            }
        }
    }
}

/// Số E.164 trong payload ở dạng che (`+8491****678`); không đọc được thì `-`.
fn masked_phone(value: &Value) -> String {
    value
        .as_str()
        .and_then(|raw| autoxide_kernel::unstable::phone::PhoneNumber::parse(raw, "0"))
        .map_or_else(|| "-".to_owned(), |phone| phone.masked())
}

/// Khoá giới hạn thư loại `kind` của người dùng `user` (bảng `auth_throttle` lưu dạng băm).
fn limit_key(kind: &str, user: Uuid) -> String {
    format!("security-mail:{kind}:{user}")
}

/// Người dùng ghi ở `subject` (`auth.user:<id>`) của event.
fn subject_user(event: &Delivered) -> Option<Uuid> {
    event.subject.as_deref()?.strip_prefix("auth.user:")?.parse().ok()
}

/// Chữ người dùng tự đặt, trên một dòng (xuống dòng, ký tự điều khiển thành dấu cách) và tối đa [`NAME_MAX`] ký tự:
/// không tách thành đoạn riêng trông như câu của hệ thống trong thư.
fn one_line(value: &Value) -> String {
    clip(value.as_str().unwrap_or_default(), NAME_MAX)
}

/// Một dòng, tối đa `max` ký tự, và không còn gì trình đọc thư tự biến thành link: tên do người đã chiếm phiên tự đặt
/// không thành link lừa đảo bấm được trong thư bảo mật thật. Trình đọc thư nhận cả tên miền trần (`acct-help.com`),
/// mọi kiểu hoa thường (`WWW.`), địa chỉ email: nên `.` thành `[.]`, `@` thành `[at]`, `://` bỏ. Ký tự định dạng
/// (đảo chiều chữ U+202E, khoảng trắng không rộng…) bị bỏ: chúng làm chữ hiện khác với chữ thật.
///
/// Dãy từ [`PHONE_DIGITS`] chữ số trở lên (số điện thoại: trình đọc thư biến thành link gọi) bị che phần giữa bằng `*`.
fn clip(raw: &str, max: usize) -> String {
    let visible: String = raw.chars().filter(|c| !is_format(*c)).map(ascii_lookalike).collect();
    let words: Vec<&str> = visible
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    // Thay trước rồi mới cắt: kết quả không bao giờ quá `max` ký tự.
    let line = mask_numbers(&words.join(" "));
    let line = line.replace("://", " ").replace('.', "[.]").replace('@', "[at]");
    line.chars().take(max).collect()
}

/// Số chữ số ít nhất của một dãy bị coi là số điện thoại (số cố định Việt Nam ngắn nhất không mã vùng: 7 chữ số).
const PHONE_DIGITS: usize = 7;

/// Che phần giữa mọi dãy có từ [`PHONE_DIGITS`] chữ số trở lên (xen dấu cách, `-`, `.`, `(`, `)`, `+`, `/`, `_` vẫn tính một
/// dãy): giữ hai chữ số đầu và hai chữ số cuối, còn lại thành `*` — trình đọc thư không nhận số có `*` là số gọi được.
fn mask_numbers(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let joins =
        |c: char| c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '(' | ')' | '+' | '/' | '_');
    let mut out = String::with_capacity(line.len());
    let mut start = 0;
    while let Some(first) = chars.get(start) {
        let end = if joins(*first) {
            chars[start..].iter().position(|c| !joins(*c)).map_or(chars.len(), |at| start + at)
        } else {
            start + 1
        };
        let run = &chars[start..end];
        let digits = run.iter().filter(|c| c.is_ascii_digit()).count();
        let mut seen = 0;
        for c in run {
            if c.is_ascii_digit() && digits >= PHONE_DIGITS {
                seen += 1;
                out.push(if seen > 2 && seen + 2 <= digits { '*' } else { *c });
            } else {
                out.push(*c);
            }
        }
        start = end;
    }
    out
}

/// Dấu chấm và `@` dạng Unicode mà chuẩn tên miền (UTS 46) hay trình đọc thư (NFKC) coi như `.` / `@`: đưa về ASCII
/// để bước thay ở `clip` bắt được.
fn ascii_lookalike(c: char) -> char {
    match c {
        '\u{3002}' | '\u{FF0E}' | '\u{FF61}' | '\u{2024}' | '\u{FE52}' => '.',
        '\u{FF20}' | '\u{FE6B}' => '@',
        '\u{FF1A}' => ':',
        '\u{FF0F}' => '/',
        // Chữ số rộng (`０`–`９`): về chữ số thường để bước che số điện thoại thấy.
        '\u{FF10}'..='\u{FF19}' => char::from_u32(c as u32 - 0xFF10 + u32::from(b'0')).unwrap_or(c),
        other => other,
    }
}

/// Ký tự vô hình (Unicode loại Cf, và ký tự trông như khoảng trống): gạch nối mềm, khoảng trắng / nối không rộng, dấu
/// hướng chữ, BOM, tag characters. Dải U+200B–U+200F gồm cả ZWJ / ZWNJ: emoji ghép hay chữ Ấn / Ba Tư trong tên hiện
/// kém đi, đổi lại chữ trong thư hiện đúng như chữ thật.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{AD}'
            | '\u{61C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// Mốc RFC 3339 trong payload viết cho người đọc (`2026-12-10 08:00`); đọc không được thì để nguyên.
fn readable(value: &Value) -> String {
    let raw = value.as_str().unwrap_or_default();
    autoxide_kernel::time::Timestamp::parse_rfc3339(raw)
        .map_or_else(|_| raw.to_owned(), |at| at.format("%Y-%m-%d %H:%M"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn chu_tu_dat_tren_mot_dong_va_cat_ngan() {
        let value = serde_json::json!("Go\n\nhttps://e.co\tWWW.e.co x@e.com \u{202E}moc");
        let wide = serde_json::json!("evil\u{3002}com x\u{FF20}e\u{FF0E}co");
        assert_eq!(super::one_line(&wide), "evil[.]com x[at]e[.]co");
        let ats = serde_json::json!("@".repeat(100));
        assert_eq!(super::one_line(&ats).chars().count(), super::NAME_MAX, "thay rồi mới cắt");
        assert_eq!(super::one_line(&value), "Go https e[.]co WWW[.]e[.]co x[at]e[.]com moc");
        let long = serde_json::json!("x".repeat(500));
        assert_eq!(super::one_line(&long).chars().count(), super::NAME_MAX);
        // Số điện thoại (kể cả xen dấu) bị che phần giữa; số ngắn giữ nguyên.
        let phone = serde_json::json!("Call +84 912-345-678 or (028) 3822 1234, key v2 2024");
        assert_eq!(super::one_line(&phone), "Call +84 ***-***-*78 or (02*) **** **34, key v2 2024");
        assert_eq!(
            super::one_line(&serde_json::json!("091/234/5678 or ０９１２３４５６７８")),
            "09*/***/**78 or 09******78"
        );
    }
}
