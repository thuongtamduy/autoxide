//! Đăng nhập qua nhà cung cấp danh tính: luồng đăng nhập (`/oidc/…`), liên kết của
//! chính chủ (`/me/identities…`) và quản trị nhà cung cấp của khách (`/oidc-providers…`).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::{Principal, Realm};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Headers, NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::OptionalTenant;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::response::WithStatus;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use super::session::{MfaChallengeResponse, TokenResponse};
use crate::oidc::provider::{NewProvider, Provider, ProviderChanges, UpdatedProvider};
use crate::oidc::{LinkedIdentity, Started};
use crate::permissions::{OIDC_MANAGE, OIDC_READ};
use crate::session::LoginOutcome;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    // Khách chỉ đọc: đăng nhập bằng liên kết có sẵn như `/login`, dù request nêu khách hay không; tạo tài khoản hay tự
    // liên kết (đổi dữ liệu của khách) tự kiểm `tenant_read_only`.
    routes![start_oidc, finish_oidc].allowed_while_read_only().merge(routes![
        list_public_providers,
        list_my_identities,
        start_identity_link,
        finish_identity_link,
        delete_my_identity,
        list_oidc_providers,
        create_oidc_provider,
        get_oidc_provider,
        update_oidc_provider,
        delete_oidc_provider
    ])
}

/// A sign-in provider people of this tenant can use.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicProviderResponse {
    id: Uuid,
    /// Name in the sign-in paths, e.g. `google` in `/api/v1/auth/oidc/google/start`.
    slug: String,
    /// `google`, `microsoft`, `github` or `oidc`.
    kind: String,
    /// Label for the "Sign in with …" button.
    name: String,
}

/// Where the interface wants the provider to send the browser back.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartRequest {
    /// A page of the interface, exactly as listed in the provider's `redirect_uris`.
    #[validate(length(min = 1, max = 500))]
    #[schema(example = "https://app.example.com/sign-in/callback")]
    redirect_uri: String,
    /// `true` (the default): the sign-in can only be finished together with the `browser_secret`
    /// returned here, so a leaked `code` and `state` cannot be used from another browser. Keep the
    /// secret in the browser (for example in session storage) and send it to the callback. Send
    /// `false` only when the callback cannot carry the secret.
    #[serde(default = "bind_by_default")]
    #[schema(default = true)]
    bind_browser: bool,
}

// Gắn trình duyệt là mặc định (an toàn mặc định): client không biết tới `browser_secret` thì callback bị từ chối và
// phải sửa; ai thật sự không mang được secret thì gửi `false` rõ ràng.
fn bind_by_default() -> bool {
    true
}

/// Where to send the browser.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct StartResponse {
    /// Open this address in the browser. The provider comes back to `redirect_uri` with `code`
    /// and `state` in the query.
    authorization_url: String,
    /// Seconds left to finish; after that, start again.
    expires_in: u64,
    /// Present unless `bind_browser` was `false`: send it back as `browser_secret` to the callback.
    #[serde(skip_serializing_if = "Option::is_none")]
    browser_secret: Option<String>,
}

impl From<Started> for StartResponse {
    fn from(started: Started) -> Self {
        StartResponse {
            authorization_url: started.authorization_url,
            expires_in: started.expires_in,
            browser_secret: started.browser_secret,
        }
    }
}

/// What the provider sent back to `redirect_uri`.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CallbackRequest {
    /// The `code` query parameter.
    #[validate(length(min = 1, max = 2048))]
    code: String,
    /// The `state` query parameter, unchanged.
    #[validate(length(min = 1, max = 512))]
    state: String,
    /// The `browser_secret` from the start call (required unless it sent `bind_browser: false`).
    #[validate(length(max = 128))]
    #[schema(write_only)]
    browser_secret: Option<String>,
}

