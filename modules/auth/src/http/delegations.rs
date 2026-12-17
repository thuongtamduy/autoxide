//! Uỷ quyền theo cây khách hàng và danh sách khách người gọi vào được (`/me/tenants`).

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest, page_of};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use crate::delegation::{Delegation, NewDelegation};
use crate::permissions::{DELEGATIONS_MANAGE, DELEGATIONS_READ};

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![list_delegations, grant_delegation, revoke_delegation, my_tenants, list_child_tenants]
}

/// A delegation: holders of a role of the parent tenant work in a child tenant with it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DelegationResponse {
    id: Uuid,
    /// The tenant that granted it (owner of the role).
    parent_tenant_id: Uuid,
    /// The tenant they may enter, with the header `Autoxide-Tenant`.
    child_tenant_id: Uuid,
    /// The role of the parent tenant; its holders (at the parent's root unit) get its
    /// permissions in the child.
    role_id: Uuid,
    /// The unit of the child tenant the permissions apply at.
    org_id: Uuid,
    reason: String,
    /// When it stops working by itself; `null`: until revoked.
    expires_at: Option<Timestamp>,
    /// When it was revoked; `null` while in force.
    revoked_at: Option<Timestamp>,
    created_at: Timestamp,
}

impl From<Delegation> for DelegationResponse {
    fn from(row: Delegation) -> Self {
        DelegationResponse {
            id: row.id,
            parent_tenant_id: row.tenant_id.as_uuid(),
            child_tenant_id: row.child_tenant_id,
            role_id: row.role_id,
            org_id: row.org_id,
            reason: row.reason,
            expires_at: row.expires_at,
            revoked_at: row.revoked_at,
            created_at: row.created_at,
        }
    }
}

/// Which delegations to list.
#[derive(Debug, Clone, Copy, Default, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Direction {
    /// Given by this tenant to its children (default).
    #[default]
    Outgoing,
    /// Received from the tenants above this one.
    Incoming,
}

#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct DelegationQuery {
    /// `outgoing` (default) or `incoming`.
    #[param(inline)]
    #[serde(default)]
    direction: Direction,
}

/// A new delegation to a child tenant.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DelegationRequest {
    /// A tenant below this one (its child, or a child of a child).
    child_tenant_id: Uuid,
    /// A role of this tenant. A role with every permission can only be delegated at the root
    /// unit of the child.
    role_id: Uuid,
    /// The unit of the child tenant the permissions apply at; omit for its root unit.
    org_id: Option<Uuid>,
    /// When it stops working by itself; omit for "until revoked".
    expires_at: Option<Timestamp>,
    /// Why, 1 to 500 characters; kept in both audit logs.
    reason: String,
}

