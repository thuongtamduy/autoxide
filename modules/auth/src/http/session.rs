//! Endpoint đăng nhập: `/login`, `/refresh`, `/logout`, `/me`.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Headers, NoContent, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::response::WithStatus;
use autoxide_kernel::unstable::tenancy::OptionalTenant;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use crate::session::{LoginOutcome, Tokens};

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![login, login_mfa, refresh, logout]
        // Khách chỉ đọc: người dùng vẫn đăng nhập để xem và xuất dữ liệu (A-3.11).
        .allowed_while_read_only()
        .merge(routes![me, update_me, change_password])
}

/// The current password and the new one.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangePasswordRequest {
    #[schema(write_only)]
    current_password: String,
    /// 15 to 128 characters, not a common or breached password.
    #[schema(write_only)]
    new_password: String,
    /// `true`: also remove every API key, passkey and external sign-in link of the account, as a
    /// password recovery does - use it after a suspected compromise. Default `false`: they keep
    /// working.
    #[serde(default)]
    revoke_other_credentials: bool,
}

/// Email and password of an account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginRequest {
    /// Email of the account. Case and surrounding spaces do not matter.
    #[validate(length(min = 1, max = 254))]
    #[schema(example = "ada@example.com")]
    email: String,
    #[validate(length(min = 1, max = 1024))]
    #[schema(example = "correct horse battery staple", write_only)]
    password: String,
    /// `staff` (default) or `end_user`: an end-user account of this tenant is separate
    /// from a staff account with the same email.
    #[serde(default)]
    realm: autoxide_kernel::access::Realm,
}

/// Two-step sign-in: the password was right, a code is needed.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MfaChallengeResponse {
    /// Send this with the code to `POST /api/v1/auth/login/mfa`. Works once.
    mfa_token: String,
    /// Seconds left to send the code.
    #[schema(example = 300)]
    expires_in: u64,
    /// Accepted kinds of code: `totp` (6 digits from the authenticator app) and
    /// `recovery_code`.
    #[schema(example = json!(["totp", "recovery_code"]))]
    methods: Vec<String>,
}

impl MfaChallengeResponse {
    /// Bước hai của đăng nhập (mật khẩu, link qua email): cùng một hình dạng.
    pub(crate) fn new(mfa_token: String, expires_in: u64) -> Self {
        MfaChallengeResponse { mfa_token, expires_in, methods: METHODS.map(String::from).to_vec() }
    }
}

/// The second step of signing in.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginMfaRequest {
    /// The `mfa_token` returned by `POST /api/v1/auth/login`.
    #[validate(length(min = 1, max = 256))]
    #[schema(write_only)]
    mfa_token: String,
    /// The current 6-digit code from the authenticator app, or an unused recovery code.
    #[validate(length(min = 1, max = 64))]
    #[schema(example = "123456")]
    code: String,
}

/// A refresh token, as returned by sign-in or by the previous refresh.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RefreshRequest {
    #[validate(length(min = 1, max = 256))]
    #[schema(write_only)]
    refresh_token: String,
}

/// A new pair of tokens.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TokenResponse {
    /// Send this with every request: `Authorization: Bearer <access_token>`.
    access_token: String,
    /// Always `Bearer`.
    #[schema(example = "Bearer")]
    token_type: String,
    /// Seconds until `access_token` expires. Refresh shortly before then.
    #[schema(example = 900)]
    expires_in: u64,
    /// Exchange this for a new pair at `POST /api/v1/auth/refresh`. Each refresh
    /// token works once: always keep only the newest one. Store it securely.
    refresh_token: String,
    /// When `refresh_token` expires; after that, sign in again. Never after the session's absolute lifetime
    /// (`AUTOXIDE_AUTH_SESSION_MAX_DAYS`), however often it is refreshed.
    refresh_token_expires_at: Timestamp,
    /// The session these tokens belong to. It stays the same across refreshes; keep it
    /// to recognize this client in `GET /api/v1/auth/me/sessions`.
    session_id: Uuid,
}

impl From<Tokens> for TokenResponse {
    fn from(tokens: Tokens) -> Self {
        TokenResponse {
            access_token: tokens.access_token,
            token_type: "Bearer".to_owned(),
            expires_in: tokens.expires_in,
            refresh_token: tokens.refresh_token,
            refresh_token_expires_at: tokens.refresh_token_expires_at,
            session_id: tokens.session_id,
        }
    }
}