/// Start linking a provider to your account; proves it is you first.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LinkStartRequest {
    /// A page of the interface, exactly as listed in the provider's `redirect_uris`.
    #[validate(length(min = 1, max = 500))]
    redirect_uri: String,
    /// `true` (the default): the link can only be finished together with the `browser_secret`
    /// returned here. Send `false` only when the callback cannot carry the secret.
    #[serde(default = "bind_by_default")]
    #[schema(default = true)]
    bind_browser: bool,
    /// Your current password.
    #[serde(default)]
    #[schema(write_only)]
    current_password: String,
    /// A confirmation token from `POST /api/v1/auth/me/reauth`, instead of `current_password`
    /// (accounts without a password use this). Exactly one of the two.
    #[schema(write_only)]
    reauth_token: Option<String>,
}

/// A sign-in with an outside provider linked to your account.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct IdentityResponse {
    id: Uuid,
    provider_id: Uuid,
    /// Slug of the provider; empty if the provider was removed meanwhile.
    provider: String,
    provider_name: String,
    /// `google`, `microsoft`, `github` or `oidc`.
    kind: String,
    /// The email the provider gave at the last sign-in.
    email: Option<String>,
    /// Whether the provider said it verified that email.
    email_verified: bool,
    created_at: Timestamp,
    last_login_at: Option<Timestamp>,
}

impl From<LinkedIdentity> for IdentityResponse {
    fn from(linked: LinkedIdentity) -> Self {
        let identity = linked.identity;
        IdentityResponse {
            id: identity.id,
            provider_id: identity.provider_id,
            provider: linked.provider_slug,
            provider_name: linked.provider_name,
            kind: linked.provider_kind,
            email: identity.email,
            email_verified: identity.email_verified,
            created_at: identity.created_at,
            last_login_at: identity.last_login_at,
        }
    }
}

/// A sign-in provider of the tenant, as administrators see it. The client secret is never shown.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProviderResponse {
    id: Uuid,
    slug: String,
    /// `google`, `microsoft`, `github` or `oidc`.
    kind: String,
    name: String,
    /// Issuer address; `null` for github.com.
    issuer: Option<String>,
    client_id: String,
    /// Whether a client secret is stored. The secret itself is never returned.
    has_secret: bool,
    /// Space-separated scopes asked for.
    scopes: String,
    /// Pages of the interface the provider may send the browser back to.
    redirect_uris: Vec<String>,
    /// Only emails at these domains may sign in; `null`: any.
    allowed_email_domains: Option<Vec<String>>,
    /// Whether someone without an account may get one by signing in.
    allow_signup: bool,
    /// `staff` or `end_user`: which accounts sign in with it.
    realm: Realm,
    /// Unit where new accounts get `default_role_id`; `null`: the root unit.
    default_org_id: Option<Uuid>,
    /// Role new accounts get; `null`: none.
    default_role_id: Option<Uuid>,
    enabled: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Only in the answer to a change of `issuer` or `client_id`: how many account links were removed with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    removed_links: Option<u64>,
}

impl From<UpdatedProvider> for ProviderResponse {
    fn from(updated: UpdatedProvider) -> Self {
        let removed_links = updated.removed_links;
        ProviderResponse { removed_links, ..updated.provider.into() }
    }
}

impl From<Provider> for ProviderResponse {
    fn from(row: Provider) -> Self {
        ProviderResponse {
            has_secret: row.has_secret(),
            redirect_uris: row.redirect_uris(),
            allowed_email_domains: row.allowed_email_domains(),
            realm: row.realm(),
            id: row.id,
            slug: row.slug,
            kind: row.kind,
            name: row.name,
            issuer: row.issuer,
            client_id: row.client_id,
            scopes: row.scopes,
            allow_signup: row.allow_signup,
            default_org_id: row.default_org_id,
            default_role_id: row.default_role_id,
            enabled: row.enabled,
            created_at: row.created_at,
            updated_at: row.updated_at,
            removed_links: None,
        }
    }
}

