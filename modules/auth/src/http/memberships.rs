//! Membership theo nút của cây tổ chức: người làm ở nút nào với role nào.
//! `PUT /users/{id}/roles` cũ vẫn chạy: nó là membership ở nút gốc.

use autoxide_kernel::time::Timestamp;
use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use super::roles::RoleResponse;
use crate::permissions::{ROLES_MANAGE, USERS_READ};
use crate::role::conditions::Conditions;
use crate::role::{Membership, MembershipFilter, MembershipRow};

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        get_user_memberships,
        replace_user_memberships,
        list_memberships,
        count_memberships,
        get_my_memberships
    ]
}

/// The roles a user has in one organization unit.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MembershipResponse {
    /// The unit; the root unit has the id of the tenant.
    org_id: Uuid,
    /// Name of the unit, so a user who cannot read the organization tree still sees where they
    /// work; `null` when the unit no longer exists (or no organization module is installed).
    #[schema(example = "Store 1")]
    org_name: Option<String>,
    /// Type of the unit (see `GET /api/v1/organizations/unit-types`); `tenant` for the root, `null`
    /// like `org_name`.
    #[schema(example = "store")]
    org_unit_type: Option<String>,
    /// The roles there, sorted by name. A role grants each permission at its scope from this
    /// unit (`unit`: this unit, `subtree`: this unit and the units below it).
    roles: Vec<RoleResponse>,
    /// When the roles here take effect (IP ranges, working hours); `null`: always.
    conditions: Option<Conditions>,
    /// Roles here the user is only eligible for: in effect only while activated.
    eligible_role_ids: Vec<Uuid>,
    /// A warning, sorted by name: permissions these roles grant at scope `tenant` (every permission that is not
    /// unit-scoped, see `scoped` in `GET /api/v1/auth/permissions`). Given at a unit other than the root, they still
    /// apply across the whole tenant. Always empty at the root.
    #[schema(example = json!(["auth.users.read"]))]
    tenant_wide_permissions: Vec<String>,
}

impl MembershipResponse {
    /// `root`: nút gốc của khách. Role ở nhánh có permission độ sâu `tenant` (mọi permission không theo nút chỉ có độ
    /// sâu này) vẫn có hiệu lực cho cả khách: báo ra để người gán không tưởng nó chỉ ở nhánh đó.
    fn new(membership: Membership, root: Uuid) -> Self {
        let tenant_wide: BTreeSet<String> = if membership.org_id == root {
            BTreeSet::new()
        } else {
            membership
                .roles
                .iter()
                .flat_map(|role| role.grants.iter())
                .filter(|(_, scope)| *scope == autoxide_kernel::access::Scope::Tenant)
                .map(|(permission, _)| permission.clone())
                .collect()
        };
        MembershipResponse {
            org_id: membership.org_id,
            org_name: None,
            org_unit_type: None,
            roles: membership.roles.into_iter().map(RoleResponse::from).collect(),
            conditions: membership.conditions,
            eligible_role_ids: membership.eligible_role_ids,
            tenant_wide_permissions: tenant_wide.into_iter().collect(),
        }
    }
}

/// One role a user has in one unit.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MembershipRowResponse {
    id: Uuid,
    user_id: Uuid,
    /// The unit of the membership.
    org_id: Uuid,
    role_id: Uuid,
    #[schema(example = "store_manager")]
    role_name: String,
    /// `true` when the membership is on a unit above the one asked for with `org_id`: the user
    /// works there through it.
    inherited: bool,
    created_at: Timestamp,
}

impl From<MembershipRow> for MembershipRowResponse {
    fn from(row: MembershipRow) -> Self {
        MembershipRowResponse {
            id: row.id,
            user_id: row.user_id,
            org_id: row.org_id,
            role_id: row.role_id,
            role_name: row.role_name,
            inherited: row.inherited,
            created_at: row.created_at,
        }
    }
}

