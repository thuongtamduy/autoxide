//! Endpoint người dùng: quản trị viên tạo và quản lý tài khoản; người lạ tự đăng ký
//! khi được bật.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Accepted, Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Masked, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use crate::antispam::{Form, FormProof};
use crate::api::User;
use crate::permissions::{USERS_MANAGE, USERS_READ};
use crate::role::RoleService;
use crate::user::{AccountFacts, NewUser, UserChanges, UserService, UserStatus};

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![list_users, create_user, get_user, update_user, request_registration, set_user_password]
        // Nhân sự xoá tài khoản theo yêu cầu xoá dữ liệu của người đó: có hạn luật định, nên chạy cả khi khách chỉ đọc
        // (Luật 91/2025/QH15 Điều 4 khoản 1).
        .merge(routes![delete_user].allowed_while_read_only())
}

/// The first password of an account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetPasswordRequest {
    /// 15 to 128 characters, not a common or breached password.
    #[schema(write_only)]
    password: String,
}

/// A user account. Never includes the password.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UserResponse {
    id: Uuid,
    /// Normalized email: lower case, no surrounding spaces. Unique. Another user's email is
    /// masked (`a•••@example.com`) without `auth.read_personal`.
    #[schema(example = "ada@example.com", extensions(("x-data-class" = json!("personal"))))]
    email: String,
    /// Display name.
    #[schema(example = "Ada Lovelace")]
    name: String,
    /// `person`, or `service` for a service account: no password, email or sign-in; manage it at
    /// `/api/v1/auth/service-accounts/{id}`.
    #[schema(example = "person")]
    kind: String,
    /// When the account was disabled; `null` while it is active. A disabled account
    /// cannot sign in or use its tokens.
    disabled_at: Option<Timestamp>,
    /// When the owner confirmed `email` through a verification mail; `null` while it
    /// is not verified.
    email_verified_at: Option<Timestamp>,
    /// Whether the account has a password. Without one it signs in with a passkey; its owner
    /// sets a first password through `POST /api/v1/auth/password-reset`, an administrator
    /// with `POST /api/v1/auth/users/{id}/password`.
    has_password: bool,
    /// Whether two-step sign-in (an authenticator app) is on.
    mfa_enabled: bool,
    /// When the user last started a session (sign-in, password change); `null` if not since
    /// this field exists.
    last_sign_in_at: Option<Timestamp>,
    /// The user's roles, by name. Only with `include=roles` on the user list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    roles: Option<Vec<UserRole>>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

/// A role a user holds.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct UserRole {
    id: Uuid,
    #[schema(example = "editor")]
    name: String,
}

impl UserResponse {
    fn new(
        principal: &Principal,
        personal: bool,
        user: User,
        facts: AccountFacts,
        roles: Option<Vec<UserRole>>,
    ) -> Self {
        // Che ở bước dựng câu trả lời dùng chung cho REST và tool MCP.
        let email = email_for(principal, personal, user.id, user.email);
        UserResponse {
            id: user.id,
            email,
            name: user.name,
            kind: if user.service_account { "service" } else { "person" }.to_owned(),
            disabled_at: user.disabled_at,
            email_verified_at: user.email_verified_at,
            has_password: facts.has_password,
            mfa_enabled: facts.mfa_enabled,
            last_sign_in_at: facts.last_sign_in_at,
            roles,
            created_at: user.created_at,
            updated_at: user.updated_at,
        }
    }
}

/// Dựng câu trả lời cho một trang người dùng: dữ kiện tài khoản (và role khi `with_roles`)
/// lấy theo lô cho cả trang — không gọi một lần cho mỗi người (đề bài giao diện B1).
pub(crate) async fn describe_page(
    users: &UserService,
    roles: &RoleService,
    tenant: &TenantContext,
    principal: &Principal,
    page: Page<User>,
    with_roles: bool,
) -> Result<Page<UserResponse>, Error> {
    let personal = sees_personal(principal)?;
    let ids: Vec<Uuid> = page.data.iter().map(|user| user.id).collect();
    let facts = users.facts(tenant, &ids).await?;
    let mut names =
        if with_roles { roles.names_of_users(tenant, &ids).await? } else { Default::default() };
    Ok(page.map(|user| {
        let found = facts.get(&user.id).copied().unwrap_or_default();
        let held = with_roles.then(|| {
            let held = names.remove(&user.id).unwrap_or_default();
            held.into_iter().map(|(id, name)| UserRole { id, name }).collect()
        });
        UserResponse::new(principal, personal, user, found, held)
    }))
}