/// A new sign-in provider. `realm` is `staff` (default) or `end_user`.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProviderRequest {
    /// Unique in the tenant: lowercase letters, digits and `-`, starting with a letter.
    #[schema(example = "google")]
    slug: String,
    /// `google`, `microsoft`, `github` or `oidc`.
    #[schema(example = "google")]
    kind: String,
    /// Label for the "Sign in with …" button, 1 to 100 characters.
    #[schema(example = "Google")]
    name: String,
    /// `oidc`: the issuer (required). `microsoft`: omit for any work or school account
    /// (`https://login.microsoftonline.com/organizations/v2.0`) or give
    /// `https://login.microsoftonline.com/<tenant id>/v2.0`. `github`: omit for github.com, or the
    /// address of a GitHub Enterprise Server. `google`: omit.
    issuer: Option<String>,
    /// The client (application) id registered at the provider.
    client_id: String,
    /// The client secret registered at the provider; write-only. Required except for `oidc`
    /// public clients.
    #[schema(write_only)]
    client_secret: Option<String>,
    /// Space-separated scopes; default `openid email profile` (`read:user user:email` for GitHub).
    scopes: Option<String>,
    /// Pages of the interface the provider may send the browser back to (1 to 20, exact match).
    redirect_uris: Vec<String>,
    /// Only emails at these domains may sign in; omit for any.
    allowed_email_domains: Option<Vec<String>>,
    /// Let someone without an account get one by signing in (still needs registration open, or
    /// `default_role_id`). Default `false`.
    #[serde(default)]
    allow_signup: bool,
    // `staff` (mặc định) hay `end_user`. Không viết `///` ở đây: trường `inline` có doc thành `allOf` sai kiểu
    // (chuỗi giao với object, SDK sinh `& Record<string, unknown>`); mô tả lấy từ chính `Realm`, mặc định ghi ở
    // mô tả của `ProviderRequest` (như `RoleGrant::scope`).
    #[serde(default)]
    #[schema(inline)]
    realm: Realm,
    /// Unit where new accounts get `default_role_id`; omit for the root unit.
    default_org_id: Option<Uuid>,
    /// Role new accounts get (staff only). You must hold every permission of it.
    default_role_id: Option<Uuid>,
    /// Default `true`.
    #[serde(default = "yes")]
    enabled: bool,
}

fn yes() -> bool {
    true
}

// Trường JSON có ba trạng thái: không gửi (`None`), `null` (`Some(None)`), có giá trị.
pub(crate) fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Changes to a sign-in provider; fields left out stay as they are, `null` clears.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProviderPatch {
    name: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable)]
    issuer: Option<Option<String>>,
    client_id: Option<String>,
    /// A new client secret (write-only). Required when `issuer` changes and a secret is stored; an empty string
    /// removes it (`oidc` public clients).
    #[schema(write_only)]
    client_secret: Option<String>,
    scopes: Option<String>,
    redirect_uris: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Vec<String>>, nullable)]
    allowed_email_domains: Option<Option<Vec<String>>>,
    allow_signup: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Uuid>, nullable)]
    default_org_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Uuid>, nullable)]
    default_role_id: Option<Option<Uuid>>,
    enabled: Option<bool>,
}

impl ProviderRequest {
    pub(crate) fn into_new(self) -> NewProvider {
        NewProvider {
            slug: self.slug,
            kind: self.kind,
            name: self.name,
            issuer: self.issuer,
            client_id: self.client_id,
            client_secret: self.client_secret,
            scopes: self.scopes,
            redirect_uris: self.redirect_uris,
            allowed_email_domains: self.allowed_email_domains,
            allow_signup: self.allow_signup,
            realm: self.realm,
            default_org_id: self.default_org_id,
            default_role_id: self.default_role_id,
            enabled: self.enabled,
        }
    }
}

impl ProviderPatch {
    pub(crate) fn into_changes(self) -> ProviderChanges {
        ProviderChanges {
            name: self.name,
            issuer: self.issuer,
            client_id: self.client_id,
            client_secret: self.client_secret,
            scopes: self.scopes,
            redirect_uris: self.redirect_uris,
            allowed_email_domains: self.allowed_email_domains,
            allow_signup: self.allow_signup,
            default_org_id: self.default_org_id,
            default_role_id: self.default_role_id,
            enabled: self.enabled,
        }
    }
}

