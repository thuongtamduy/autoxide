//! Tài khoản người dùng cuối của khách: xem, đổi tên, khoá / mở, xoá. Không có role, không permission;
//! nhân sự quản lý qua `/users`.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::{Principal, Realm};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Masked, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use super::users::UserStatusFilter;
use crate::api::User;
use crate::permissions::{END_USERS_MANAGE, END_USERS_READ};
use crate::user::{UserChanges, UserStatus};

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    // Xoá theo yêu cầu xoá dữ liệu của người đó: có hạn luật định, chạy cả khi khách chỉ đọc (Luật 91/2025/QH15 Điều 4
    // khoản 1).
    routes![list_end_users, get_end_user, update_end_user]
        .merge(routes![delete_end_user].allowed_while_read_only())
}

/// An end-user account of the tenant.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct EndUserResponse {
    id: Uuid,
    /// Masked (`b•••@example.com`) without `auth.read_personal`.
    #[schema(example = "ann@example.com", extensions(("x-data-class" = json!("personal"))))]
    email: String,
    #[schema(example = "Nguyen Van A")]
    name: String,
    /// When the account was disabled; `null` while active.
    disabled_at: Option<Timestamp>,
    /// When the email was confirmed; `null` while not verified.
    email_verified_at: Option<Timestamp>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl EndUserResponse {
    // Email người dùng cuối là dữ liệu cá nhân của khách cuối: che khi thiếu `auth.read_personal`.
    fn shown(principal: &Principal, personal: bool, user: User) -> Self {
        EndUserResponse {
            id: user.id,
            email: super::users::email_for(principal, personal, user.id, user.email),
            name: user.name,
            disabled_at: user.disabled_at,
            email_verified_at: user.email_verified_at,
            created_at: user.created_at,
            updated_at: user.updated_at,
        }
    }
}

/// Filters for the end-user list.
#[derive(Debug, Deserialize, Validate, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct EndUserQuery {
    /// Search words: only end users whose email or name has every word as the start of one of its words, ignoring
    /// case and accents (`jose` finds `José`). Best matches first (the words as whole words in the order typed, then as word starts in that order, then in any order), then by `order` within each group.
    #[validate(length(max = 200))]
    q: Option<String>,
    /// Only `active` or only `disabled` accounts.
    #[param(inline)]
    status: Option<UserStatusFilter>,
}

/// Changes to an end-user account. Omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateEndUserRequest {
    /// New display name, 1 to 200 characters.
    name: Option<String>,
    /// `true` disables the account and signs it out everywhere; `false` enables it.
    disabled: Option<bool>,
}