/// The signed-in user and what they may do.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MeResponse {
    id: Uuid,
    /// Normalized email: lower case, no surrounding spaces.
    #[schema(example = "ada@example.com")]
    email: String,
    /// Display name.
    #[schema(example = "Ada Lovelace")]
    name: String,
    /// When the email was confirmed through a verification mail; `null` while it is
    /// not verified (ask for a new mail with `POST /api/v1/auth/me/email/verification`).
    email_verified_at: Option<Timestamp>,
    created_at: Timestamp,
    /// `true` when a role grants every permission (the `admin` role); `permissions`
    /// is then empty.
    all_permissions: bool,
    /// Permissions granted by the user's roles, sorted by name.
    #[schema(example = json!(["auth.roles.read"]))]
    permissions: Vec<String>,
    /// Whether the account has a password. Without one (signed in with a passkey), set a first
    /// password through `POST /api/v1/auth/password-reset`.
    has_password: bool,
    /// The new address of an email change waiting to be confirmed; `null` when there is none.
    /// Cancel it with `DELETE /api/v1/auth/me/email`.
    pending_email: Option<PendingEmail>,
    /// Preferred language (`en` or `vi`) for mails sent later; `null`: the language of each
    /// request. Change it with `PATCH /api/v1/auth/me`.
    #[schema(example = "vi")]
    locale: Option<String>,
    /// Preferred IANA time zone; `null`: not set.
    #[schema(example = "Asia/Ho_Chi_Minh")]
    time_zone: Option<String>,
    /// `true` when a role of yours **in this tenant** needs two-step sign-in and it is off: that
    /// role's permissions are left out of `permissions` until you turn on an authenticator app
    /// (`POST /api/v1/auth/me/mfa/totp`) or add a passkey. Through a delegation it follows the
    /// delegated roles and the `auth.require_mfa` setting of your own tenant or of this one.
    mfa_required: bool,
    /// The tenant of this request. `permissions` and `all_permissions` are what you may do here.
    tenant_id: Uuid,
    /// How you are in that tenant: `direct` (your own tenant), `delegation` (a parent tenant's
    /// delegation, `GET /api/v1/auth/me/tenants`) or `support` (platform staff with a support
    /// grant).
    #[schema(example = "direct")]
    access: String,
    /// With `delegation` or `support`: the tenant your account belongs to (the profile fields
    /// above are of that account); `null` when `direct`.
    home_tenant_id: Option<Uuid>,
}

/// An email change waiting for its confirmation link.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PendingEmail {
    #[schema(example = "ada@new.example")]
    email: String,
    /// When the confirmation link stops working.
    expires_at: Timestamp,
}