/// List the sign-in providers of this tenant.
///
/// No sign-in needed. Lists the enabled providers for "Sign in with …" buttons; start with
/// `POST /api/v1/auth/oidc/{slug}/start`. Off unless the server turns it on (`AUTOXIDE_AUTH_OIDC`).
/// Newest first unless `order=asc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/oidc/providers",
    public,
    operation_id = "list_public_oidc_providers",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of the enabled providers, newest first.", body = Page<PublicProviderResponse>),
        (status = 404, description = "Outside sign-in is off on this server; code `auth.oidc_disabled`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_public_providers(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    Query(page): Query<PageQuery>,
) -> Result<Page<PublicProviderResponse>, Error> {
    let page = PageRequest::try_from(page)?;
    let providers = state.oidc.public_providers(&tenant, &page).await?;
    Ok(providers.map(|row| PublicProviderResponse {
        id: row.id,
        slug: row.slug,
        kind: row.kind,
        name: row.name,
    }))
}

/// Start signing in with a provider.
///
/// No sign-in needed. Returns the provider's address to open in the browser (with PKCE, `state`
/// and `nonce` kept on the server for 10 minutes). The provider comes back to `redirect_uri`
/// with `code` and `state`; finish with `POST /api/v1/auth/oidc/{slug}/callback`.
#[endpoint(
    post,
    path = "/oidc/{slug}/start",
    public,
    operation_id = "start_oidc_sign_in",
    params(("slug" = String, Path, description = "Slug of the provider.")),
    request_body = StartRequest,
    responses(
        (status = 200, description = "Open `authorization_url` in the browser.", body = Data<StartResponse>),
        (status = 404, description = "Outside sign-in is off (code `auth.oidc_disabled`), or no enabled provider has this slug (code `auth.oidc_provider_not_found`).", body = Problem),
        (status = 422, description = "`redirect_uri` is not in the provider's list (code `auth.oidc_redirect_not_allowed`), or the body is invalid.", body = Problem),
        (status = 503, description = "The provider could not be reached; code `auth.oidc_provider_unavailable`.", body = Problem),
    )
)]
async fn start_oidc(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    Path(slug): Path<String>,
    ValidJson(input): ValidJson<StartRequest>,
) -> Result<Data<StartResponse>, Error> {
    let started =
        state.oidc.start(&tenant, &slug, &input.redirect_uri, None, input.bind_browser).await?;
    Ok(Data { data: started.into() })
}

/// Finish signing in with a provider.
///
/// No sign-in needed; the `state` names the tenant. The `state` works once. Answers like
/// `POST /api/v1/auth/login`: tokens, or 202 with an `mfa_token` when two-step sign-in is on. An
/// existing account is linked only when both it and the provider have verified the email.
#[endpoint(
    post,
    path = "/oidc/{slug}/callback",
    public,
    operation_id = "finish_oidc_sign_in",
    params(("slug" = String, Path, description = "Slug of the provider.")),
    request_body = CallbackRequest,
    responses(
        (status = 200, description = "Signed in.", body = Data<TokenResponse>),
        (status = 202, description = "A code is needed; continue with `POST /api/v1/auth/login/mfa`.", body = Data<MfaChallengeResponse>),
        (status = 400, description = "The `state` is unknown, used or expired, or `browser_secret` does not match (`reason` `browser`), or the provider was changed meanwhile (`reason` `provider_changed`); code `auth.oidc_state_invalid`. Start again.", body = Problem),
        (status = 401, description = "The provider's answer is not valid (signature, issuer, audience, expiry, nonce, a `sub` longer than 255 or an email longer than 254 bytes); code `auth.oidc_token_invalid`, `reason` says which.", body = Problem),
        (status = 403, description = "The provider has not verified the email (code `auth.oidc_email_unverified`), its domain is not allowed (code `auth.oidc_email_domain_not_allowed`), nobody may create an account this way (code `auth.oidc_signup_closed`), the tenant is read-only and a new account would be created or an existing account linked (code `tenant_read_only`), the provider gives new accounts a role that the person who configured it cannot give now (code `auth.oidc_default_role_unavailable`; an administrator saves the provider again), the account is disabled (code `auth.user_disabled`), or it must sign in with its passkey (code `auth.passkey_required`, see `POST /api/v1/auth/login`).", body = Problem),
        (status = 404, description = "Outside sign-in is off (code `auth.oidc_disabled`), or no enabled provider has this slug (code `auth.oidc_provider_not_found`).", body = Problem),
        (status = 409, description = "An account has this email but one side has not verified it; code `auth.oidc_link_required`. Sign in the usual way and link the provider in the account.", body = Problem),
        (status = 422, description = "The body is missing a field.", body = Problem),
        (status = 503, description = "The provider could not be reached; code `auth.oidc_provider_unavailable`.", body = Problem),
    )
)]
async fn finish_oidc(
    State(state): State<Arc<HttpState>>,
    OptionalTenant(tenant): OptionalTenant,
    Path(slug): Path<String>,
    headers: Headers,
    ValidJson(input): ValidJson<CallbackRequest>,
) -> Result<WithStatus, Error> {
    let user_agent = super::user_agent_of(&headers);
    let secret = input.browser_secret.as_deref();
    let (tenant, outcome) = state
        .oidc
        .callback(tenant.as_ref(), &slug, &input.code, &input.state, secret, user_agent)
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

/// List the outside sign-ins linked to your account.
///
/// Any signed-in user, for their own account. Newest first unless `order=asc`; paged with
/// `limit` / `cursor`.
#[endpoint(
    get,
    path = "/me/identities",
    signed_in,
    operation_id = "list_my_identities",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of your linked sign-ins, newest first.", body = Page<IdentityResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_my_identities(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<IdentityResponse>, Error> {
    let page = PageRequest::try_from(page)?;
    let linked = state.oidc.identities(&tenant, principal.user_id(), &page).await?;
    Ok(linked.map(Into::into))
}