/// Như [`describe_page`], cho một tài khoản (không kèm role).
pub(crate) async fn describe(
    users: &UserService,
    tenant: &TenantContext,
    principal: &Principal,
    user: User,
) -> Result<UserResponse, Error> {
    let facts = users.facts(tenant, &[user.id]).await?.remove(&user.id).unwrap_or_default();
    // Tài khoản của chính mình không bao giờ che: không hỏi quyền (phiên cũ không bị đòi xác nhận lại vô cớ).
    let personal = user.id == principal.user_id() || sees_personal(principal)?;
    Ok(UserResponse::new(principal, personal, user, facts, None))
}

/// Người xem `principal` có thấy dữ liệu cá nhân của `auth` không che không: `false` khi thiếu
/// `auth.read_personal`; có quyền mà phiên cần xác nhận lại (step-up) thì trả lỗi `step_up_required`, không che lặng lẽ.
pub(crate) fn sees_personal(principal: &Principal) -> Result<bool, Error> {
    principal.sees_personal(&crate::permissions::READ_PERSONAL)
}

/// Service quản trị tài khoản người khác, mượn từ trạng thái của module; REST và tool MCP cùng dùng.
pub(crate) fn user_admin(state: &HttpState) -> crate::user::UserAdmin<'_> {
    crate::user::UserAdmin::new(&state.users, &state.roles, &state.sessions)
}

/// Câu trả lời về tài khoản `owner` có bị che cho người xem `principal` không (ETag biến thể riêng, `version::Masked`).
pub(crate) fn masked_for(principal: &Principal, owner: Uuid) -> Result<bool, Error> {
    Ok(owner != principal.user_id() && !sees_personal(principal)?)
}

/// Email của tài khoản `owner` cho người xem `principal`: đầy đủ khi là chính chủ hay `personal` (kết quả
/// [`sees_personal`]), không thì đã che. Một chỗ cho mọi câu trả lời có email người dùng của `auth`.
pub(crate) fn email_for(
    principal: &Principal,
    personal: bool,
    owner: Uuid,
    email: String,
) -> String {
    if personal || owner == principal.user_id() {
        email
    } else {
        autoxide_kernel::privacy::mask_email(&email)
    }
}

/// Tìm người dùng theo chữ khớp cả email, nên làm lộ email: đòi `auth.read_personal`. Một chỗ cho REST và
/// tool MCP.
pub(crate) fn require_search(principal: &Principal, search: Option<&str>) -> Result<(), Error> {
    if search.is_some_and(|search| !search.trim().is_empty()) {
        principal.require(&crate::permissions::READ_PERSONAL)?;
    }
    Ok(())
}

/// A new account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateUserRequest {
    /// Email; also the sign-in name. Case and surrounding spaces do not matter.
    #[schema(example = "ada@example.com")]
    email: String,
    /// Display name, 1 to 200 characters.
    #[schema(example = "Ada Lovelace")]
    name: String,
    /// 15 to 128 characters, not a common or breached password. When omitted, the account cannot sign in with a password
    /// until one is set.
    #[schema(write_only)]
    password: Option<String>,
}

