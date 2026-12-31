//! Endpoint tài khoản dịch vụ: tạo, xem, đổi tên / khoá, xoá, và API key của nó. Role gán qua
//! `PUT /users/{id}/memberships`; thu hồi key qua `DELETE /all-api-keys/{id}` (dùng lại, không lặp endpoint).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use super::api_keys::{ApiKeyResponse, CreatedApiKeyResponse};
use crate::api::User;
use crate::api_key::NewApiKey;
use crate::service_account::ServiceAccountChanges;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        list_service_accounts,
        create_service_account,
        get_service_account,
        update_service_account,
        delete_service_account,
        list_service_account_api_keys,
        create_service_account_api_key
    ]
}

/// A service account: an identity that is not a person. It never signs in and has no password, email or other
/// personal data; it acts only through its API keys, with the roles it was given. Its id is a user id: give it roles
/// with `PUT /api/v1/auth/users/{id}/memberships`.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ServiceAccountResponse {
    id: Uuid,
    /// What the service account is for.
    #[schema(example = "billing sync")]
    name: String,
    /// When it was disabled; `null` while it is active. Disabling revoked all its API keys.
    disabled_at: Option<Timestamp>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl From<User> for ServiceAccountResponse {
    fn from(user: User) -> Self {
        ServiceAccountResponse {
            id: user.id,
            name: user.name,
            disabled_at: user.disabled_at,
            created_at: user.created_at,
            updated_at: user.updated_at,
        }
    }
}

/// A service account to create.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateServiceAccountRequest {
    /// What the service account is for, 1 to 200 characters.
    #[schema(example = "billing sync")]
    pub(crate) name: String,
}

/// Changes to a service account. Omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateServiceAccountRequest {
    /// New name, 1 to 200 characters.
    pub(crate) name: Option<String>,
    /// `true` disables the service account and revokes all its API keys at once; `false` enables it (its old keys do
    /// not come back: create new ones).
    pub(crate) disabled: Option<bool>,
}

/// An API key to create for a service account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateServiceAccountKeyRequest {
    /// What the key is for, 1 to 100 characters.
    #[schema(example = "billing sync, production")]
    name: String,
    /// Permissions the key may use: at least one, each held both by the service account (through its roles) and by
    /// you. The key never has more than the service account has at the moment of the request.
    #[schema(example = json!(["notes.read"]))]
    permissions: Vec<String>,
    /// Bind the key to an organization unit you work in: it then acts only on data of that unit and the units below
    /// it. Omit for the whole tenant.
    org_id: Option<Uuid>,
    /// When the key stops working (RFC 3339, in the future, at most `AUTOXIDE_AUTH_API_KEY_MAX_DAYS` days ahead —
    /// 365 by default). Omit for that longest lifetime: every key expires.
    expires_at: Option<Timestamp>,
    /// IP addresses or ranges the key may be used from, at most 50. Omit for any address.
    #[serde(default)]
    #[schema(example = json!(["203.0.113.0/24"]))]
    allowed_ips: Vec<String>,
    /// YOUR current password (the person creating the key): a stolen access token alone must not create a key. Or
    /// confirm with `totp_code`, a passkey (`passkey_ceremony_id` and `passkey_credential`) or a `reauth_token`
    /// instead — exactly one of them.
    #[serde(default)]
    #[schema(write_only)]
    current_password: String,
    /// A code from your authenticator app, instead of the password.
    #[schema(example = "123456")]
    totp_code: Option<String>,
    /// One of your passkeys, instead of the password: see `POST /api/v1/auth/api-keys`.
    passkey_ceremony_id: Option<Uuid>,
    /// The browser's `AuthenticationResponseJSON` for `passkey_ceremony_id`.
    #[schema(value_type = Option<Object>)]
    passkey_credential: Option<serde_json::Value>,
    /// A confirmation token from `POST /api/v1/auth/me/reauth`, instead of the password.
    #[schema(write_only)]
    reauth_token: Option<String>,
}

impl From<CreateServiceAccountKeyRequest> for NewApiKey {
    fn from(input: CreateServiceAccountKeyRequest) -> Self {
        NewApiKey {
            // Service đặt lại thành `service`: key của tài khoản dịch vụ luôn loại đó.
            kind: autoxide_kernel::access::ActorKind::Service,
            name: input.name,
            permissions: input.permissions,
            org_id: input.org_id,
            expires_at: input.expires_at,
            allowed_ips: input.allowed_ips,
            current_password: input.current_password,
            records: None,
            second_factor: super::api_keys::second_factor(
                input.totp_code,
                input.passkey_ceremony_id,
                input.passkey_credential,
                input.reauth_token,
            ),
        }
    }
}