/// The roles to give in one unit.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MembershipRequest {
    /// The unit (see `GET /api/v1/organizations/units`); the id of the tenant is the root.
    org_id: Uuid,
    /// Ids of the roles in this unit.
    role_ids: Vec<Uuid>,
    /// When the roles here take effect: only from some IP ranges and / or during working hours,
    /// checked on every request. `null`: always. Left out: keep the conditions the user's
    /// membership at this unit already has (none for a new unit). Banned permissions of the roles
    /// always apply.
    #[serde(default, deserialize_with = "crate::http::oidc::present")]
    #[schema(value_type = Option<Conditions>, nullable)]
    conditions: Option<Option<Conditions>>,
    /// Roles of `role_ids` the user is only eligible for: they take effect only while the user
    /// activates them (`POST /api/v1/auth/me/role-activations`), with a reason, for a limited time
    /// and, when the role says so, after another person approves. Each must have an activation
    /// rule (`PUT /api/v1/auth/roles/{id}/activation`).
    #[serde(default)]
    eligible_role_ids: Vec<Uuid>,
}

/// Every unit a user should work in, with the roles there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MembershipsRequest {
    /// Replaces every membership the user had; `[]` removes all.
    memberships: Vec<MembershipRequest>,
}

/// Which memberships to list.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct MembershipsQuery {
    /// Only memberships on this unit (with `inherited=true`: also on the units above it).
    org_id: Option<Uuid>,
    /// Only memberships with this role.
    role_id: Option<Uuid>,
    /// Only the memberships of this user.
    user_id: Option<Uuid>,
    /// With `org_id`: also list memberships on the units above it, which reach it through
    /// `subtree` or `tenant` scopes. Default `false`.
    #[serde(default)]
    inherited: bool,
}

/// Một trang membership kèm tên nút (như [`memberships`]).
pub(crate) async fn membership_page(
    state: &HttpState,
    tenant: &TenantContext,
    page: Page<Membership>,
) -> Result<Page<MembershipResponse>, Error> {
    let data = memberships(state, tenant, page.data).await?;
    Ok(Page { data, pagination: page.pagination })
}

/// Câu trả lời kèm tên nút: tra mọi nút của danh sách (một trang, hay các nút vừa ghi) MỘT lần qua `OrgDirectory`,
/// không một câu mỗi nút.
pub(crate) async fn memberships(
    state: &HttpState,
    tenant: &TenantContext,
    list: Vec<Membership>,
) -> Result<Vec<MembershipResponse>, Error> {
    let root = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
    let mut data: Vec<MembershipResponse> =
        list.into_iter().map(|membership| MembershipResponse::new(membership, root)).collect();
    if let Some(orgs) = &state.orgs {
        let ids: Vec<_> = data
            .iter()
            .map(|response| autoxide_kernel::tenancy::OrgId::from_uuid(response.org_id))
            .collect();
        let units = orgs.units(tenant, &ids).await?;
        for response in &mut data {
            if let Some(unit) = units.iter().find(|unit| unit.id.as_uuid() == response.org_id) {
                response.org_name = Some(unit.name.clone());
                response.org_unit_type = Some(unit.unit_type.clone());
            }
        }
    }
    Ok(data)
}

/// List the organization units a user works in, with the roles there.
///
/// Requires `auth.users.read`. One entry per unit, by unit id (`order=desc` reverses it); paged
/// with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/users/{id}/memberships",
    permission = "auth.users.read",
    operation_id = "get_user_memberships",
    params(("id" = Uuid, Path, description = "Id of the user."), NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of units, by unit id.", body = Page<MembershipResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.read` (code `permission_denied`), or your API key is bound to a unit and the account does not have all its roles there (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn get_user_memberships(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<MembershipResponse>, Error> {
    principal.require(&USERS_READ)?;
    user_memberships(&state, &tenant, &principal, id, &PageRequest::try_from(page)?).await
}

/// Thân của `get_user_memberships`; tool MCP cùng gọi hàm này.
pub(crate) async fn user_memberships(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    page: &PageRequest,
) -> Result<Page<MembershipResponse>, Error> {
    principal.require(&USERS_READ)?;
    state.roles.require_visible(tenant, principal, &USERS_READ, id).await?;
    let list = state.roles.memberships_page(tenant, id, page).await?;
    membership_page(state, tenant, list).await
}