/// A new account created by its owner.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisterRequest {
    /// Email; also the sign-in name.
    #[schema(example = "ada@example.com")]
    email: String,
    /// Display name, 1 to 200 characters.
    #[schema(example = "Ada Lovelace")]
    name: String,
    /// 15 to 128 characters, not a common or breached password.
    #[schema(write_only)]
    password: String,
    /// `staff` (default; needs self-registration on the server) or `end_user`: an end-user
    /// account of this tenant, without any permission (open unless the tenant turns off
    /// the setting `auth.end_user_registration`).
    #[serde(default)]
    realm: autoxide_kernel::access::Realm,
    /// Form token from `GET /api/v1/antispam/token?scope=auth:registration`, when the server asks for one
    /// (`antispam` in `GET /api/v1/kernel/client-config`). Works once.
    #[validate(length(max = 1024))]
    #[schema(write_only)]
    form_token: Option<String>,
    /// The solution of the challenge that came with the form token (the ALTCHA widget's
    /// payload), when there was one.
    #[validate(length(max = 4096))]
    challenge: Option<String>,
}

/// What `POST /api/v1/auth/registrations` accepted. The same whether the email already had an
/// account or not.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RegistrationResponse {
    /// The email, normalized. A mail went to it: either a link to confirm the new account, or,
    /// when it already had one, a notice to sign in or reset the password.
    #[schema(example = "ada@example.com")]
    email: String,
}

/// Changes to an account. Omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateUserRequest {
    /// New display name, 1 to 200 characters.
    name: Option<String>,
    /// `true` disables the account and signs it out everywhere; `false` enables it.
    disabled: Option<bool>,
}

/// Which users to list.
#[derive(Debug, Default, Deserialize, Validate, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct UserSearchQuery {
    /// Search words: only users whose email or name has every word as the start of one of its words, ignoring
    /// case and accents (`ada` finds `Ada Lovelace` and `ada@example.com`, `jose` finds `José`; `lace` does not
    /// find `Lovelace`). Best matches first (the words as whole words in the order typed, then as word starts in that order, then in any order), then by `order` within each group. Up to 200 characters.
    #[validate(length(max = 200))]
    search: Option<String>,
    /// Only `active` or only `disabled` accounts.
    #[param(inline)]
    status: Option<UserStatusFilter>,
    /// `roles`: add each user's roles (`roles` in each item), in the same request.
    #[param(inline)]
    include: Option<UserInclude>,
}

/// Account state to filter on.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UserStatusFilter {
    Active,
    Disabled,
}

/// Extra data to add to each user of the list.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UserInclude {
    Roles,
}

impl From<UserStatusFilter> for UserStatus {
    fn from(filter: UserStatusFilter) -> Self {
        match filter {
            UserStatusFilter::Active => UserStatus::Active,
            UserStatusFilter::Disabled => UserStatus::Disabled,
        }
    }
}