/// List or search the end-user accounts of the tenant.
///
/// Requires `auth.end_users.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/end-users",
    permission = "auth.end_users.read",
    operation_id = "list_end_users",
    params(EndUserQuery, PageQuery),
    responses(
        (status = 200, description = "One page of end-user accounts.", body = Page<EndUserResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.end_users.read` (code `permission_denied`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_end_users(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<EndUserQuery>,
    Query(query): Query<PageQuery>,
) -> Result<Page<EndUserResponse>, Error> {
    principal.require(&END_USERS_READ)?;
    filter.check()?;
    list(&state, &tenant, &principal, filter.q, filter.status, PageRequest::try_from(query)).await
}

/// Thân của `list_end_users` (sau khi kiểm quyền và bộ lọc); tool MCP cùng gọi hàm này.
pub(crate) async fn list(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    q: Option<String>,
    status: Option<UserStatusFilter>,
    page: Result<PageRequest, Error>,
) -> Result<Page<EndUserResponse>, Error> {
    crate::role::require_whole_tenant(principal, &END_USERS_READ)?;
    // `q` khớp cả email: tìm theo chữ đòi `auth.read_personal`.
    super::users::require_search(principal, q.as_deref())?;
    let page = page?;
    let status = status.map(UserStatus::from);
    let found =
        state.users.list_in(tenant, principal, Realm::EndUser, q.as_deref(), status, &page).await?;
    let personal = super::users::sees_personal(principal)?;
    Ok(found.map(|user| EndUserResponse::shown(principal, personal, user)))
}

async fn end_user(state: &HttpState, tenant: &TenantContext, id: Uuid) -> Result<User, Error> {
    state
        .users
        .get(tenant, id)
        .await?
        .filter(|user| user.realm == Realm::EndUser)
        .ok_or_else(|| crate::user::end_user_not_found(id))
}

/// Get an end-user account.
///
/// Requires `auth.end_users.read`.
#[endpoint(
    get,
    path = "/end-users/{id}",
    permission = "auth.end_users.read",
    operation_id = "get_end_user",
    params(("id" = Uuid, Path, description = "Id of the end-user account.")),
    responses(
        (status = 200, description = "The account.", body = Data<EndUserResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.end_users.read` (code `permission_denied`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No end-user account has this id; code `auth.end_user_not_found`.", body = Problem),
    )
)]
async fn get_end_user(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Masked<Tagged<EndUserResponse>>, Error> {
    let (data, masked) = get(&state, &tenant, &principal, id).await?;
    Ok(Masked::new(masked, Tagged { version: data.updated_at, data }))
}

/// Thân của `get_end_user`: tài khoản và có bị che email không; tool MCP cùng gọi hàm này.
pub(crate) async fn get(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<(EndUserResponse, bool), Error> {
    // Người dùng cuối là của cả khách, không thuộc đơn vị nào.
    crate::role::require_whole_tenant(principal, &END_USERS_READ)?;
    let user = end_user(state, tenant, id).await?;
    let masked = super::users::masked_for(principal, user.id)?;
    let personal = !masked || user.id == principal.user_id();
    Ok((EndUserResponse::shown(principal, personal, user), masked))
}

/// Rename, disable or enable an end-user account.
///
/// Requires `auth.end_users.manage`. Disabling signs the end user out everywhere. Enabling a disabled account needs a
/// recent sign-in (step-up).
#[endpoint(
    patch,
    path = "/end-users/{id}",
    permission = "auth.end_users.manage",
    operation_id = "update_end_user",
    params(("id" = Uuid, Path, description = "Id of the end-user account."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdateEndUserRequest,
    responses(
        (status = 200, description = "The account after the change.", body = Data<EndUserResponse>, headers(("ETag" = String, description = "New version of the record."))),
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), or enabling a disabled account with a sign-in that is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `auth.end_users.manage` (code `permission_denied`), or your API key is bound to a unit and this concerns the whole tenant (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No end-user account has this id; code `auth.end_user_not_found`.", body = Problem),
        (status = 409, description = "Your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn update_end_user(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateEndUserRequest>,
) -> Result<Masked<Tagged<EndUserResponse>>, Error> {
    principal.require(&END_USERS_MANAGE)?;
    let expected = if_match.expected()?;
    let (data, masked) =
        update(&state, &tenant, &principal, id, input.name, input.disabled, expected).await?;
    Ok(Masked::new(masked, Tagged { version: data.updated_at, data }))
}

/// Thân của `update_end_user`: tài khoản sau khi đổi và có bị che email không; tool MCP cùng gọi hàm này.
pub(crate) async fn update(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    name: Option<String>,
    disabled: Option<bool>,
    expected: Option<Timestamp>,
) -> Result<(EndUserResponse, bool), Error> {
    let changes = UserChanges { name, disabled, ..Default::default() };
    let admin = super::users::user_admin(state);
    let user = admin.update_end_user(tenant, principal, id, changes, expected).await?;
    let masked = super::users::masked_for(principal, user.id)?;
    let personal = !masked || user.id == principal.user_id();
    Ok((EndUserResponse::shown(principal, personal, user), masked))
}

/// Delete an end-user account and everything it owns.
///
/// For a person who asks to have their data deleted; signed in, they do it themselves with `DELETE /api/v1/auth/me`.
/// Requires `auth.end_users.manage` for the whole tenant and a recent sign-in (step-up). Data kept by other modules is deleted shortly after.
/// This cannot be undone; to only stop someone from signing in, disable the account with
/// `PATCH /api/v1/auth/end-users/{id}` instead. Also works while the tenant is read-only.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/end-users/{id}",
    permission = "auth.end_users.manage", approval = "agent",
    operation_id = "delete_end_user",
    params(("id" = Uuid, Path, description = "Id of the end-user account."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the record is deleted only if nobody changed it since; otherwise `412`.")),
    responses(
        (status = 204, description = "The account was deleted."),
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `auth.end_users.manage` (`permission_denied`), held only below the root unit (`org_out_of_scope`), or the credential cannot confirm a recent sign-in, e.g. an API key (`step_up_not_delegable`).", body = Problem),
        (status = 404, description = "No end-user account has this id; code `auth.end_user_not_found`. A staff account is deleted with `DELETE /api/v1/auth/users/{id}`.", body = Problem),
        (status = 409, description = "Your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Read it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_end_user(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.require_at_root(&END_USERS_MANAGE)?;
    let expected = if_match.expected()?;
    super::users::user_admin(&state).delete_end_user(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::access::Realm;
    use autoxide_kernel::event::Actor;
    use autoxide_kernel::tenancy::{TenantContext, TenantId};
    use autoxide_kernel::unstable::tenancy::TenantStatus;
    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::http::StatusCode;
    use serde_json::json;
    use uuid::Uuid;

    use crate::http::test_support::{PASSWORD, app, bearer, call};
    use crate::user::NewUser;

    fn end_user(email: &str) -> NewUser {
        NewUser {
            email: email.to_owned(),
            name: "Ann".to_owned(),
            password: Some(PASSWORD.to_owned()),
        }
    }

    #[tokio::test]
    async fn nguoi_mua_hai_khach_cung_email_la_hai_tai_khoan() {
        TestDatabase::run(async |test| {
            let services = crate::testing::services(test).await;
            let a = services.tenant.clone();
            let b = TenantContext::new(
                TenantId::from_uuid(Uuid::now_v7()),
                "shop-b",
                "Shop B",
                TenantStatus::Active,
                services.database.clone(),
            );
            let users = &services.users;
            let in_a = users
                .create_end_user(&a, Actor::system(), end_user("ann@example.com"))
                .await
                .unwrap();
            let in_b = users
                .create_end_user(&b, Actor::system(), end_user("ANN@example.com"))
                .await
                .unwrap();
            assert_ne!(in_a.id, in_b.id);
            // Cùng khách: nhân sự và người dùng cuối cùng email là hai tài khoản; người dùng cuối thứ hai thì không.
            let staff =
                users.create(&a, Actor::system(), end_user("ann@example.com")).await.unwrap();
            assert_eq!((staff.realm, in_a.realm), (Realm::Staff, Realm::EndUser));
            let again =
                users.create_end_user(&a, Actor::system(), end_user("ann@example.com")).await;
            assert_eq!(again.unwrap_err().code(), "auth.email_taken");
            let found =
                users.find_by_email_in(&b, Realm::EndUser, "ann@example.com").await.unwrap();
            assert_eq!(found.map(|user| user.id), Some(in_b.id));
            assert_eq!(
                users.find_by_email(&b, "ann@example.com").await.unwrap(),
                None,
                "B không có nhân sự này"
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn nguoi_mua_khong_co_permission_nao() {
        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;
            let tenant = services.tenant.clone();
            // Đăng ký người dùng cuối mở mặc định, kể cả khi máy chủ tắt tự đăng ký của nhân sự.
            let body = json!({"email": "ann@example.com", "name": "Ann", "password": PASSWORD, "realm": "end_user"});
            let (status, _, accepted) =
                call(&app, "POST", "/registrations", None, Some(body)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");
            let staff = json!({"email": "bob@example.com", "name": "Bob", "password": PASSWORD});
            let (status, _, _) = call(&app, "POST", "/registrations", None, Some(staff)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "nhân sự vẫn theo cấu hình máy chủ");

            // Đăng nhập nhầm realm: như sai mật khẩu.
            let wrong = json!({"email": "ann@example.com", "password": PASSWORD});
            let (status, _, _) = call(&app, "POST", "/login", None, Some(wrong)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            let login = json!({"email": "ann@example.com", "password": PASSWORD, "realm": "end_user"});
            let (status, _, tokens) = call(&app, "POST", "/login", None, Some(login)).await;
            assert_eq!(status, StatusCode::OK, "{tokens}");
            let ann = format!("Bearer {}", tokens["data"]["access_token"].as_str().unwrap());
            let (_, _, me) = call(&app, "GET", "/me", Some(&ann), None).await;
            assert_eq!(me["data"]["permissions"], json!([]));
            let (status, _, _) = call(&app, "GET", "/users", Some(&ann), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN);

            // Không gán role được cho người dùng cuối; nhân sự quản lý người dùng cuối qua `/end-users`.
            let found = services.users.find_by_email_in(&tenant, Realm::EndUser, "ann@example.com");
            let ann_id = found.await.unwrap().unwrap().id.to_string();
            let admin_id = services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
            let write = tenant.db().begin_write().await.unwrap();
            crate::role::grant_admin(&write, &tenant, admin_id).await.unwrap();
            write.commit().await.unwrap();
            let ada = bearer(&app, "ada@example.com", PASSWORD).await;
            let roles = json!({"role_ids": []});
            let (status, _, refused) =
                call(&app, "PUT", &format!("/users/{ann_id}/roles"), Some(&ada), Some(roles)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
            let (status, _, _) = call(&app, "GET", &format!("/users/{ann_id}"), Some(&ada), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let (_, _, listed) = call(&app, "GET", "/end-users?q=ann", Some(&ada), None).await;
            assert_eq!(listed["data"][0]["id"], ann_id.as_str(), "{listed}");
            let (_, _, users) = call(&app, "GET", "/users", Some(&ada), None).await;
            assert!(users["data"].as_array().unwrap().iter().all(|user| user["id"] != ann_id.as_str()));
            let path = format!("/end-users/{ann_id}");
            let (status, _, disabled) =
                call(&app, "PATCH", &path, Some(&ada), Some(json!({"disabled": true}))).await;
            assert_eq!(status, StatusCode::OK, "{disabled}");
            let (status, _, _) = call(&app, "GET", "/me", Some(&ann), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "khoá: đăng xuất mọi nơi");
            let staff_path = format!("/end-users/{admin_id}");
            let (status, _, _) = call(&app, "GET", &staff_path, Some(&ada), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "nhân sự không phải người dùng cuối");
        })
        .await
        .unwrap();
    }
}
