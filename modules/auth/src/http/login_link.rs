//! Đăng nhập bằng link qua email: `POST /login/link`, `POST /login/link/confirm`.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    ClientInfo, Headers, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::response::{Accepted, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::response::WithStatus;
use autoxide_kernel::unstable::tenancy::OptionalTenant;
use serde::{Deserialize, Serialize};

use super::HttpState;
use super::session::{MfaChallengeResponse, TokenResponse};
use crate::antispam::FormProof;
use crate::session::LoginOutcome;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    // Khách chỉ đọc: đăng nhập vào tài khoản đã có như `/login`, dù request nêu khách hay không; việc nhận tài khoản
    // chưa xác minh (đổi dữ liệu của khách) tự kiểm `tenant_read_only`.
    routes![request_link, confirm_link].allowed_while_read_only()
}

/// Ask for a sign-in link.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginLinkRequest {
    #[validate(length(min = 1, max = 254))]
    #[schema(example = "ada@example.com")]
    email: String,
    /// `staff` (default) or `end_user`.
    #[serde(default)]
    realm: autoxide_kernel::access::Realm,
    /// `true`: the link works only together with the `device_secret` returned here, so a link
    /// opened on another device (or intercepted) is useless. Keep the secret on this device.
    #[serde(default)]
    bind_device: bool,
    /// Form token from `GET /api/v1/antispam/token?scope=auth:login-link`, when the server asks for one
    /// (`antispam` in `GET /api/v1/kernel/client-config`). Works once.
    #[validate(length(max = 1024))]
    #[schema(write_only)]
    form_token: Option<String>,
    /// The solution of the challenge that came with the form token (the ALTCHA widget's
    /// payload), when there was one.
    #[validate(length(max = 4096))]
    challenge: Option<String>,
}

/// What to keep while waiting for the mail.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LoginLinkResponse {
    /// With `bind_device`: send it back with the token. `null` otherwise. Returned even when no
    /// account has this email, so the answer reveals nothing.
    device_secret: Option<String>,
}

/// Finish signing in with the token from the mail.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginLinkConfirmation {
    #[validate(length(min = 1, max = 512))]
    #[schema(write_only)]
    token: String,
    /// The `device_secret` from `POST /api/v1/auth/login/link`, when it asked to bind the device.
    #[validate(length(max = 256))]
    #[schema(write_only)]
    device_secret: Option<String>,
}

/// Send a sign-in link by email.
///
/// No sign-in needed; off unless the server turns it on (`AUTOXIDE_AUTH_LOGIN_LINK`). Always
/// answers 202 the same way, whether or not an account has this email; the mail (if any) goes
/// out shortly after. The link works once, for `AUTOXIDE_AUTH_LOGIN_LINK_MINUTES` minutes. Within a
/// minute of a link, another request with the same device binding (both unbound, or the same
/// device) sends nothing new; an account gets at most 10 device-bound links an hour.
#[endpoint(
    post,
    path = "/login/link",
    public,
    operation_id = "request_login_link",
    request_body = LoginLinkRequest,
    responses(
        (status = 202, description = "If the account exists, a link is on its way.", body = Data<LoginLinkResponse>),
        (status = 400, description = "A form token is needed and is missing, wrong, expired or for another form, or its challenge was not solved; codes `antispam.token_missing`, `antispam.token_invalid`, `antispam.token_expired`, `antispam.challenge_required`, `antispam.challenge_failed`. Get a new token and send the form again.", body = Problem),
        (status = 404, description = "Sign-in links are off on this server; code `auth.login_link_disabled`.", body = Problem),
        (status = 422, description = "The body is missing a field or a value is invalid.", body = Problem),
        (status = 429, description = "Too many requests from this network or for this email in the last hour (AUTOXIDE_AUTH_ANTISPAM_PER_ADDRESS_PER_HOUR, AUTOXIDE_AUTH_ANTISPAM_PER_EMAIL_PER_HOUR); code `auth.form_rate_limited`. Wait the number of seconds in the `Retry-After` header.", body = Problem),
    )
)]
async fn request_link(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    language: Language,
    client: ClientInfo,
    ValidJson(input): ValidJson<LoginLinkRequest>,
) -> Result<Accepted<LoginLinkResponse>, Error> {
    let proof = FormProof {
        token: input.form_token.as_deref(),
        challenge: input.challenge.as_deref(),
        client: Some(&client),
        email: Some(&input.email),
    };
    let device_secret = state
        .login_links
        .request(&tenant, &input.email, input.realm, input.bind_device, language, proof)
        .await?;
    Ok(Accepted(LoginLinkResponse { device_secret }))
}

/// Sign in with the token from a sign-in link.
///
/// The token works once. When two-step sign-in is on, answers 202 with an `mfa_token`, as
/// `POST /api/v1/auth/login` does. Needs no tenant header: the token names its tenant.
#[endpoint(
    post,
    path = "/login/link/confirm",
    public,
    operation_id = "confirm_login_link",
    request_body = LoginLinkConfirmation,
    responses(
        (status = 200, description = "Signed in.", body = Data<TokenResponse>),
        (status = 202, description = "A code is needed; continue with `POST /api/v1/auth/login/mfa`.", body = Data<MfaChallengeResponse>),
        (status = 401, description = "The token is wrong, used or expired, or the device secret does not match; code `auth.login_link_invalid`.", body = Problem),
        (status = 403, description = "The account is disabled (code `auth.user_disabled`), the tenant is read-only and the link would claim an account whose email is not verified yet (code `tenant_read_only`; the link keeps working once the tenant can be written again), or it must sign in with its passkey (code `auth.passkey_required`, see `POST /api/v1/auth/login`; or code `auth.login_link_passkey_required` when its email is not verified yet and a passkey is its only second step for a role requiring two-step sign-in), or: The tenant signs its staff in only through its sign-in provider (setting `auth.sso_only`) and the account is not an emergency account: code `auth.sso_required`.", body = Problem),
        (status = 404, description = "Sign-in links are off on this server; code `auth.login_link_disabled`.", body = Problem),
        (status = 422, description = "The body is missing a field or a value is invalid.", body = Problem),
    )
)]
async fn confirm_link(
    State(state): State<Arc<HttpState>>,
    OptionalTenant(tenant): OptionalTenant,
    headers: Headers,
    ValidJson(input): ValidJson<LoginLinkConfirmation>,
) -> Result<WithStatus, Error> {
    let user_agent = super::user_agent_of(&headers);
    let (tenant, outcome) = state
        .login_links
        .confirm(tenant.as_ref(), &input.token, input.device_secret.as_deref(), user_agent)
        .await?;
    Ok(match outcome {
        LoginOutcome::Tokens(tokens) => {
            super::note_country_of(&state, &tenant, &headers, tokens.session_id).await;
            WithStatus::data(200, &TokenResponse::from(tokens))
        }
        LoginOutcome::MfaRequired { mfa_token, expires_in } => {
            let data = MfaChallengeResponse::new(mfa_token, expires_in);
            WithStatus::data(202, &data)
        }
    })
}