/// List the service accounts.
///
/// Requires `auth.service_accounts.read`. Newest first unless `order=asc`. Service accounts are not in
/// `GET /api/v1/auth/users`.
#[endpoint(
    get,
    path = "/service-accounts",
    permission = "auth.service_accounts.read",
    operation_id = "list_service_accounts",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of service accounts.", body = Page<ServiceAccountResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.service_accounts.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_service_accounts(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<ServiceAccountResponse>, Error> {
    principal.require(&crate::permissions::SERVICE_ACCOUNTS_READ)?;
    let page = PageRequest::try_from(query)?;
    let page = state.service_accounts().list(&tenant, &principal, &page).await?;
    Ok(page.map(ServiceAccountResponse::from))
}

/// Create a service account.
///
/// Requires `auth.service_accounts.manage`. It starts with no role: give it roles with
/// `PUT /api/v1/auth/users/{id}/memberships` (never `admin` or a role that requires two-step sign-in), then create an
/// API key with `POST /api/v1/auth/service-accounts/{id}/api-keys`. At most 50 per tenant.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    post,
    path = "/service-accounts",
    permission = "auth.service_accounts.manage", approval = "agent",
    operation_id = "create_service_account",
    request_body = CreateServiceAccountRequest,
    responses(
        (status = 201, description = "The service account was created.", body = Data<ServiceAccountResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.service_accounts.manage` (code `permission_denied`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 409, description = "The tenant already has 50 service accounts; code `auth.service_account_limit`.", body = Problem),
        (status = 422, description = "`name` is not 1 to 200 characters; see `errors`.", body = Problem),
    )
)]
async fn create_service_account(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateServiceAccountRequest>,
) -> Result<Created<ServiceAccountResponse>, Error> {
    principal.require(&crate::permissions::SERVICE_ACCOUNTS_MANAGE)?;
    let account = state.service_accounts().create(&tenant, &principal, input.name).await?;
    Ok(Created::new(format!("/auth/service-accounts/{}", account.id), account.into()))
}

/// Get a service account.
///
/// Requires `auth.service_accounts.read`. Its roles: `GET /api/v1/auth/users/{id}/memberships`.
#[endpoint(
    get,
    path = "/service-accounts/{id}",
    permission = "auth.service_accounts.read",
    operation_id = "get_service_account",
    params(("id" = Uuid, Path, description = "Id of the service account.")),
    responses(
        (status = 200, description = "The service account.", body = Data<ServiceAccountResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.service_accounts.read` (code `permission_denied`), or your API key is bound to a unit and the account does not have all its roles there (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No service account has this id; code `auth.service_account_not_found`.", body = Problem),
    )
)]
async fn get_service_account(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<ServiceAccountResponse>, Error> {
    principal.require(&crate::permissions::SERVICE_ACCOUNTS_READ)?;
    let account = state.service_accounts().get(&tenant, &principal, id).await?;
    Ok(Tagged { version: account.updated_at, data: account.into() })
}

/// Rename, disable or enable a service account.
///
/// Requires `auth.service_accounts.manage`, and every permission the service account has. Disabling revokes all its
/// API keys at once (they stop working at the next request); enabling it again does not bring them back.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    patch,
    path = "/service-accounts/{id}",
    permission = "auth.service_accounts.manage", approval = "agent",
    operation_id = "update_service_account",
    params(("id" = Uuid, Path, description = "Id of the service account."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdateServiceAccountRequest,
    responses(
        (status = 200, description = "The service account after the change.", body = Data<ServiceAccountResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.service_accounts.manage` (code `permission_denied`), or the service account has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No service account has this id; code `auth.service_account_not_found`.", body = Problem),
        (status = 409, description = "Your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn update_service_account(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateServiceAccountRequest>,
) -> Result<Tagged<ServiceAccountResponse>, Error> {
    principal.require(&crate::permissions::SERVICE_ACCOUNTS_MANAGE)?;
    let changes = ServiceAccountChanges { name: input.name, disabled: input.disabled };
    let expected = if_match.expected()?;
    let account =
        state.service_accounts().update(&tenant, &principal, id, changes, expected).await?;
    Ok(Tagged { version: account.updated_at, data: account.into() })
}

/// Delete a service account with its API keys and roles.
///
/// Requires `auth.service_accounts.manage`, and every permission the service account has. Its keys stop working at
/// once; records it made stay, and modules that keep data about users delete theirs shortly after. This cannot be
/// undone; to only stop it, disable it with `PATCH /api/v1/auth/service-accounts/{id}`.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/service-accounts/{id}",
    permission = "auth.service_accounts.manage", approval = "agent",
    operation_id = "delete_service_account",
    params(("id" = Uuid, Path, description = "Id of the service account."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the record is deleted only if nobody changed it since; otherwise `412`.")),
    responses(
        (status = 204, description = "The service account was deleted."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.service_accounts.manage` (code `permission_denied`), or the service account has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No service account has this id; code `auth.service_account_not_found`.", body = Problem),
        (status = 409, description = "Your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Read it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_service_account(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.require(&crate::permissions::SERVICE_ACCOUNTS_MANAGE)?;
    let expected = if_match.expected()?;
    state.service_accounts().delete(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// List the API keys of a service account.
///
/// Requires `auth.service_accounts.read`. Newest first unless `order=asc`; secrets are never listed. Revoke one with
/// `DELETE /api/v1/auth/all-api-keys/{id}`.
#[endpoint(
    get,
    path = "/service-accounts/{id}/api-keys",
    permission = "auth.service_accounts.read",
    operation_id = "list_service_account_api_keys",
    params(("id" = Uuid, Path, description = "Id of the service account."), PageQuery),
    responses(
        (status = 200, description = "One page of its keys.", body = Page<ApiKeyResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.service_accounts.read` (code `permission_denied`), or your API key is bound to a unit and the account does not have all its roles there (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No service account has this id; code `auth.service_account_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_service_account_api_keys(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Page<ApiKeyResponse>, Error> {
    principal.require(&crate::permissions::SERVICE_ACCOUNTS_READ)?;
    let page = PageRequest::try_from(query)?;
    state.service_accounts().get(&tenant, &principal, id).await?;
    let page = state.api_keys.list(&tenant, id, &page).await?;
    Ok(page.map(ApiKeyResponse::from))
}

/// Create an API key for a service account.
///
/// Requires `auth.service_accounts.manage`, a signed-in session (an API key cannot create keys) that confirmed it is
/// you recently (step-up, `POST /api/v1/auth/me/reauth`), and every permission the service account has. Confirm with
/// YOUR password or second factor, as for your own keys. The key acts as the service account (`actor_kind` `service`
/// in the audit log), limited to the permissions listed, each held by both of you. The response carries the key
/// itself, shown only once.
#[endpoint(
    post,
    path = "/service-accounts/{id}/api-keys",
    permission = "auth.service_accounts.manage",
    operation_id = "create_service_account_api_key",
    params(("id" = Uuid, Path, description = "Id of the service account.")),
    request_body = CreateServiceAccountKeyRequest,
    responses(
        (status = 201, description = "The key was created; `key` holds the secret.", body = Data<CreatedApiKeyResponse>),
        (status = 400, description = "Your current password is wrong; code `auth.wrong_password`.", body = Problem),
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), the session ended meanwhile (code `auth.session_ended`), the passkey is not one of yours (code `auth.passkey_sign_in_failed`), or the sign-in is not recent enough: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `auth.service_accounts.manage` (code `permission_denied`), the service account has permissions you lack (code `auth.target_has_more_permissions`), it is disabled (code `auth.user_disabled`), the request used an API key (code `auth.api_key_cannot_create_keys`), or the account signed up by itself and its email is not confirmed yet (code `auth.email_verification_required`).", body = Problem),
        (status = 404, description = "No service account has this id; code `auth.service_account_not_found`.", body = Problem),
        (status = 409, description = "The service account has too many keys; code `auth.api_key_limit`. Or your own access was reduced while the command ran, so no key was made: send it again, with a new confirmation if you sent a one-time one (code `auth.access_changed`).", body = Problem),
        (status = 422, description = "A value is invalid, e.g. a permission the service account or you do not have (`not_granted`); see `errors`.", body = Problem),
        (status = 429, description = "Too many wrong passwords (code `auth.login_throttled`) or codes (code `auth.mfa_locked`). Wait the number of seconds in the `Retry-After` header.", body = Problem),
    )
)]
async fn create_service_account_api_key(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CreateServiceAccountKeyRequest>,
) -> Result<Created<CreatedApiKeyResponse>, Error> {
    principal.require(&crate::permissions::SERVICE_ACCOUNTS_MANAGE)?;
    let created =
        state.api_keys.create_for_service_account(&tenant, &principal, id, input.into()).await?;
    let path = format!("/auth/service-accounts/{id}/api-keys/{}", created.key.id);
    Ok(Created::new(path, created.into()))
}