/// Start linking a provider to your account.
///
/// Needs a session (not an API key) and your current password or a `reauth_token`. Then open
/// `authorization_url` and finish with `POST /api/v1/auth/me/identities/{slug}/callback`.
#[endpoint(
    post,
    path = "/me/identities/{slug}/start",
    signed_in,
    operation_id = "start_identity_link",
    params(("slug" = String, Path, description = "Slug of the provider.")),
    request_body = LinkStartRequest,
    responses(
        (status = 200, description = "Open `authorization_url` in the browser.", body = Data<StartResponse>),
        (status = 400, description = "The current password is wrong; code `auth.wrong_password`.", body = Problem),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key (code `auth.session_required`), the `reauth_token` is not valid (code `auth.reauth_token_invalid`), or the account signed up by itself and its email is not confirmed yet (code `auth.email_verification_required`).", body = Problem),
        (status = 404, description = "Outside sign-in is off (code `auth.oidc_disabled`), or no enabled provider has this slug (code `auth.oidc_provider_not_found`).", body = Problem),
        (status = 422, description = "`redirect_uri` is not in the provider's list (code `auth.oidc_redirect_not_allowed`), or the body is invalid.", body = Problem),
        (status = 429, description = "Too many wrong passwords; code `auth.login_throttled`.", body = Problem),
        (status = 503, description = "The provider could not be reached; code `auth.oidc_provider_unavailable`.", body = Problem),
    )
)]
async fn start_identity_link(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(slug): Path<String>,
    ValidJson(input): ValidJson<LinkStartRequest>,
) -> Result<Data<StartResponse>, Error> {
    super::require_session(&principal)?;
    state.oidc.require_enabled()?;
    let confirm = super::confirm(&input.current_password, input.reauth_token.as_deref())?;
    // Tài khoản chờ xác minh email: từ chối trước bước xác nhận lại (lần quyết định khi gắn liên kết, dưới khoá dòng).
    crate::pending_registration::refuse_pending(&tenant, principal.user_id()).await?;
    confirm.check(&state.sessions, &tenant, principal.user_id()).await?;
    let user = Some(principal.user_id());
    let started =
        state.oidc.start(&tenant, &slug, &input.redirect_uri, user, input.bind_browser).await?;
    Ok(Data { data: started.into() })
}

