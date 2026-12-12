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
    routes![
        list_users,
        create_user,
        get_user,
        update_user,
        delete_user,
        request_registration,
        set_user_password
    ]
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
/// `GET /api/v1/auth/service-accounts`.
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
    require_search(&principal, search.search.as_deref())?;
    let status = search.status.map(UserStatus::from);
    let page = PageRequest::try_from(query)?;
    let page = state.users.list(&tenant, search.search.as_deref(), status, &page).await?;
    let with_roles = matches!(search.include, Some(UserInclude::Roles));
    describe_page(&state.users, &state.roles, &tenant, &principal, page, with_roles).await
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
        (status = 403, description = "Missing permission `auth.users.manage`; code `permission_denied`.", body = Problem),
        (status = 409, description = "An account has this email; code `auth.email_taken`.", body = Problem),
        (status = 422, description = "A value is invalid, e.g. a password that is not 15 to 128 characters (more when the tenant raises `auth.password_min_length`), or is on the list of common or breached passwords (field code `common_password`); see `errors`.", body = Problem),
    )
)]
async fn create_user(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    ValidJson(input): ValidJson<CreateUserRequest>,
) -> Result<Created<UserResponse>, Error> {
    principal.require(&USERS_MANAGE)?;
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
        (status = 403, description = "Missing permission `auth.users.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
    )
)]
async fn get_user(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Masked<Tagged<UserResponse>>, Error> {
    principal.require(&USERS_READ)?;
    let user = state
        .users
        .get(&tenant, id)
        .await?
        .filter(|user| user.realm == autoxide_kernel::access::Realm::Staff)
        .ok_or_else(|| crate::user::user_not_found(id))?;
    let masked = masked_for(&principal, user.id)?;
    let tagged = Tagged {
        version: user.updated_at,
        data: describe(&state.users, &tenant, &principal, user).await?,
    };
    Ok(Masked::new(masked, tagged))
}

/// Rename, disable or enable a user account.
///
/// Requires `auth.users.manage`. Disabling signs the user out everywhere: their
/// access tokens stop working at once. The last active user with the `admin` role
/// cannot be disabled.
#[endpoint(
    patch,
    path = "/users/{id}",
    permission = "auth.users.manage",
    operation_id = "update_user",
    params(("id" = Uuid, Path, description = "Id of the user."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdateUserRequest,
    responses(
        (status = 200, description = "The account after the change.", body = Data<UserResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), or the user has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "No active user would keep the `admin` role (code `auth.last_admin`), or it is a service account: change it with `PATCH /api/v1/auth/service-accounts/{id}` (code `auth.not_a_person`).", body = Problem),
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
    principal.require(&USERS_MANAGE)?;
    state.users.require_person(&tenant, id).await?;
    state.roles.require_covers(&tenant, &principal, id).await?;
    state.users.require_fresh_to_enable(&tenant, &principal, id, input.disabled).await?;
    let changes = UserChanges { name: input.name, disabled: input.disabled, ..Default::default() };
    // Có quyền mà phiên cần xác nhận lại: báo TRƯỚC khi ghi (sau commit mới báo thì client gọi lại sẽ ghi hai lần).
    masked_for(&principal, id)?;
    let user =
        state.users.update(&tenant, Actor::from(&principal), id, changes, if_match.expected()?);
    let user = user.await?;
    let masked = masked_for(&principal, user.id)?;
    let tagged = Tagged {
        version: user.updated_at,
        data: describe(&state.users, &tenant, &principal, user).await?,
    };
    Ok(Masked::new(masked, tagged))
}

/// Delete a user account and everything it owns.
///
/// Requires `auth.users.manage`, and every permission the user has. Data kept by other
/// modules is deleted shortly after. This cannot be undone; to only stop someone from
/// signing in, disable the account with `PATCH /api/v1/auth/users/{id}` instead.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/users/{id}",
    permission = "auth.users.manage", approval = "agent",
    operation_id = "delete_user",
    params(("id" = Uuid, Path, description = "Id of the user.")),
    responses(
        (status = 204, description = "The account was deleted."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), or the user has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "This is the last active administrator (code `auth.last_admin`), or a service account: delete it with `DELETE /api/v1/auth/service-accounts/{id}` (code `auth.not_a_person`).", body = Problem),
    )
)]
async fn delete_user(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.require(&USERS_MANAGE)?;
    state.users.require_person(&tenant, id).await?;
    state.roles.require_covers(&tenant, &principal, id).await?;
    state.users.delete(&tenant, Actor::from(&principal), id).await?;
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
        (status = 422, description = "A value is invalid, e.g. a password that is not 15 to 128 characters (more when the tenant raises `auth.password_min_length`), or is on the list of common or breached passwords (field code `common_password`); see `errors`.", body = Problem),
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
        (status = 409, description = "The account already has a password (code `auth.password_already_set`; its owner changes it with `POST /api/v1/auth/me/password` or resets it with `POST /api/v1/auth/password-reset`), or it is a service account, which never has one (code `auth.not_a_person`).", body = Problem),
        (status = 422, description = "The password breaks the rules: it must be 15 to 128 characters (more when the tenant raises `auth.password_min_length`) and not on the list of common or breached passwords (field code `common_password`); see `errors`.", body = Problem),
    )
)]
async fn set_user_password(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<SetPasswordRequest>,
) -> Result<NoContent, Error> {
    principal.require(&USERS_MANAGE)?;
    state.users.require_person(&tenant, id).await?;
    // Đặt mật khẩu đầu cho tài khoản người khác là mở cho mình một cửa vào tài khoản đó (có thể là quản trị viên chỉ
    // đăng nhập bằng OIDC / SCIM): phiên vừa xác nhận lại (step-up), như trao quyền.
    principal.require_fresh(&USERS_MANAGE)?;
    state.roles.require_covers(&tenant, &principal, id).await?;
    state.users.set_initial_password(&tenant, Actor::from(&principal), id, input.password).await?;
    Ok(NoContent)
}