impl MeResponse {
    /// Tài khoản của người gọi, kèm có mật khẩu chưa và email đang chờ xác minh. Hai câu SQL:
    /// tài khoản cùng mọi cờ ([`UserService::own_account`](crate::user::UserService)), và token
    /// đổi email đang chờ.
    pub(crate) async fn load(
        state: &HttpState,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Self, Error> {
        // Đang vào khách khác (uỷ quyền, hỗ trợ): tài khoản nằm ở khách gốc; permission là của
        // khách đang vào (principal đã mang sẵn).
        let home = match principal.operator_from() {
            Some(home) => {
                state
                    .support
                    .tenants
                    .open_other_tenant(home, &crate::cross_tenant::HOME_TENANT)
                    .await?
            }
            None => tenant.clone(),
        };
        let account = state
            .users
            .own_account(&home, principal.user_id())
            .await?
            .ok_or_else(crate::token::invalid_token)?;
        let user = account.user;
        let pending = state.verifications.pending_change(&home, &user).await?;
        // `mfa_required` nói về khách ĐANG VÀO, như `permissions`: ở khách nhà là role của chính khách đó; vào bằng uỷ
        // quyền thì role được uỷ quyền, theo `auth.require_mfa` của khách nhà HAY khách đích; vào bằng hỗ trợ thì lần
        // cấp đã mở được (bị giữ vì MFA thì đã không vào được).
        let mfa_required = match principal.access() {
            autoxide_kernel::access::AccessPath::Delegation(_) => {
                let delegations =
                    state.delegations.usable(&home, user.id, Some(tenant.id()), None).await?;
                let roles: Vec<Uuid> = delegations.iter().map(|row| row.role_id).collect();
                !state.delegations.withheld_by_mfa(&home, user.id, tenant, &roles).await?.is_empty()
            }
            autoxide_kernel::access::AccessPath::Support(_) => false,
            _ => account.mfa_pending,
        };
        Ok(MeResponse {
            id: user.id,
            email: user.email,
            name: user.name,
            email_verified_at: user.email_verified_at,
            created_at: user.created_at,
            all_permissions: principal.has_all_permissions(),
            permissions: principal.permissions(),
            has_password: account.has_password,
            pending_email: pending.map(|(email, expires_at)| PendingEmail { email, expires_at }),
            locale: user.locale,
            time_zone: user.time_zone,
            mfa_required,
            tenant_id: tenant.id().as_uuid(),
            access: principal.access().as_str().to_owned(),
            home_tenant_id: principal.operator_from().map(|home| home.as_uuid()),
        })
    }
}

/// Sign in with email and password.
///
/// Returns a short-lived access token and a refresh token. When the account has
/// two-step sign-in on, answers 202 instead: send the `mfa_token` and a code to
/// `POST /api/v1/auth/login/mfa`. The same error answers an unknown email and a
/// wrong password. After several failed attempts the email is locked for a while,
/// even for the right password. On a server with several tenants, sign in on the
/// tenant's domain or with the `Autoxide-Tenant` header; the tokens returned name
/// their tenant, so later requests need neither.
#[endpoint(
    post,
    path = "/login",
    public,
    operation_id = "login",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Signed in.", body = Data<TokenResponse>),
        (status = 202, description = "Password accepted; a code is needed. Continue with `POST /api/v1/auth/login/mfa`.", body = Data<MfaChallengeResponse>),
        (status = 401, description = "Wrong email or password, or the account is disabled (the same answer, so it does not tell whether the password was right); code `auth.invalid_credentials`.", body = Problem),
        (status = 403, description = "The account holds a role that requires two-step sign-in and its only second step is a passkey, so it must sign in with the passkey (code `auth.passkey_required`), or: The tenant signs its staff in only through its sign-in provider (setting `auth.sso_only`) and the account is not an emergency account: code `auth.sso_required`.", body = Problem),
        (status = 422, description = "The body is missing a field or a value is invalid.", body = Problem),
        (status = 429, description = "Too many failed sign-ins for this email from this address, or for this email overall; code `auth.login_throttled`. Wait the number of seconds in the `Retry-After` header.", body = Problem),
    )
)]
async fn login(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    client: autoxide_kernel::http::ClientInfo,
    headers: Headers,
    ValidJson(input): ValidJson<LoginRequest>,
) -> Result<WithStatus, Error> {
    let user_agent = super::user_agent_of(&headers);
    // Hai kết quả, hai hình dạng: `Response` là kiểu chung của mọi response.
    Ok(
        match state
            .sessions
            .login_in(&tenant, input.realm, &input.email, &input.password, client.ip, user_agent)
            .await?
        {
            LoginOutcome::Tokens(tokens) => {
                super::note_country_of(&state, &tenant, &headers, tokens.session_id).await;
                WithStatus::data(200, &TokenResponse::from(tokens))
            }
            LoginOutcome::MfaRequired { mfa_token, expires_in } => {
                let data = MfaChallengeResponse {
                    mfa_token,
                    expires_in,
                    methods: METHODS.map(String::from).to_vec(),
                };
                WithStatus::data(202, &data)
            }
        },
    )
}

/// Cách nhập lớp thứ hai mà `/login/mfa` nhận.
const METHODS: [&str; 2] = ["totp", "recovery_code"];