/// List or search user accounts.
///
/// Requires `auth.users.read`. Newest first unless `order=asc`. Add `search` to find
/// users by words of their email or name (full-text, best matches first), `status` to keep active or disabled
/// ones, `include=roles` to get each user's roles in the same answer. Service accounts are not listed here: see
/// `GET /api/v1/auth/service-accounts`. An API key bound to a unit lists only the users whose roles are all in that
/// unit or below it.
#[endpoint(
    get,
    path = "/users",
    permission = "auth.users.read",
    operation_id = "list_users",
    params(UserSearchQuery, PageQuery),
    responses(
        (status = 200, description = "One page of users.", body = Page<UserResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_users(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(search): Query<UserSearchQuery>,
    Query(query): Query<PageQuery>,
) -> Result<Page<UserResponse>, Error> {
    principal.require(&USERS_READ)?;
    search.check()?;
    let page = PageRequest::try_from(query)?;
    let UserSearchQuery { search, status, include } = search;
    list(&state, &tenant, &principal, search.as_deref(), status, include, &page).await
}

/// Thân của `list_users`; tool MCP cùng gọi hàm này.
pub(crate) async fn list(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    search: Option<&str>,
    status: Option<UserStatusFilter>,
    include: Option<UserInclude>,
    page: &PageRequest,
) -> Result<Page<UserResponse>, Error> {
    principal.require(&USERS_READ)?;
    require_search(principal, search)?;
    let status = status.map(UserStatus::from);
    let page = state.users.list(tenant, principal, search, status, page).await?;
    let with_roles = matches!(include, Some(UserInclude::Roles));
    describe_page(&state.users, &state.roles, tenant, principal, page, with_roles).await
}

/// Create a user account.
///
/// Requires `auth.users.manage`. The account has no role; give it roles with
/// `PUT /api/v1/auth/users/{id}/roles`. A mail asking to confirm the address goes to
/// the new email, in the language of `Accept-Language`.
#[endpoint(
    post,
    path = "/users",
    permission = "auth.users.manage",
    operation_id = "create_user",
    request_body = CreateUserRequest,
    responses(
        (status = 201, description = "The account was created.", body = Data<UserResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 409, description = "An account has this email; code `auth.email_taken`.", body = Problem),
        (status = 422, description = "A value is invalid, e.g. a password that is not 15 to 128 characters (more when the tenant raises `auth.password_min_length`), or is on the list of common or breached passwords or contains the account email, account name, tenant name or service name (field code `common_password`); see `errors`.", body = Problem),
    )
)]
async fn create_user(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    ValidJson(input): ValidJson<CreateUserRequest>,
) -> Result<Created<UserResponse>, Error> {
    // Tài khoản mới chưa ở đơn vị nào, là của cả khách: key gắn đơn vị thì mời người vào đơn vị của nó.
    crate::role::require_whole_tenant(&principal, &USERS_MANAGE)?;
    let input = NewUser { email: input.email, name: input.name, password: input.password };
    let actor = Actor::from(&principal);
    // Có quyền mà phiên cần xác nhận lại: báo TRƯỚC khi ghi (sau commit mới báo thì client gọi lại sẽ ghi hai lần).
    sees_personal(&principal)?;
    let user = state.users.create(&tenant, actor, input).await?;
    state.verifications.after_signup(&tenant, actor, &user, language).await;
    let path = format!("/auth/users/{}", user.id);
    Ok(Created::new(path, describe(&state.users, &tenant, &principal, user).await?))
}