#[cfg(test)]
mod tests {
    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::http::StatusCode;
    use serde_json::json;

    use autoxide_kernel::event::Actor;

    use crate::api::{Accounts, NewAccount};
    use crate::http::test_support::{PASSWORD, app, app_with, bearer, call};

    /// Đọc thì có `ETag`; sửa kèm `If-Match` cũ thì 412, không ghi đè thay đổi của người
    /// khác; không gửi `If-Match` thì sửa như thường.
    #[tokio::test]
    async fn etag_va_if_match_chong_ghi_de() {
        use crate::http::test_support::call_with;

        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;
            let tenant = services.tenant.clone();
            let root = NewAccount {
                email: "root@example.com".to_owned(),
                name: "Root".to_owned(),
                password: Some(PASSWORD.to_owned()),
                admin: true,
            };
            Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
            let admin = bearer(&app, "root@example.com", PASSWORD).await;
            let ada =
                services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
            let path = format!("/users/{}", ada.id);

            let (status, headers, _) = call(&app, "GET", &path, Some(&admin), None).await;
            assert_eq!(status, StatusCode::OK);
            let etag = headers["etag"].to_owned();

            let patch = |if_match: String, name: &str| {
                let (admin, path, name) = (admin.clone(), path.clone(), name.to_owned());
                let app = &app;
                async move {
                    let headers =
                        [("authorization", admin.as_str()), ("if-match", if_match.as_str())];
                    call_with(app, "PATCH", &path, &headers, Some(json!({"name": name}))).await
                }
            };
            let (status, headers, body) = patch(etag.clone(), "Ada L").await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let newer = headers["etag"].to_owned();
            assert_ne!(newer, etag);

            // Người thứ hai còn giữ ETag cũ: bị từ chối, tên không bị đè.
            let (status, _, problem) = patch(etag, "Stale").await;
            assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{problem}");
            assert_eq!(problem["code"], "precondition_failed");
            let (status, _, _) = patch("W/\"garbage\"".to_owned(), "Stale").await;
            assert_eq!(status, StatusCode::PRECONDITION_FAILED);
            let (_, _, current) = call(&app, "GET", &path, Some(&admin), None).await;
            assert_eq!(current["data"]["name"], "Ada L");

            // Không `If-Match`: sửa như cũ.
            let body = json!({"name": "Ada"});
            let (status, _, _) = call(&app, "PATCH", &path, Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::OK);
        })
        .await
        .unwrap();
    }

    /// Mọi lỗi của đầu vào báo trong MỘT lần (tài liệu API hứa vậy): email sai và tên
    /// rỗng cùng có trong `errors`, không phải sửa một lỗi mới thấy lỗi kia.
    #[tokio::test]
    async fn bao_moi_loi_dau_vao_mot_lan() {
        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;
            let root = NewAccount {
                email: "root@example.com".to_owned(),
                name: "Root".to_owned(),
                password: Some(PASSWORD.to_owned()),
                admin: true,
            };
            Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
            let admin = bearer(&app, "root@example.com", PASSWORD).await;
            let fields = |problem: &serde_json::Value| {
                let mut fields: Vec<String> = problem["errors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|error| error["field"].as_str().unwrap().to_owned())
                    .collect();
                fields.sort();
                fields
            };

            let body = json!({"email": "not-an-email", "name": "", "password": "short"});
            let (status, _, problem) = call(&app, "POST", "/users", Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(fields(&problem), ["email", "name", "password"]);

            // Luật email chung của kernel: tên miền phải có dấu chấm, địa chỉ IP bị từ chối; tên có dấu được nhận.
            for email in ["abc@bar", "abc@[127.0.0.1]"] {
                let body = json!({"email": email, "name": "Ada", "password": PASSWORD});
                let (status, _, problem) =
                    call(&app, "POST", "/users", Some(&admin), Some(body)).await;
                assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{email}: {problem}");
                assert_eq!(fields(&problem), ["email"], "{email}");
                assert_eq!(problem["errors"][0]["code"], "email", "{email}");
            }
            let body = json!({"email": "Người@Ví-Dụ.vn", "name": "Ada", "password": PASSWORD});
            let (status, _, created) = call(&app, "POST", "/users", Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["data"]["email"], "người@ví-dụ.vn");

            let body = json!({"name": "", "permissions": [], "current_password": ""});
            let (status, _, problem) =
                call(&app, "POST", "/api-keys", Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(fields(&problem), ["current_password", "name", "permissions"]);

            let body = json!({"current_password": "", "new_password": "short"});
            let (status, _, problem) =
                call(&app, "POST", "/me/password", Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(fields(&problem), ["current_password", "new_password"]);

            let body = json!({"name": "Bad Name!", "description": "x".repeat(501)});
            let (status, _, problem) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(fields(&problem), ["description", "name"]);
        })
        .await
        .unwrap();
    }

    /// Tìm theo email hoặc tên, không phân biệt hoa thường — kể cả chữ có dấu, và cho
    /// cùng kết quả trên hai database; `%` và `_` là chữ thường, không phải ký tự đại diện.
    #[tokio::test]
    async fn tim_nguoi_dung_theo_email_hoac_ten() {
        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;
            let tenant = services.tenant.clone();
            let root = NewAccount {
                email: "root@example.com".to_owned(),
                name: "Root".to_owned(),
                password: Some(PASSWORD.to_owned()),
                admin: true,
            };
            Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
            for (email, name) in [("dat@example.vn", "Trần Đạt"), ("x_y@example.com", "100% Bob")]
            {
                let account = NewAccount {
                    email: email.to_owned(),
                    name: name.to_owned(),
                    password: None,
                    admin: false,
                };
                Accounts::create(services.users.as_ref(), &services.tenant, account).await.unwrap();
            }
            let admin = bearer(&app, "root@example.com", PASSWORD).await;
            let emails = async |search: &str| {
                let path = format!("/users?order=asc&search={search}");
                let (status, _, page) = call(&app, "GET", &path, Some(&admin), None).await;
                assert_eq!(status, StatusCode::OK, "{page}");
                page["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|user| user["email"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            };

            assert_eq!(emails("EXAMPLE.VN").await, ["dat@example.vn"]);
            // "đạt" viết thường, tìm "ĐẠT" viết hoa (đã mã hoá cho URL).
            assert_eq!(emails("%C4%90%E1%BA%A0T").await, ["dat@example.vn"]);
            // Không dấu vẫn ra: "tran dat" tìm ra "Trần Đạt".
            assert_eq!(emails("tran%20dat").await, ["dat@example.vn"]);
            assert_eq!(emails("100%25").await, ["x_y@example.com"]);
            assert_eq!(emails("x_y").await, ["x_y@example.com"]);
            // Dấu câu (`%`, `_`, `.`, `@`) tách từ như lúc lưu, không phải ký tự đại diện: `x%y` là hai từ `x`, `y`.
            assert_eq!(emails("x%25y").await, ["x_y@example.com"]);
            assert!(emails("zz_zz").await.is_empty());
            // Theo đầu từ: giữa từ không khớp.
            assert!(emails("xample").await.is_empty());
            assert!(emails("%25%25").await.is_empty(), "không có từ nào: không khớp gì");
            assert_eq!(emails("%20").await.len(), 4);
            // Xếp theo mức khớp: "bob 100" (đủ từ, khác thứ tự) sau người có cụm "100 bob" đúng thứ tự — một người
            // ở đây, nên chỉ kiểm cả hai cách gõ cùng ra.
            assert_eq!(emails("bob%20100").await, ["x_y@example.com"]);

            // Đổi tên thì tìm theo tên mới.
            let dat =
                services.users.find_by_email(&tenant, "dat@example.vn").await.unwrap().unwrap();
            let body = json!({"name": "Grace"});
            let path = format!("/users/{}", dat.id);
            let (status, _, _) = call(&app, "PATCH", &path, Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(emails("grace").await, ["dat@example.vn"]);
            // Tên cũ "Trần Đạt" không còn.
            assert!(emails("tr%E1%BA%A7n").await.is_empty());

            let long = "a".repeat(201);
            let path = format!("/users?search={long}");
            let (status, _, _) = call(&app, "GET", &path, Some(&admin), None).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        })
        .await
        .unwrap();
    }

    /// Người chỉ có `auth.users.manage` không gỡ MFA, không khoá, không đặt mật khẩu
    /// cho người có quyền cao hơn mình; với người ngang hoặc thấp hơn thì được.
    #[tokio::test]
    async fn khong_tac_dong_len_nguoi_quyen_cao_hon() {
        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;
            let tenant = services.tenant.clone();
            let root = NewAccount {
                email: "root@example.com".to_owned(),
                name: "Root".to_owned(),
                password: None,
                admin: true,
            };
            let root =
                Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
            let bob = NewAccount {
                email: "bob@example.com".to_owned(),
                name: "Bob".to_owned(),
                password: None,
                admin: false,
            };
            let bob =
                Accounts::create(services.users.as_ref(), &services.tenant, bob).await.unwrap();
            let helpdesk = crate::role::RoleInput {
                denies: Vec::new(),
                requires_mfa: false,
                grants: Vec::new(),
                name: "helpdesk".to_owned(),
                description: String::new(),
                permissions: vec!["auth.users.manage".to_owned()],
            };
            let helpdesk = services.roles.create(&tenant, Actor::system(), helpdesk).await.unwrap();
            let ada =
                services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap();
            services
                .roles
                .set_user_roles(&tenant, Actor::system(), ada.id, vec![helpdesk.id])
                .await
                .unwrap();
            let ada = bearer(&app, "ada@example.com", PASSWORD).await;

            let password = json!({"password": "a brand new password"});
            let disable = json!({"disabled": true});
            let requests = [
                ("DELETE", format!("/users/{}/mfa", root.id), None),
                ("PATCH", format!("/users/{}", root.id), Some(disable.clone())),
                ("PUT", format!("/users/{}/password", root.id), Some(password.clone())),
            ];
            for (method, path, body) in requests {
                let (status, _, problem) = call(&app, method, &path, Some(&ada), body).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {problem}");
                assert_eq!(problem["code"], "auth.target_has_more_permissions");
            }

            let path = format!("/users/{}/mfa", bob.id);
            let (status, _, _) = call(&app, "DELETE", &path, Some(&ada), None).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            let path = format!("/users/{}/password", bob.id);
            let (status, _, _) = call(&app, "PUT", &path, Some(&ada), Some(password)).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            let path = format!("/users/{}", bob.id);
            let (status, _, body) = call(&app, "PATCH", &path, Some(&ada), Some(disable)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn quan_tri_vien_tao_xem_va_khoa_nguoi_dung() {
        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;
            let root = NewAccount {
                email: "root@example.com".to_owned(),
                name: "Root".to_owned(),
                password: Some(PASSWORD.to_owned()),
                admin: true,
            };
            Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
            let admin = bearer(&app, "root@example.com", PASSWORD).await;
            let ada = bearer(&app, "ada@example.com", PASSWORD).await;

            // Người không có quyền không tạo được.
            let body = json!({"email": "bob@example.com", "name": "Bob", "password": PASSWORD});
            let (status, _, _) = call(&app, "POST", "/users", Some(&ada), Some(body.clone())).await;
            assert_eq!(status, StatusCode::FORBIDDEN);

            let (status, headers, created) =
                call(&app, "POST", "/users", Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let location =
                format!("/api/v1/auth/users/{}", created["data"]["id"].as_str().unwrap());
            assert_eq!(&headers["location"], location.as_str());
            assert_eq!(created["data"]["email"], "bob@example.com");
            assert!(created["data"]["disabled_at"].is_null());
            assert!(created["data"].get("password").is_none());
            let id = created["data"]["id"].as_str().unwrap().to_owned();

            let (status, _, list) = call(&app, "GET", "/users?limit=2", Some(&admin), None).await;
            assert_eq!(status, StatusCode::OK, "{list}");
            assert_eq!(list["data"][0]["email"], "bob@example.com");

            let path = format!("/users/{id}");
            let (status, _, got) = call(&app, "GET", &path, Some(&admin), None).await;
            assert_eq!((status, got["data"]["name"].clone()), (StatusCode::OK, json!("Bob")));

            let bob = bearer(&app, "bob@example.com", PASSWORD).await;
            let body = json!({"disabled": true});
            let (status, _, changed) = call(&app, "PATCH", &path, Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{changed}");
            assert!(changed["data"]["disabled_at"].is_string());
            // Access token của người bị khoá mất hiệu lực ngay.
            let (status, _, problem) = call(&app, "GET", "/me", Some(&bob), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(problem["code"], "auth.user_disabled");

            let missing = format!("/users/{}", uuid::Uuid::now_v7());
            let (status, _, problem) = call(&app, "GET", &missing, Some(&admin), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(problem["code"], "auth.user_not_found");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn tu_dang_ky_mac_dinh_tat() {
        TestDatabase::run(async |test| {
            let (app, _) = app(test).await;
            let body = json!({"email": "eve@example.com", "name": "Eve", "password": PASSWORD});

            let (status, _, problem) = call(&app, "POST", "/registrations", None, Some(body)).await;

            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(problem["code"], "auth.registration_disabled");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn tu_dang_ky_khi_bat_roi_dang_nhap_duoc() {
        TestDatabase::run(async |test| {
            let (app, _) = app_with(test, true).await;
            let body = json!({"email": "Eve@Example.com", "name": "Eve", "password": PASSWORD});

            let (status, _, accepted) =
                call(&app, "POST", "/registrations", None, Some(body.clone())).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");
            assert_eq!(accepted["data"]["email"], "eve@example.com");

            let eve = bearer(&app, "eve@example.com", PASSWORD).await;
            let (_, _, me) = call(&app, "GET", "/me", Some(&eve), None).await;
            assert_eq!(me["data"]["permissions"], json!([]));
            assert_eq!(me["data"]["all_permissions"], false);

            // Đăng ký lại cùng email: trả lời y hệt lần đầu, không lộ email đã có tài khoản.
            let (status, _, again) = call(&app, "POST", "/registrations", None, Some(body)).await;
            assert_eq!((status, &again), (StatusCode::ACCEPTED, &accepted));
            let short = json!({"email": "x@example.com", "name": "X", "password": "short"});
            let (status, _, _) = call(&app, "POST", "/registrations", None, Some(short)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        })
        .await
        .unwrap();
    }
}

#[cfg(test)]
mod event_tests {
    use autoxide_kernel::time::Timestamp;
    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::http::StatusCode;
    use serde_json::json;

    use crate::api::{Accounts, NewAccount};
    use crate::http::test_support::{PASSWORD, app, bearer, call};
    use crate::mfa::service::tests::code_at;
    use crate::testing::recorded_events;

    /// Mỗi thay đổi ghi một event, đúng người làm, và không event nào chứa bí mật.
    #[tokio::test]
    async fn moi_thay_doi_ghi_event_khong_lo_bi_mat() {
        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;
            let root = NewAccount {
                email: "root@example.com".to_owned(),
                name: "Root".to_owned(),
                password: Some(PASSWORD.to_owned()),
                admin: true,
            };
            let root = Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
            let admin = bearer(&app, "root@example.com", PASSWORD).await;

            let body = json!({"email": "bob@example.com", "name": "Bob", "password": PASSWORD});
            let (_, _, bob) = call(&app, "POST", "/users", Some(&admin), Some(body)).await;
            let bob_id = bob["data"]["id"].as_str().unwrap().to_owned();
            let body = json!({"name": "reader", "permissions": ["auth.users.read"]});
            let (_, _, role) = call(&app, "POST", "/roles", Some(&admin), Some(body)).await;
            let body = json!({"role_ids": [role["data"]["id"]]});
            let path = format!("/users/{bob_id}/roles");
            let (status, _, _) = call(&app, "PUT", &path, Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::OK);
            let body = json!({"disabled": true});
            let path = format!("/users/{bob_id}");
            call(&app, "PATCH", &path, Some(&admin), Some(body)).await;
            let body = json!({"name": "agent", "permissions": ["auth.users.read"], "current_password": PASSWORD});
            let (_, _, key) = call(&app, "POST", "/api-keys", Some(&admin), Some(body)).await;
            let (_, _, setup) = call(&app, "POST", "/me/mfa/totp", Some(&admin), Some(json!({"current_password": PASSWORD}))).await;
            let secret = setup["data"]["secret"].as_str().unwrap().to_owned();
            let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
            let body = json!({"code": code_at(&secret, now)});
            let (_, _, codes) =
                call(&app, "POST", "/me/mfa/totp/confirm", Some(&admin), Some(body)).await;

            let events = recorded_events(&services.database).await;
            let names: Vec<&str> = events.iter().map(|(name, ..)| name.as_str()).collect();
            assert_eq!(
                names,
                [
                    "auth.user_created", // `ada` của router test
                    "auth.user_created", // root, bằng CLI
                    "auth.signed_in",
                    "auth.user_created",
                    "auth.email_verification_requested", // mail xác minh cho bob
                    "auth.role_created",
                    "auth.user_roles_changed",
                    "auth.access_revoked", // khoá bob: dừng thứ bob dựng để làm thay mình
                    "auth.user_updated",
                    "auth.api_key_created",
                    "auth.mfa_enabled",
                ]
            );
            // Do người tạo bằng CLI ("hệ thống") và do quản trị viên làm.
            assert_eq!(events[1].1, None);
            assert!(events[3..].iter().all(|(_, actor, ..)| *actor == Some(root.id)));
            assert_eq!(events[3].2.as_deref(), Some(format!("auth.user:{bob_id}").as_str()));
            let disabled: serde_json::Value = serde_json::from_str(&events[8].3).unwrap();
            assert!(disabled["before"]["disabled_at"].is_null());
            assert!(disabled["after"]["disabled_at"].is_string());
            let roles: serde_json::Value = serde_json::from_str(&events[6].3).unwrap();
            assert_eq!(roles, json!({"before": [], "after": ["reader"]}));

            let everything: String = events.iter().map(|(.., payload)| payload.as_str()).collect();
            for secret_value in [
                PASSWORD,
                key["data"]["key"].as_str().unwrap(),
                &secret,
                codes["data"]["recovery_codes"][0].as_str().unwrap(),
                &crate::testing::last_token(&services),
            ] {
                assert!(!everything.contains(secret_value), "a secret leaked into an event");
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn quan_tri_vien_dat_mat_khau_cho_tai_khoan_chua_co() {
        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;
            let root = NewAccount {
                email: "root@example.com".to_owned(),
                name: "Root".to_owned(),
                password: Some(PASSWORD.to_owned()),
                admin: true,
            };
            Accounts::create(services.users.as_ref(), &services.tenant, root).await.unwrap();
            let admin = bearer(&app, "root@example.com", PASSWORD).await;
            let body = json!({"email": "bob@example.com", "name": "Bob"});
            let (_, _, created) = call(&app, "POST", "/users", Some(&admin), Some(body)).await;
            let path = format!("/users/{}/password", created["data"]["id"].as_str().unwrap());

            let body = json!({"password": PASSWORD});
            let (status, _, _) = call(&app, "PUT", &path, Some(&admin), Some(body.clone())).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
            bearer(&app, "bob@example.com", PASSWORD).await;
            let (status, _, problem) = call(&app, "PUT", &path, Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(problem["code"], "auth.password_already_set");
        })
        .await
        .unwrap();
    }
}