/// Finish signing in with a code from the authenticator app or a recovery code.
///
/// Send the `mfa_token` from `POST /api/v1/auth/login` within its `expires_in`
/// seconds. Each `mfa_token` allows five wrong codes; wrong codes also count
/// towards the sign-in lock of the account. Needs no tenant header: the `mfa_token`
/// names its tenant.
#[endpoint(
    post,
    path = "/login/mfa",
    public,
    operation_id = "login_mfa",
    request_body = LoginMfaRequest,
    responses(
        (status = 200, description = "Signed in.", body = Data<TokenResponse>),
        (status = 401, description = "The code is wrong (`auth.invalid_mfa_code`), or the `mfa_token` is unknown, expired or used up (`auth.invalid_mfa_token`: sign in again).", body = Problem),
        (status = 403, description = "The account is disabled; code `auth.user_disabled`.", body = Problem),
        (status = 422, description = "The body is missing a field or a value is invalid.", body = Problem),
        (status = 429, description = "Too many wrong codes for this account in a row; code `auth.mfa_locked`. Wait the number of seconds in the `Retry-After` header, or ask an administrator to reset two-step sign-in.", body = Problem),
    )
)]
async fn login_mfa(
    State(state): State<Arc<HttpState>>,
    OptionalTenant(tenant): OptionalTenant,
    headers: Headers,
    ValidJson(input): ValidJson<LoginMfaRequest>,
) -> Result<Data<TokenResponse>, Error> {
    let user_agent = super::user_agent_of(&headers);
    // Khách lấy từ `mfa_token`: chạy cả trên tên miền chính không header.
    let (tenant, tokens) = state
        .sessions
        .complete_mfa(tenant.as_ref(), &input.mfa_token, &input.code, user_agent)
        .await?;
    super::note_country_of(&state, &tenant, &headers, tokens.session_id).await;
    Ok(Data { data: tokens.into() })
}

/// Exchange a refresh token for a new pair of tokens.
///
/// The refresh token sent is used up. Sending a used refresh token again ends the
/// whole session (it may have been stolen): sign in again. Needs no tenant header:
/// the refresh token names its tenant (a header of another tenant makes it invalid).
#[endpoint(
    post,
    path = "/refresh",
    public,
    operation_id = "refresh",
    request_body = RefreshRequest,
    responses(
        (status = 200, description = "A new pair of tokens.", body = Data<TokenResponse>),
        (status = 401, description = "The refresh token is unknown, expired or revoked (code `auth.invalid_refresh_token`), was already used (code `auth.refresh_token_reused`), or the session reached its absolute lifetime `AUTOXIDE_AUTH_SESSION_MAX_DAYS` (code `auth.session_expired`); sign in again with `POST /api/v1/auth/login`.", body = Problem),
        (status = 403, description = "The account is disabled; code `auth.user_disabled`.", body = Problem),
        (status = 422, description = "The body is missing a field or a value is invalid.", body = Problem),
    )
)]
async fn refresh(
    State(state): State<Arc<HttpState>>,
    OptionalTenant(tenant): OptionalTenant,
    ValidJson(input): ValidJson<RefreshRequest>,
) -> Result<Data<TokenResponse>, Error> {
    // Khách lấy từ refresh token: chạy cả trên tên miền chính không header.
    let tokens = state.sessions.refresh(tenant.as_ref(), &input.refresh_token).await?;
    Ok(Data { data: tokens.into() })
}

/// Sign out: end the session of a refresh token.
///
/// Every refresh token of the session stops working, and so do the access tokens already
/// issued for it: the next request with one gets 401 `auth.session_ended`. Safe to repeat. Needs no tenant header: the
/// refresh token names its tenant.
#[endpoint(
    post,
    path = "/logout",
    public,
    operation_id = "logout",
    request_body = RefreshRequest,
    responses(
        (status = 204, description = "Signed out (also when the token was unknown or already revoked)."),
        (status = 422, description = "The body is missing a field or a value is invalid.", body = Problem),
    )
)]
async fn logout(
    State(state): State<Arc<HttpState>>,
    OptionalTenant(tenant): OptionalTenant,
    ValidJson(input): ValidJson<RefreshRequest>,
) -> Result<NoContent, Error> {
    // Khách lấy từ refresh token: chạy cả trên tên miền chính không header.
    state.sessions.logout(tenant.as_ref(), &input.refresh_token).await?;
    Ok(NoContent)
}