/// List the delegations of this tenant.
///
/// Requires `auth.delegations.read`. `outgoing`: given to child tenants; `incoming`: received
/// from the tenants above. Newest first unless `order=asc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/delegations",
    permission = "auth.delegations.read",
    operation_id = "list_delegations",
    params(DelegationQuery, PageQuery),
    responses(
        (status = 200, description = "One page of delegations, newest first.", body = Page<DelegationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.delegations.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_delegations(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<DelegationQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<DelegationResponse>, Error> {
    principal.require(&DELEGATIONS_READ)?;
    let page = PageRequest::try_from(page)?;
    let rows = match query.direction {
        Direction::Outgoing => state.delegations.outgoing(&tenant, &page).await?,
        Direction::Incoming => state.delegations.incoming(&tenant, &page).await?,
    };
    Ok(rows.map(Into::into))
}

/// A tenant below this one (a child, or a child of a child…).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ChildTenantResponse {
    id: Uuid,
    /// The tenant right above it (this tenant for a direct child).
    parent_id: Uuid,
    /// Levels below this tenant: 1 for a child, 2 for a grandchild…
    #[schema(example = 1)]
    depth: u32,
    #[schema(example = "store-hanoi")]
    slug: String,
    name: String,
    /// `provisioning`, `active`, `suspended`, `maintenance` or `moving`.
    #[schema(example = "active")]
    status: String,
}

/// List the tenants below this one, to choose where a delegation goes.
///
/// Requires `auth.delegations.read` or `auth.delegations.manage`. In tree order: each tenant right
/// after its parent, the children of one parent by tenant id; `depth` says how far below
/// (`order=desc` reverses the whole list); paged with `limit` / `cursor`. Only names and states —
/// nothing of their data.
#[endpoint(
    get,
    path = "/delegations/tenants",
    permission = ["auth.delegations.read", "auth.delegations.manage"],
    operation_id = "list_child_tenants",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the tenants below this one, in tree order.", body = Page<ChildTenantResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.delegations.read` or `auth.delegations.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_child_tenants(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<ChildTenantResponse>, Error> {
    principal.require_any(&[&DELEGATIONS_READ, &DELEGATIONS_MANAGE])?;
    child_tenants(&state, &tenant, &principal, PageRequest::try_from(page)).await
}

/// Thân của `list_child_tenants`; tool MCP cùng gọi hàm này.
pub(crate) async fn child_tenants(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    page: Result<PageRequest, Error>,
) -> Result<Page<ChildTenantResponse>, Error> {
    // Quyền trước tham số trang: thiếu quyền là 403, không phải 422.
    principal.require_any(&[&DELEGATIONS_READ, &DELEGATIONS_MANAGE])?;
    let page = page?;
    // Trang keyset trên index `(path, id)` của sổ khách ở database điều khiển: con cháu của khách là một khoảng liên
    // tục của index, nên mỗi trang một câu dù cây sâu hay rộng.
    let children = state.delegations.tenants.tenant_descendants_page(tenant.id(), &page).await?;
    Ok(children.map(|child| ChildTenantResponse {
        id: child.id.as_uuid(),
        parent_id: child.parent_id.as_uuid(),
        depth: child.depth,
        slug: child.slug,
        name: child.name,
        status: child.status,
    }))
}

/// Let holders of a role work in a child tenant.
///
/// Requires `auth.delegations.manage` in the parent tenant, and every permission of the role at
/// least as widely as the role gives it (as for giving the role). People holding the role at this
/// tenant's root unit then call the API with their usual credentials and the header
/// `Autoxide-Tenant: <child id>`; they get the role's permissions at the given unit of the
/// child. Every change they make there is recorded with the delegation as the way in.
/// Revoking takes effect at their next request.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    post,
    path = "/delegations",
    permission = "auth.delegations.manage", approval = "agent",
    operation_id = "grant_delegation",
    request_body = DelegationRequest,
    responses(
        (status = 201, description = "The delegation is in force.", body = Data<DelegationResponse>, headers(("Location" = String, description = "Address of the new delegation."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.delegations.manage` (code `permission_denied`), or the role has permissions you do not have (code `auth.role_beyond_you`).", body = Problem),
        (status = 422, description = "The child is not below this tenant, the role or unit does not exist, the expiry is past, the reason is missing, or this is the platform tenant (code `auth.delegation_from_platform`; platform staff use support access); see `errors`.", body = Problem),
    )
)]
async fn grant_delegation(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<DelegationRequest>,
) -> Result<Created<DelegationResponse>, Error> {
    principal.require(&DELEGATIONS_MANAGE)?;
    let input = NewDelegation {
        child_tenant_id: input.child_tenant_id,
        role_id: input.role_id,
        org_id: input.org_id,
        expires_at: input.expires_at,
        reason: input.reason,
    };
    let row = state.delegations.grant(&tenant, &principal, input).await?;
    let path = format!("/auth/delegations/{}", row.id);
    Ok(Created::new(path, row.into()))
}

/// Revoke a delegation.
///
/// Requires `auth.delegations.manage` in the parent tenant that granted it, or in the child tenant that received
/// it. The people it let in lose access at their next request. Revoking again changes nothing.
#[endpoint(
    delete,
    path = "/delegations/{id}",
    permission = "auth.delegations.manage",
    operation_id = "revoke_delegation",
    params(("id" = Uuid, Path, description = "Id of the delegation.")),
    responses(
        (status = 200, description = "The delegation, revoked.", body = Data<DelegationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.delegations.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "This tenant neither granted nor received a delegation with this id; code `auth.delegation_not_found`.", body = Problem),
    )
)]
async fn revoke_delegation(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<DelegationResponse>, Error> {
    principal.require(&DELEGATIONS_MANAGE)?;
    let row = state.delegations.revoke(&tenant, &principal, id).await?;
    Ok(Data { data: row.into() })
}

/// A tenant you can work in.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MyTenantResponse {
    /// Send it in the header `Autoxide-Tenant` to work there.
    id: Uuid,
    #[schema(example = "acme-hanoi")]
    slug: String,
    name: String,
    /// `direct` (your own tenant), `delegation` (a parent tenant let your role in) or
    /// `support` (time-limited platform support access).
    #[schema(example = "direct")]
    access: String,
    /// The delegation or support grant; `null` for `direct`.
    access_id: Option<Uuid>,
    /// `true` when you must turn on two-step sign-in (`POST /api/v1/auth/me/mfa/totp`, or add a
    /// passkey) before your roles there work: some of them (`direct`, `delegation`) or all of them
    /// (`support`, which cannot be entered until then) are held back.
    mfa_required: bool,
}

/// List the tenants you can work in.
///
/// Any signed-in user. Your own tenant first, then the ones you may enter through a delegation,
/// then through a support grant (send the header `Autoxide-Tenant: <id>` with your usual
/// credentials); `order=desc` reverses the list; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/me/tenants",
    signed_in,
    operation_id = "list_my_tenants",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the tenants, your own first.", body = Page<MyTenantResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn my_tenants(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<MyTenantResponse>, Error> {
    let page = PageRequest::try_from(page)?;
    // Khách nhà: khách của credential, kể cả khi request đang vào khách khác. Không vào khách khác thì khách nhà chính
    // là khách của request: dùng luôn, không mở qua cửa xuyên khách.
    let home_id = principal.operator_from().unwrap_or(principal.tenant_id());
    let home = if home_id == tenant.id() {
        tenant
    } else {
        state
            .delegations
            .tenants
            .open_other_tenant(home_id, &crate::cross_tenant::HOME_TENANT)
            .await?
    };
    let user_id = principal.user_id();
    let own = state.users.own_account(&home, user_id).await?;
    let mut data = vec![MyTenantResponse {
        id: home.id().as_uuid(),
        slug: home.slug().to_owned(),
        name: home.name().to_owned(),
        access: "direct".to_owned(),
        access_id: None,
        mfa_required: own.is_some_and(|account| account.mfa_pending),
    }];
    if principal.realm() == autoxide_kernel::access::Realm::Staff {
        let delegations = state.delegations.usable(&home, user_id, None, None).await?;
        for delegation in &delegations {
            if data.iter().any(|known| known.id == delegation.child_tenant_id) {
                continue;
            }
            let Ok(child) = state
                .delegations
                .tenants
                .open_other_tenant(
                    TenantId::from_uuid(delegation.child_tenant_id),
                    &crate::cross_tenant::DELEGATION,
                )
                .await
            else {
                continue;
            };
            // Mọi role mở vào khách con này (một dòng mỗi khách, nhiều uỷ quyền có thể cùng khách).
            let roles: Vec<Uuid> = delegations
                .iter()
                .filter(|other| other.child_tenant_id == delegation.child_tenant_id)
                .map(|other| other.role_id)
                .collect();
            let withheld =
                state.delegations.withheld_by_mfa(&home, user_id, &child, &roles).await?;
            data.push(MyTenantResponse {
                id: child.id().as_uuid(),
                slug: child.slug().to_owned(),
                name: child.name().to_owned(),
                access: "delegation".to_owned(),
                access_id: Some(delegation.id),
                mfa_required: !withheld.is_empty(),
            });
        }
        // Nhân sự nền tảng: khách có lần cấp quyền vào hỗ trợ còn hạn.
        if home.is_platform() {
            for grant in state.support.live_for(principal.user_id(), None).await? {
                let target = TenantId::from_uuid(grant.target_tenant_id);
                if data.iter().any(|known| known.id == grant.target_tenant_id) {
                    continue;
                }
                let Ok(found) = state
                    .delegations
                    .tenants
                    .open_other_tenant(target, &crate::cross_tenant::SUPPORT)
                    .await
                else {
                    continue;
                };
                let mfa_required =
                    state.support.withheld_by_mfa(user_id, grant.role_id, &found).await?;
                data.push(MyTenantResponse {
                    id: found.id().as_uuid(),
                    slug: found.slug().to_owned(),
                    name: found.name().to_owned(),
                    access: "support".to_owned(),
                    access_id: Some(grant.id),
                    mfa_required,
                });
            }
        }
    }
    // Gộp từ nhiều nguồn và nhiều database (khách nhà, uỷ quyền ở database của khách nhà, lần cấp hỗ trợ ở
    // khách nền tảng; tên mỗi khách tra sổ khách): phân trang trong bộ nhớ (như
    // độ trễ `reporting`). Khoá giữ thứ tự: hạng đường vào (0 nhà, 1 uỷ quyền, 2 hỗ trợ) rồi id khách — mỗi
    // khách chỉ một dòng. Không có trần cứng; trần mềm là tập của MỘT người: 1 khách nhà + uỷ quyền còn hiệu lực cho
    // các role người đó giữ ở nút gốc (đọc qua `auth_delegation_role_live_idx`) + lần cấp hỗ trợ còn hạn của người đó
    // — vài chục dòng trong thực tế. Keyset trong database không làm được vì ba nguồn nằm ở database khác nhau.
    page_of(
        data,
        |tenant| {
            let rank = match tenant.access.as_str() {
                "direct" => 0,
                "delegation" => 1,
                _ => 2,
            };
            format!("{rank}{}", tenant.id)
        },
        &page,
    )
}