/// Finish linking a provider to your account.
///
/// Needs the same session that started it. The `state` works once.
#[endpoint(
    post,
    path = "/me/identities/{slug}/callback",
    signed_in,
    operation_id = "finish_identity_link",
    params(("slug" = String, Path, description = "Slug of the provider.")),
    request_body = CallbackRequest,
    responses(
        (status = 201, description = "Linked; you can now sign in with this provider.", body = Data<IdentityResponse>),
        (status = 400, description = "The `state` is unknown, used, expired or not yours, or the provider was changed meanwhile (`reason` `provider_changed`); code `auth.oidc_state_invalid`.", body = Problem),
        (status = 401, description = "Not signed in, or the provider's answer is not valid (code `auth.oidc_token_invalid`).", body = Problem),
        (status = 403, description = "Called with an API key (code `auth.session_required`), the email domain is not allowed (code `auth.oidc_email_domain_not_allowed`), the account is disabled (code `auth.user_disabled`), or the account signed up by itself and its email is not confirmed yet (code `auth.email_verification_required`).", body = Problem),
        (status = 404, description = "Outside sign-in is off (code `auth.oidc_disabled`), or no enabled provider has this slug (code `auth.oidc_provider_not_found`).", body = Problem),
        (status = 409, description = "This sign-in is linked to another account; code `auth.identity_taken`.", body = Problem),
        (status = 422, description = "The body is missing a field.", body = Problem),
        (status = 503, description = "The provider could not be reached; code `auth.oidc_provider_unavailable`.", body = Problem),
    )
)]
async fn finish_identity_link(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(slug): Path<String>,
    ValidJson(input): ValidJson<CallbackRequest>,
) -> Result<Created<IdentityResponse>, Error> {
    super::require_session(&principal)?;
    let linked = state
        .oidc
        .link_callback(
            &tenant,
            &principal,
            &slug,
            &input.code,
            &input.state,
            input.browser_secret.as_deref(),
        )
        .await?;
    Ok(Created::new("/auth/me/identities", IdentityResponse::from(linked)))
}

/// Remove an outside sign-in from your account.
///
/// Needs a session (not an API key). Your last way to sign in cannot be removed: set a password
/// or add a passkey first.
#[endpoint(
    delete,
    path = "/me/identities/{id}",
    signed_in,
    operation_id = "delete_my_identity",
    params(("id" = Uuid, Path, description = "Id of the linked sign-in.")),
    responses(
        (status = 204, description = "Removed."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key; code `auth.session_required`.", body = Problem),
        (status = 404, description = "You have no linked sign-in with this id; code `auth.identity_not_found`.", body = Problem),
        (status = 409, description = "It is your last way to sign in; code `auth.identity_last_method`.", body = Problem),
    )
)]
async fn delete_my_identity(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    super::require_session(&principal)?;
    state.oidc.unlink(&tenant, principal.user_id(), id).await?;
    Ok(NoContent)
}

/// List the sign-in providers of this tenant, for administrators.
///
/// Requires `auth.oidc.read`. Includes disabled providers; never the client secrets. Newest first
/// unless `order=asc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/oidc-providers",
    permission = "auth.oidc.read",
    operation_id = "list_oidc_providers",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of providers, newest first.", body = Page<ProviderResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.oidc.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_oidc_providers(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<ProviderResponse>, Error> {
    principal.require(&OIDC_READ)?;
    let page = PageRequest::try_from(page)?;
    let rows = state.oidc.providers.page(&tenant, false, &page).await?;
    Ok(rows.map(Into::into))
}