/// Get the signed-in user and their permissions.
///
/// Answers for the caller of the access token, in the tenant of the request: their account, the
/// permissions of their roles there and how they got in (their own tenant, a delegation or a support
/// grant). A client reads it after signing in to know what to show; it needs no permission.
#[endpoint(
    get,
    path = "/me",
    signed_in,
    operation_id = "me",
    responses(
        (status = 200, description = "The user the access token belongs to, with the permissions of their roles in the tenant of the request — also in a tenant entered through a delegation or a support grant (`access`, `home_tenant_id`).", body = Data<MeResponse>),
        (status = 401, description = "The access token is missing (code `auth.missing_token`), invalid (`auth.invalid_token`) or expired (`auth.token_expired`; get a new one with `POST /api/v1/auth/refresh`), or its session was signed out or revoked (`auth.session_ended`). Without a usable refresh token, sign in with `POST /api/v1/auth/login`.", body = Problem),
        (status = 403, description = "The account is disabled; code `auth.user_disabled`.", body = Problem),
    )
)]
async fn me(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<MeResponse>, Error> {
    Ok(Data { data: MeResponse::load(&state, &tenant, &principal).await? })
}

// Trường JSON có ba trạng thái: không gửi (`None`), `null` (`Some(None)`), có giá trị.
fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Your own changes: display name, preferred language and time zone.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateMeRequest {
    /// New display name, 1 to 100 characters (spaces around are removed).
    #[schema(example = "Ada Lovelace")]
    name: Option<String>,
    /// Preferred language for mails sent later (`en` or `vi`); `null` clears it.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable, example = "vi")]
    locale: Option<Option<String>>,
    /// Preferred IANA time zone, e.g. `Asia/Ho_Chi_Minh`; `null` clears it.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable, example = "Asia/Ho_Chi_Minh")]
    time_zone: Option<Option<String>>,
}

/// Change your display name, preferred language or time zone.
///
/// Any user signed in with a session (not an API key or an app's token), for their own account. Fields left out
/// stay as they are; `null` clears
/// the language or time zone. Mails sent later (password reset, invitations…) use the
/// preferred language instead of the one of the request that caused them.
#[endpoint(
    patch,
    path = "/me",
    signed_in,
    operation_id = "update_me",
    request_body = UpdateMeRequest,
    responses(
        (status = 200, description = "Your account after the change.", body = Data<MeResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key or a token given to an app; sign in with your password (code `auth.session_required`).", body = Problem),
        (status = 422, description = "A value is invalid; `errors` names the fields (`name`, `locale`, `time_zone`).", body = Problem),
    )
)]
async fn update_me(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<UpdateMeRequest>,
) -> Result<Data<MeResponse>, Error> {
    // Token hẹp của một app (API key, token OAuth) không đổi hồ sơ của người dùng.
    super::require_session(&principal)?;
    let changes = crate::user::UserChanges {
        name: input.name,
        locale: input.locale,
        time_zone: input.time_zone,
        ..Default::default()
    };
    let user_id = principal.user_id();
    state
        .users
        .update(&tenant, autoxide_kernel::event::Actor::from(&principal), user_id, changes, None)
        .await?;
    Ok(Data { data: MeResponse::load(&state, &tenant, &principal).await? })
}

/// Change your own password.
///
/// Needs the current password and a session signed in with a password (an API key
/// cannot do this). Every session of the account ends, including this one; the
/// response carries the tokens of a new session, so this client stays signed in.
/// Wrong current passwords count towards the sign-in lock of the account.
///
/// API keys, passkeys and external sign-in links keep working unless
/// `revoke_other_credentials` is `true`; after a suspected compromise set it (or recover the
/// password by email, which removes them too).
#[endpoint(
    post,
    path = "/me/password",
    signed_in,
    operation_id = "change_password",
    request_body = ChangePasswordRequest,
    responses(
        (status = 200, description = "Changed; use these tokens from now on.", body = Data<TokenResponse>),
        (status = 400, description = "The current password is wrong; code `auth.wrong_password`. A user who forgot it resets it with `POST /api/v1/auth/password-reset`.", body = Problem),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key (code `auth.session_required`), or the account is disabled (code `auth.user_disabled`).", body = Problem),
        (status = 422, description = "The body is missing a field, or the new password breaks the rules: it must be 15 to 128 characters (more when the tenant raises `auth.password_min_length`) and neither on the list of common or breached passwords nor contain the account email, account name, tenant name or service name (field code `common_password`) (see `errors`).", body = Problem),
        (status = 429, description = "Too many wrong passwords for this email; code `auth.login_throttled`. Wait the number of seconds in the `Retry-After` header.", body = Problem),
    )
)]
async fn change_password(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    headers: Headers,
    ValidJson(input): ValidJson<ChangePasswordRequest>,
) -> Result<Data<TokenResponse>, Error> {
    super::require_session(&principal)?;
    let user_agent = super::user_agent_of(&headers);
    let tokens = state
        .sessions
        .change_password(
            &tenant,
            principal.user_id(),
            &input.current_password,
            input.new_password,
            input.revoke_other_credentials,
            user_agent,
        )
        .await?;
    super::note_country_of(&state, &tenant, &headers, tokens.session_id).await;
    Ok(Data { data: tokens.into() })
}