/// Replace every organization unit a user works in, and the roles there.
///
/// Requires `auth.roles.manage`. You can only give or take away roles whose permissions you have
/// yourself (and, to take one away, every permission it bans), in units you work in; the
/// built-in `admin` role only at the root unit. Takes effect on the
/// user's next request. The last user with the `admin` role cannot lose it. A role's permissions at scope `tenant`
/// apply across the whole tenant even at another unit; the answer lists them in `tenant_wide_permissions`.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    put,
    path = "/users/{id}/memberships",
    permission = "auth.roles.manage", approval = "agent",
    operation_id = "replace_user_memberships",
    params(
        ("id" = Uuid, Path, description = "Id of the user."),
        ("If-Match" = Option<String>, Header, description = "The `ETag` of `GET /api/v1/auth/users/{id}` (a service account: `GET /api/v1/auth/service-accounts/{id}`), read before the list you are editing: it changes when somebody replaces the user's memberships, or an invitation changes them (not when a role itself is edited or deleted). When given, the change is made only if nothing changed since; otherwise `412`."),
    ),
    request_body = MembershipsRequest,
    responses(
        (status = 200, description = "The user's memberships after the change.", body = Data<Vec<MembershipResponse>>, headers(("ETag" = String, description = "New version of the user: send it back in `If-Match` with the next change."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.roles.manage` (code `permission_denied`), or a membership given has a role with permissions you do not have as widely, or a membership taken away has a role you could not give or that bans a permission you do not have (code `auth.role_beyond_you`; for a role given, `errors` names it), or you changed or removed the conditions on your own membership (code `auth.own_conditions`), or you turned a role you are only eligible for into a lasting one for yourself (code `auth.own_eligible_role`), or a membership you add or change is at a unit that is not active (code `org_frozen`; keeping or removing one there is fine), or your API key is bound to a unit and the user does not have all their roles there (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "The change would leave no active admin (code `auth.last_admin`), or no active administrator would have two-step sign-in while the `admin` role requires two-step sign-in (code `auth.admin_needs_second_factor`). Or your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 422, description = "A unit or role is unknown, outside your scope, or listed twice, or a condition is malformed (`memberships[i].conditions.…`: an IP range, a day, a time or a time zone); see `errors`. Checked before the 403 for a role beyond you.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Read it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn replace_user_memberships(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<MembershipsRequest>,
) -> Result<Tagged<Vec<MembershipResponse>>, Error> {
    principal.require(&ROLES_MANAGE)?;
    let wanted = input
        .memberships
        .into_iter()
        .map(|entry| crate::role::MembershipWrite {
            org_id: entry.org_id,
            role_ids: entry.role_ids,
            conditions: entry.conditions.map(Option::unwrap_or_default),
            eligible: entry.eligible_role_ids,
        })
        .collect();
    let expected = if_match.expected()?;
    let (list, version) =
        state.roles.replace_memberships(&tenant, &principal, id, wanted, expected).await?;
    Ok(Tagged { version, data: memberships(&state, &tenant, list).await? })
}

/// List who works in which organization unit, with which role.
///
/// Requires `auth.users.read`. Filter by unit, role or user; with `org_id` and `inherited=true`,
/// memberships on the units above also count (marked `inherited`). Newest first unless
/// `order=asc`.
#[endpoint(
    get,
    path = "/memberships",
    permission = "auth.users.read",
    operation_id = "list_memberships",
    params(MembershipsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of memberships.", body = Page<MembershipRowResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A filter or paging parameter is invalid, e.g. `org_id` is not a UUID; code `validation_failed`, every problem in `errors`.", body = Problem),
    )
)]
async fn list_memberships(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<MembershipsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<MembershipRowResponse>, Error> {
    principal.require(&USERS_READ)?;
    let filter = MembershipFilter {
        org_id: filter.org_id,
        role_id: filter.role_id,
        user_id: filter.user_id,
        inherited: filter.inherited,
    };
    let page = PageRequest::try_from(page)?;
    let page = state.roles.list_memberships(&tenant, &principal, &filter, &page).await?;
    Ok(page.map(MembershipRowResponse::from))
}

/// How many people work in one organization unit.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MemberCountResponse {
    org_id: Uuid,
    /// People with a membership on this unit itself (each person once, whatever their roles).
    direct: u64,
    /// People with a membership on this unit or on a unit above it — the people
    /// `GET /api/v1/auth/memberships?org_id=…&inherited=true` lists.
    total: u64,
}

/// Count the people of every organization unit.
///
/// Requires `auth.users.read`. One entry per unit of the tree, by unit id (`order=desc` reverses
/// it; paged with `limit` / `cursor`), including units nobody works in — for showing a number next
/// to each unit without reading every membership. A tenant without a tree has one unit, its root. An API key bound to a
/// unit gets that unit and the units below it, counting only the accounts whose roles are all there.
#[endpoint(
    get,
    path = "/memberships/counts",
    permission = "auth.users.read",
    operation_id = "count_memberships",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of counts, one entry per unit, by unit id.", body = Page<MemberCountResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn count_memberships(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<MemberCountResponse>, Error> {
    principal.require(&USERS_READ)?;
    let page = PageRequest::try_from(page)?;
    member_count_page(&state, &tenant, &principal, &page).await
}

/// One page of the per-unit counts, by unit id.
// Trang keyset theo id nút (`OrgTree::units_page`); số người chỉ tính cho các nút của trang và tổ tiên của chúng.
pub(crate) async fn member_count_page(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    page: &PageRequest,
) -> Result<Page<MemberCountResponse>, Error> {
    principal.require(&USERS_READ)?;
    let counts = state.roles.member_counts_page(tenant, principal, page).await?;
    Ok(counts.map(MemberCountResponse::from))
}

impl From<crate::role::MemberCount> for MemberCountResponse {
    fn from(count: crate::role::MemberCount) -> Self {
        let to_u64 = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        MemberCountResponse {
            org_id: count.org_id,
            direct: to_u64(count.direct),
            total: to_u64(count.total),
        }
    }
}

/// List the organization units you work in, with your roles there.
///
/// Any signed-in user. One entry per unit, by unit id (`order=desc` reverses it); paged with
/// `limit` / `cursor`.
#[endpoint(
    get,
    path = "/me/memberships",
    signed_in,
    operation_id = "get_my_memberships",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of units, by unit id. Empty in a tenant entered through a support grant: what you may do there is in `GET /api/v1/auth/me`.", body = Page<MembershipResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn get_my_memberships(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<MembershipResponse>, Error> {
    let page = PageRequest::try_from(page)?;
    // Đang vào khách khác (hỗ trợ): không có membership ở khách đó — quyền đến từ lần
    // cấp hỗ trợ (`GET /me` cho permission và `access`).
    if principal.operator_from().is_some() {
        let total = page.wants_total().then_some(0);
        let pagination =
            autoxide_kernel::pagination::Pagination::new(page.limit(), None).with_total(total);
        return Ok(Page { data: Vec::new(), pagination });
    }
    let list = state.roles.memberships_page(&tenant, principal.user_id(), &page).await?;
    membership_page(&state, &tenant, list).await
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::event::Actor;
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::http::StatusCode;
    use serde_json::json;

    use crate::http::test_support::{PASSWORD, app, bearer, call};
    use crate::user::NewUser;

    /// Role có permission độ sâu `tenant` gán ở một nhánh: câu trả lời nêu các permission đó trong
    /// `tenant_wide_permissions` (chúng có hiệu lực cho cả khách); ở gốc thì rỗng. Cả SQLite và Postgres.
    #[tokio::test]
    async fn gan_o_nhanh_bao_permission_ca_khach() {
        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;
            let tenant = &services.tenant;
            let input = NewUser {
                email: "boss@example.com".to_owned(),
                name: "Boss".to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            services.users.create_with_roles(tenant, Actor::system(), input, true).await.unwrap();
            let admin = bearer(&app, "boss@example.com", PASSWORD).await;
            let branch = OrgId::from_uuid(uuid::Uuid::now_v7());
            let write =
                autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
            let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
            OrgTree::insert(&write, DEFAULT_TENANT, branch, root, 8).await.unwrap();
            write.commit().await.unwrap();
            let role = json!({
                "name": "branch-lead",
                "permissions": ["notes.read"],
                "grants": [{"permission": "auth.invitations.manage", "scope": "subtree"}],
            });
            let (status, _, role) = call(&app, "POST", "/roles", Some(&admin), Some(role)).await;
            assert_eq!(status, StatusCode::CREATED, "{role}");
            let role = role["data"]["id"].clone();
            let (_, _, me) = call(&app, "GET", "/users?limit=100", Some(&admin), None).await;
            let ada = me["data"]
                .as_array()
                .unwrap()
                .iter()
                .find(|user| user["email"] == "ada@example.com")
                .map(|user| user["id"].as_str().unwrap().to_owned())
                .unwrap();
            let path = format!("/users/{ada}/memberships");
            let body = json!({"memberships": [
                {"org_id": branch.as_uuid(), "role_ids": [role]},
                {"org_id": root.as_uuid(), "role_ids": [role]},
            ]});
            let (status, _, set) = call(&app, "PUT", &path, Some(&admin), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{set}");
            let warning = |org: OrgId| {
                set["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|entry| entry["org_id"] == json!(org.as_uuid()))
                    .map(|entry| entry["tenant_wide_permissions"].clone())
            };
            assert_eq!(warning(branch), Some(json!(["notes.read"])), "{set}");
            assert_eq!(warning(root), Some(json!([])), "{set}");
        })
        .await
        .unwrap();
    }

    /// Nút ngừng hoạt động: không thêm hay đổi membership ở đó (`org_frozen`), nhưng giữ nguyên hay gỡ membership có
    /// sẵn ở đó thì được. Cả SQLite và Postgres.
    #[tokio::test]
    async fn membership_o_nut_ngung_hoat_dong() {
        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;
            let tenant = &services.tenant;
            let input = NewUser {
                email: "boss@example.com".to_owned(),
                name: "Boss".to_owned(),
                password: Some(PASSWORD.to_owned()),
            };
            services.users.create_with_roles(tenant, Actor::system(), input, true).await.unwrap();
            let admin = bearer(&app, "boss@example.com", PASSWORD).await;
            let (branch, other) =
                (OrgId::from_uuid(uuid::Uuid::now_v7()), OrgId::from_uuid(uuid::Uuid::now_v7()));
            let write =
                autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
            let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
            OrgTree::insert(&write, DEFAULT_TENANT, branch, root, 8).await.unwrap();
            OrgTree::insert(&write, DEFAULT_TENANT, other, root, 8).await.unwrap();
            write.commit().await.unwrap();
            let (_, _, role) = call(
                &app,
                "POST",
                "/roles",
                Some(&admin),
                Some(json!({"name": "reader", "permissions": ["notes.read"]})),
            )
            .await;
            let role = role["data"]["id"].clone();
            let (_, _, users) = call(&app, "GET", "/users?limit=100", Some(&admin), None).await;
            let ada = users["data"]
                .as_array()
                .unwrap()
                .iter()
                .find(|user| user["email"] == "ada@example.com")
                .map(|user| user["id"].as_str().unwrap().to_owned())
                .unwrap();
            let path = format!("/users/{ada}/memberships");
            let at = |orgs: &[OrgId]| {
                let list: Vec<_> = orgs
                    .iter()
                    .map(|org| json!({"org_id": org.as_uuid(), "role_ids": [role.clone()]}))
                    .collect();
                json!({"memberships": list})
            };
            let (status, _, set) =
                call(&app, "PUT", &path, Some(&admin), Some(at(&[branch]))).await;
            assert_eq!(status, StatusCode::OK, "{set}");
            let write =
                autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
            OrgTree::set_writable(&write, DEFAULT_TENANT, branch, false).await.unwrap();
            OrgTree::set_writable(&write, DEFAULT_TENANT, other, false).await.unwrap();
            write.commit().await.unwrap();
            // Thêm ở nút đã khoá: từ chối, không đổi gì.
            let (status, _, refused) =
                call(&app, "PUT", &path, Some(&admin), Some(at(&[branch, other]))).await;
            assert_eq!(
                (status, refused["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_frozen")),
                "{refused}"
            );
            // Giữ nguyên membership ở nút đã khoá và thêm ở gốc: được; gỡ nó: được.
            let root_org = OrgId::from_uuid(DEFAULT_TENANT.as_uuid());
            let (status, _, kept) =
                call(&app, "PUT", &path, Some(&admin), Some(at(&[branch, root_org]))).await;
            assert_eq!(status, StatusCode::OK, "{kept}");
            let (status, _, removed) =
                call(&app, "PUT", &path, Some(&admin), Some(at(&[root_org]))).await;
            assert_eq!(status, StatusCode::OK, "{removed}");
        })
        .await
        .unwrap();
    }
}