/// Get a user account.
///
/// Requires `auth.users.read`.
#[endpoint(
    get,
    path = "/users/{id}",
    permission = "auth.users.read",
    operation_id = "get_user",
    params(("id" = Uuid, Path, description = "Id of the user.")),
    responses(
        (status = 200, description = "The account.", body = Data<UserResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.read` (code `permission_denied`), or your API key is bound to a unit and the account does not have all its roles there (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
    )
)]
async fn get_user(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Masked<Tagged<UserResponse>>, Error> {
    let user = staff(&state, &tenant, &principal, id).await?;
    let masked = masked_for(&principal, user.id)?;
    let tagged = Tagged {
        version: user.updated_at,
        data: describe(&state.users, &tenant, &principal, user).await?,
    };
    Ok(Masked::new(masked, tagged))
}

/// Tài khoản nhân sự `id` người gọi được xem (người dùng cuối: `get_end_user`); tool MCP cùng gọi hàm này.
pub(crate) async fn staff(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<User, Error> {
    principal.require(&USERS_READ)?;
    state.roles.require_visible(tenant, principal, &USERS_READ, id).await?;
    state
        .users
        .get(tenant, id)
        .await?
        .filter(|user| user.realm == autoxide_kernel::access::Realm::Staff)
        .ok_or_else(|| crate::user::user_not_found(id))
}

/// Rename, disable or enable a user account.
///
/// Requires `auth.users.manage`, and every permission the user has. Disabling signs the user out everywhere: their
/// access tokens stop working at once. The last active user with the `admin` role
/// cannot be disabled. Enabling a disabled account needs a recent sign-in (step-up).
#[endpoint(
    patch,
    path = "/users/{id}",
    permission = "auth.users.manage",
    operation_id = "update_user",
    params(("id" = Uuid, Path, description = "Id of the user."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdateUserRequest,
    responses(
        (status = 200, description = "The account after the change.", body = Data<UserResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), or enabling a disabled account with a sign-in that is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), or the user has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "No active user would keep the `admin` role (code `auth.last_admin`), or no active administrator would have two-step sign-in while the `admin` role requires two-step sign-in (code `auth.admin_needs_second_factor`), or it is a service account: change it with `PATCH /api/v1/auth/service-accounts/{id}` (code `auth.not_a_person`). Or your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn update_user(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateUserRequest>,
) -> Result<Masked<Tagged<UserResponse>>, Error> {
    let changes = UserChanges { name: input.name, disabled: input.disabled, ..Default::default() };
    let expected = if_match.expected()?;
    let user = user_admin(&state).update_staff(&tenant, &principal, id, changes, expected).await?;
    let masked = masked_for(&principal, user.id)?;
    let tagged = Tagged {
        version: user.updated_at,
        data: describe(&state.users, &tenant, &principal, user).await?,
    };
    Ok(Masked::new(masked, tagged))
}

/// Delete a user account and everything it owns.
///
/// Requires `auth.users.manage`, every permission the user has, and a recent sign-in (step-up). Data kept by other
/// modules is deleted shortly after. This cannot be undone; to only stop someone from
/// signing in, disable the account with `PATCH /api/v1/auth/users/{id}` instead.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/users/{id}",
    permission = "auth.users.manage", approval = "agent",
    operation_id = "delete_user",
    params(("id" = Uuid, Path, description = "Id of the user."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the record is deleted only if nobody changed it since; otherwise `412`.")),
    responses(
        (status = 204, description = "The account was deleted."),
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), or the user has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "This is the last active administrator (code `auth.last_admin`), or the last active administrator with two-step sign-in while the `admin` role requires two-step sign-in (code `auth.admin_needs_second_factor`), or a service account: delete it with `DELETE /api/v1/auth/service-accounts/{id}` (code `auth.not_a_person`). Or your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Read it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_user(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    let expected = if_match.expected()?;
    user_admin(&state).delete_staff(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

/// Create your own account, without telling whether the email already has one.
///
/// Open only when the server enables self-registration (or, for `end_user`, when the tenant
/// lets end users create accounts); otherwise answers 403. Always answers 202 with the same
/// body for a valid request: a new account (without any role) gets a mail to confirm the
/// address; an email that already has an account gets a notice instead, and nothing changes.
/// Then sign in with `POST /api/v1/auth/login`.
#[endpoint(
    post,
    path = "/registrations",
    public,
    operation_id = "request_registration",
    request_body = RegisterRequest,
    responses(
        (status = 202, description = "Accepted; a mail went to the email (confirm the new account, or a notice when it already had one).", body = Data<RegistrationResponse>),
        (status = 400, description = "A form token is needed and is missing, wrong, expired or for another form, or its challenge was not solved; codes `antispam.token_missing`, `antispam.token_invalid`, `antispam.token_expired`, `antispam.challenge_required`, `antispam.challenge_failed`. Get a new token and send the form again.", body = Problem),
        (status = 403, description = "Self-registration of staff is turned off for this tenant (setting `auth.staff_registration`, otherwise the server's AUTOXIDE_AUTH_SELF_REGISTRATION; code `auth.registration_disabled`), or the tenant does not let end users create their own accounts (code `auth.end_user_registration_closed`).", body = Problem),
        (status = 422, description = "A value is invalid, e.g. a password that is not 15 to 128 characters (more when the tenant raises `auth.password_min_length`), or is on the list of common or breached passwords or contains the account email, account name, tenant name or service name (field code `common_password`); see `errors`.", body = Problem),
        (status = 429, description = "Too many requests from this network or for this email in the last hour (AUTOXIDE_AUTH_ANTISPAM_PER_ADDRESS_PER_HOUR, AUTOXIDE_AUTH_ANTISPAM_PER_EMAIL_PER_HOUR); code `auth.form_rate_limited`. Wait the number of seconds in the `Retry-After` header.", body = Problem),
    )
)]
async fn request_registration(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    language: Language,
    client: ClientInfo,
    ValidJson(input): ValidJson<RegisterRequest>,
) -> Result<Accepted<RegistrationResponse>, Error> {
    let realm = input.realm;
    registration_open(&state, &tenant, realm).await?;
    // Chống spam TRƯỚC khi hash mật khẩu (việc nặng nhất của endpoint).
    let proof = FormProof {
        token: input.form_token.as_deref(),
        challenge: input.challenge.as_deref(),
        client: Some(&client),
        email: Some(&input.email),
    };
    let pass = state.forms.check(&tenant, Form::Registration, proof, None).await?;
    let email = autoxide_kernel::unstable::email::normalize(&input.email);
    // Giữ token form TRƯỚC khi hash mật khẩu: gửi lại một token hợp lệ nghìn lần không đổi được nghìn lần
    // Argon2. Token đã dùng: trả lời như lần đầu, không làm gì thêm. Đổi lại, đầu vào sai cũng tiêu token —
    // giao diện lấy token mới cho mỗi lần gửi.
    if !pass.claim(&tenant).await? {
        return Ok(Accepted(RegistrationResponse { email }));
    }
    let input = NewUser { email: input.email, name: input.name, password: Some(input.password) };
    // Kiểm đầu vào và hash mật khẩu xảy ra ở cả hai nhánh: thời gian trả lời không cho biết email đã có
    // tài khoản hay chưa.
    let prepared = state.users.prepare_new(&tenant, input, realm).await?;
    let created = state.users.insert_registered(&tenant, prepared).await;
    match created {
        Ok(user) => {
            state.verifications.after_signup(&tenant, Actor::system(), &user, language).await;
        }
        Err(error) if error.code() == "auth.email_taken" => {
            if let Some(user) = state.users.find_by_email_in(&tenant, realm, &email).await? {
                state.verifications.notify_existing_registration(&tenant, &user, language).await;
            }
        }
        Err(error) => return Err(error),
    }
    Ok(Accepted(RegistrationResponse { email }))
}

/// Khách / máy chủ cho tự đăng ký loại tài khoản `realm`; không thì 403.
async fn registration_open(
    state: &HttpState,
    tenant: &TenantContext,
    realm: autoxide_kernel::access::Realm,
) -> Result<(), Error> {
    let end_user = realm == autoxide_kernel::access::Realm::EndUser;
    if end_user {
        let open = crate::settings::enabled(
            state.orgs.as_ref(),
            tenant,
            &crate::settings::END_USER_REGISTRATION,
        )
        .await?;
        if !open {
            return Err(Error::forbidden(
                "auth.end_user_registration_closed",
                "This tenant does not let end users create their own accounts.",
            ));
        }
    } else if !crate::settings::enabled_or(
        state.orgs.as_ref(),
        tenant,
        &crate::settings::STAFF_REGISTRATION,
        state.self_registration,
    )
    .await?
    {
        return Err(Error::forbidden(
            "auth.registration_disabled",
            "Creating your own account is turned off here. Ask an administrator to create one \
             for you.",
        ));
    }
    Ok(())
}

/// Set the password of an account created without one.
///
/// Requires `auth.users.manage` and a recent sign-in (step-up). Only for an account that has no password yet: an
/// administrator cannot replace someone else's password. Its owner changes it with
/// `POST /api/v1/auth/me/password` or resets it by email.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    put,
    path = "/users/{id}/password",
    permission = "auth.users.manage", approval = "agent",
    operation_id = "set_user_password",
    params(("id" = Uuid, Path, description = "Id of the user.")),
    request_body = SetPasswordRequest,
    responses(
        (status = 204, description = "The password was set; the user can sign in with it."),
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), or the user has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "The account already has a password (code `auth.password_already_set`; its owner changes it with `POST /api/v1/auth/me/password` or resets it with `POST /api/v1/auth/password-reset`), or it is a service account, which never has one (code `auth.not_a_person`). Or your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 422, description = "The password breaks the rules: it must be 15 to 128 characters (more when the tenant raises `auth.password_min_length`) and neither on the list of common or breached passwords nor contain the account email, account name, tenant name or service name (field code `common_password`); see `errors`.", body = Problem),
    )
)]
async fn set_user_password(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<SetPasswordRequest>,
) -> Result<NoContent, Error> {
    user_admin(&state).set_initial_password(&tenant, &principal, id, input.password).await?;
    Ok(NoContent)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod event_tests;