#[cfg(test)]
mod tests {
    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::http::StatusCode;
    use serde_json::{Value, json};

    use crate::http::test_support::{PASSWORD, app, call};

    #[tokio::test]
    async fn dang_nhap_xem_minh_doi_token_dang_xuat() {
        TestDatabase::run(async |test| {
            let (app, _) = app(test).await;
            let credentials = json!({"email": "ada@example.com", "password": PASSWORD});

            let (status, _, login) = call(&app, "POST", "/login", None, Some(credentials)).await;
            assert_eq!(status, StatusCode::OK, "{login}");
            assert_eq!(login["data"]["token_type"], "Bearer");
            assert_eq!(login["data"]["expires_in"], 900);
            let access = login["data"]["access_token"].as_str().unwrap();
            let refresh = login["data"]["refresh_token"].as_str().unwrap();

            let bearer = format!("Bearer {access}");
            let (status, _, me) = call(&app, "GET", "/me", Some(&bearer), None).await;
            assert_eq!(status, StatusCode::OK, "{me}");
            assert_eq!(me["data"]["email"], "ada@example.com");
            assert!(me["data"].get("password_hash").is_none());

            let body = json!({"refresh_token": refresh});
            let (status, _, renewed) = call(&app, "POST", "/refresh", None, Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{renewed}");
            let renewed_token = renewed["data"]["refresh_token"].as_str().unwrap();

            let body = json!({"refresh_token": renewed_token});
            let (status, _, empty) = call(&app, "POST", "/logout", None, Some(body.clone())).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            assert_eq!(empty, Value::Null);
            let (status, _, problem) = call(&app, "POST", "/refresh", None, Some(body)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(problem["code"], "auth.invalid_refresh_token");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn loi_xac_thuc_la_problem_kem_www_authenticate() {
        TestDatabase::run(async |test| {
            let (app, _) = app(test).await;
            let wrong = json!({"email": "ada@example.com", "password": "wrong password"});

            let (status, headers, problem) = call(&app, "POST", "/login", None, Some(wrong)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(&headers["www-authenticate"], "Bearer");
            assert_eq!(problem["code"], "auth.invalid_credentials");

            let (status, _, problem) = call(&app, "GET", "/me", None, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(problem["code"], "auth.missing_token");

            // Cùng lỗi, bằng tiếng Việt khi client yêu cầu.
            let response = app
                .post("/api/v1/auth/login")
                .header("accept-language", "vi")
                .json(json!({"email": "ada@example.com", "password": "wrong password"}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.header("content-language"), "vi");
            let vi: Value = serde_json::from_slice(response.body()).unwrap();
            assert_eq!(vi["code"], "auth.invalid_credentials");
            assert_eq!(vi["detail"], "Email hoặc mật khẩu không đúng.");

            let empty = json!({"email": "", "password": ""});
            let (status, _, problem) = call(&app, "POST", "/login", None, Some(empty)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(problem["code"], "validation_failed");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn tu_doi_mat_khau_qua_api() {
        TestDatabase::run(async |test| {
            let (app, _) = crate::http::test_support::app(test).await;
            let ada = crate::http::test_support::bearer(&app, "ada@example.com", PASSWORD).await;
            let new = "a brand new passphrase";

            let body = json!({"current_password": "wrong one", "new_password": new});
            let (status, _, problem) =
                call(&app, "POST", "/me/password", Some(&ada), Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(problem["code"], "auth.wrong_password");

            let body = json!({"current_password": PASSWORD, "new_password": new});
            let (status, _, changed) =
                call(&app, "POST", "/me/password", Some(&ada), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{changed}");
            assert!(changed["data"]["refresh_token"].is_string());
            crate::http::test_support::bearer(&app, "ada@example.com", new).await;
        })
        .await
        .unwrap();
    }
}