/// Add a sign-in provider to this tenant.
///
/// Requires `auth.oidc.manage` and a signed-in session (not an API key). Register the application at the provider first and list the
/// interface's callback pages in `redirect_uris`. The client secret is stored encrypted and never
/// shown again.
#[endpoint(
    post,
    path = "/oidc-providers",
    permission = "auth.oidc.manage",
    operation_id = "create_oidc_provider",
    request_body = ProviderRequest,
    responses(
        (status = 201, description = "The provider was added.", body = Data<ProviderResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.oidc.manage` (code `permission_denied`), the request used an API key (code `auth.session_required`), you entered this tenant through a delegation or support access (code `auth.home_account_required`), or the default role has permissions you do not have as widely as it would cover (code `auth.role_beyond_you`; `errors` names `default_role_id`).", body = Problem),
        (status = 409, description = "Another provider has this slug; code `auth.oidc_slug_taken`.", body = Problem),
        (status = 422, description = "A value is invalid, e.g. an issuer on a private network; see `errors`.", body = Problem),
    )
)]
async fn create_oidc_provider(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ProviderRequest>,
) -> Result<Created<ProviderResponse>, Error> {
    principal.require(&OIDC_MANAGE)?;
    let oidc = &state.oidc;
    let row = oidc.providers.create(&tenant, &principal, &oidc.client, input.into_new()).await?;
    let path = format!("/auth/oidc-providers/{}", row.id);
    Ok(Created::new(path, ProviderResponse::from(row)))
}

/// Get a sign-in provider of this tenant.
///
/// Requires `auth.oidc.read`.
#[endpoint(
    get,
    path = "/oidc-providers/{id}",
    permission = "auth.oidc.read",
    operation_id = "get_oidc_provider",
    params(("id" = Uuid, Path, description = "Id of the provider.")),
    responses(
        (status = 200, description = "The provider.", body = Data<ProviderResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.oidc.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No provider has this id; code `auth.oidc_provider_not_found`.", body = Problem),
    )
)]
async fn get_oidc_provider(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ProviderResponse>, Error> {
    principal.require(&OIDC_READ)?;
    Ok(Data { data: state.oidc.providers.get(&tenant, id).await?.into() })
}

/// Change a sign-in provider of this tenant.
///
/// Requires `auth.oidc.manage` and a signed-in session (not an API key). Fields left out stay as they are; `null` clears `issuer`,
/// `allowed_email_domains`, `default_org_id` or `default_role_id`. `slug`, `kind` and `realm`
/// cannot change.
///
/// An account link is valid only with the `issuer` and `client_id` that created it. Changing either removes every
/// account link to the provider (`removed_links` in the answer) and ends sign-ins in progress: people are linked
/// again as at a first sign-in, and those who signed in only with it may have to reset their password by email (not
/// possible for staff while `auth.sso_only` is on). To move without a gap, add a second provider first.
#[endpoint(
    patch,
    path = "/oidc-providers/{id}",
    permission = "auth.oidc.manage",
    operation_id = "update_oidc_provider",
    params(("id" = Uuid, Path, description = "Id of the provider.")),
    request_body = ProviderPatch,
    responses(
        (status = 200, description = "The changed provider; `removed_links` when `issuer` or `client_id` changed.", body = Data<ProviderResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.oidc.manage` (code `permission_denied`), the request used an API key (code `auth.session_required`), you entered this tenant through a delegation or support access (code `auth.home_account_required`), or the default role has permissions you do not have as widely as it would cover (code `auth.role_beyond_you`; `errors` names `default_role_id`).", body = Problem),
        (status = 404, description = "No provider has this id; code `auth.oidc_provider_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn update_oidc_provider(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ProviderPatch>,
) -> Result<Data<ProviderResponse>, Error> {
    principal.require(&OIDC_MANAGE)?;
    let oidc = &state.oidc;
    let row =
        oidc.providers.update(&tenant, &principal, &oidc.client, id, input.into_changes()).await?;
    Ok(Data { data: row.into() })
}

/// Remove a sign-in provider from this tenant.
///
/// Requires `auth.oidc.manage`. Every account link to it goes too; people who signed in only
/// with it reset their password by email.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/oidc-providers/{id}",
    permission = "auth.oidc.manage", approval = "agent",
    operation_id = "delete_oidc_provider",
    params(("id" = Uuid, Path, description = "Id of the provider.")),
    responses(
        (status = 204, description = "Removed."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.oidc.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No provider has this id; code `auth.oidc_provider_not_found`.", body = Problem),
    )
)]
async fn delete_oidc_provider(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.require(&OIDC_MANAGE)?;
    state.oidc.providers.delete(&tenant, &principal, id).await?;
    Ok(NoContent)
}
