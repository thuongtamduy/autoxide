//! Quản trị nhà cung cấp đăng nhập của khách (`/oidc-providers…`). Luồng đăng nhập và liên kết của chính chủ: `oidc.rs`.

use std::sync::Arc;

use autoxide_kernel::access::{Principal, Realm};
use autoxide_kernel::error::{Error, ErrorKind};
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
use super::oidc::present;
use crate::oidc::provider::{NewProvider, Provider, ProviderChanges, UpdatedProvider};
use crate::permissions::{OIDC_MANAGE, OIDC_READ};

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        list_oidc_providers,
        create_oidc_provider,
        get_oidc_provider,
        update_oidc_provider,
        delete_oidc_provider
    ]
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
    /// Who answers for `issuer` and `client_id`: the person who set them, or confirmed them last (`confirm_source`).
    /// `null`: nobody now. Accounts linked by email or created by the provider open only while this person has every
    /// permission of the account.
    configured_by: Option<Uuid>,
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
            configured_by: row.configured_by,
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
    /// `true`: you checked the stored `issuer` and `client_id` and answer for them from now on (needs `If-Match`). Setting
    /// a new `issuer` or `client_id` while sending both (Google: `client_id`) makes you answer for them without it.
    #[serde(default)]
    confirm_source: bool,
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
            confirm_source: self.confirm_source,
        }
    }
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
        (status = 403, description = "Missing permission `auth.oidc.manage` (code `permission_denied`), the request used an API key (code `auth.session_required`), you entered this tenant through support access (code `auth.home_account_required`), or the default role has permissions you do not have as widely as it would cover (code `auth.role_beyond_you`; `errors` names `default_role_id`), or the default unit is not active (code `org_frozen`).", body = Problem),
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
) -> Result<Tagged<ProviderResponse>, Error> {
    principal.require(&OIDC_READ)?;
    let row = state.oidc.providers.get(&tenant, id).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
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
///
/// `configured_by` is the person who answers for `issuer` and `client_id`. When that is not you, renaming the provider,
/// replacing its secret, turning `allow_signup` off or turning the provider off keeps them; any other change needs
/// `confirm_source: true`, which makes it you; so does changing `issuer` or `client_id` while sending both.
#[endpoint(
    patch,
    path = "/oidc-providers/{id}",
    permission = "auth.oidc.manage",
    operation_id = "update_oidc_provider",
    params(
        ("id" = Uuid, Path, description = "Id of the provider."),
        ("If-Match" = Option<String>, Header, description = "The `ETag` you read. The provider changed since then: 412, nothing is changed. Required with `confirm_source`, where `*` is not enough: 428."),
    ),
    request_body = ProviderPatch,
    responses(
        (status = 200, description = "The changed provider; `removed_links` when `issuer` or `client_id` changed.", body = Data<ProviderResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.oidc.manage` (code `permission_denied`), the request used an API key (code `auth.session_required`), you entered this tenant through support access (code `auth.home_account_required`), or the default role has permissions you do not have as widely as it would cover (code `auth.role_beyond_you`; `errors` names `default_role_id`), or the default unit is not active (code `org_frozen`).", body = Problem),
        (status = 404, description = "No provider has this id; code `auth.oidc_provider_not_found`.", body = Problem),
        (status = 412, description = "The provider changed since the `ETag` in `If-Match`; code `precondition_failed`. Get it again.", body = Problem),
        (status = 422, description = "A value is invalid, or the change needs `confirm_source` because someone else answers for `issuer` and `client_id`; see `errors`.", body = Problem),
        (status = 428, description = "`confirm_source` without an `ETag` in `If-Match`; code `auth.oidc_confirm_needs_version`.", body = Problem),
    )
)]
async fn update_oidc_provider(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    if_match: IfMatch,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ProviderPatch>,
) -> Result<Tagged<ProviderResponse>, Error> {
    principal.require(&OIDC_MANAGE)?;
    let expected = provider_version(if_match, input.confirm_source)?;
    let (oidc, changes) = (&state.oidc, input.into_changes());
    let updated =
        oidc.providers.update(&tenant, &principal, &oidc.client, id, expected, changes).await?;
    Ok(Tagged { version: updated.provider.updated_at, data: updated.into() })
}

/// Phiên bản nhà cung cấp mà lệnh sửa đòi. Bảo lãnh nơi phát đang lưu (`confirm`): phải nói rõ đã đọc bản nào (`*` không đủ),
/// không thì bảo lãnh cả nơi người khác vừa đổi sang.
pub(crate) fn provider_version(
    if_match: IfMatch,
    confirm: bool,
) -> Result<Option<Timestamp>, Error> {
    match if_match {
        IfMatch::Any | IfMatch::Missing if confirm => Err(Error::new(
            ErrorKind::PreconditionRequired,
            "auth.oidc_confirm_needs_version",
            "Confirming a provider needs the exact version you checked: read the provider, then send its \
             `ETag` in `If-Match` (MCP: `version`), not `*`.",
        )),
        if_match => if_match.expected(),
    }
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
    params(
        ("id" = Uuid, Path, description = "Id of the provider."),
        ("If-Match" = Option<String>, Header, description = "The `ETag` you read. The provider changed since then: 412, nothing is removed."),
    ),
    responses(
        (status = 204, description = "Removed."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.oidc.manage` (code `permission_denied`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No provider has this id; code `auth.oidc_provider_not_found`.", body = Problem),
        (status = 412, description = "The provider changed since the `ETag` in `If-Match`; code `precondition_failed`. Get it again.", body = Problem),
    )
)]
async fn delete_oidc_provider(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    if_match: IfMatch,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    // Nhà cung cấp là của cả khách (tạo, sửa chỉ phiên làm được): key gắn đơn vị không xoá được.
    crate::role::require_whole_tenant(&principal, &OIDC_MANAGE)?;
    state.oidc.providers.delete(&tenant, &principal, id, if_match.expected()?).await?;
    Ok(NoContent)
}
