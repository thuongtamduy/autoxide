//! REST handlers of plans (under `/api/v1/kernel`): they call exactly the `PlanService` functions the MCP tools
//! call. Managing plans is for platform staff only ([`require_platform`]): the `admin` role of every tenant has
//! every permission, so the permission alone is not enough.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::PlanService;
use super::view::{NewPlan, Plan, PlanChanges, TenantPlanInput, TenantPlanStatus};
use crate::access::{Permission, Principal, Risk};
use crate::error::Error;
use crate::event::Actor;
use crate::pagination::{Page, PageQuery, PageRequest};
use crate::response::{Created, Data, Problem};
use crate::tenancy::TenantContext;
use crate::tenancy::admin::require_platform;
use crate::version::{IfMatch, Tagged};

/// See the plans and which plan each tenant is on, with its usage (platform staff only).
pub(crate) const PLANS_READ: Permission = Permission::new(
    "kernel.plans.read",
    "See the plans and the plan, limits and usage of every tenant (platform staff only).",
);

/// Create, change and delete plans, and put tenants on them (platform staff only).
pub(crate) const PLANS_MANAGE: Permission = Permission::new(
    "kernel.plans.manage",
    "Create, change and delete plans, and put tenants on a plan with their own limits (platform \
     staff only).",
)
.with_risk(Risk::Destructive);

/// See your own tenant's plan, limits and usage.
pub(crate) const USAGE_READ: Permission = Permission::new(
    "kernel.usage.read",
    "See your tenant's plan, what it includes and how much of each limit is used.",
);

/// List the plans.
///
/// Requires `kernel.plans.read` and an account of the platform tenant. Oldest first unless `order=desc`.
#[utoipa::path(
    get,
    path = "/plans",
    extensions(("x-permissions" = json!(["kernel.plans.read"]))),
    operation_id = "list_plans",
    security(("bearer" = [])),
    params(PageQuery),
    responses(
        (status = 200, description = "One page of plans.", body = Page<Plan>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.plans.read` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_plans(
    State(service): State<Arc<PlanService>>,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<Plan>, Error> {
    principal.require(&super::PLANS_READ)?;
    require_platform(&principal)?;
    service.list_plans(&PageRequest::try_from(page)?).await
}

/// Create a plan.
///
/// Requires `kernel.plans.manage` and an account of the platform tenant. Modules and features default to
/// `["*"]` (everything); a limit the plan does not list does not limit its tenants. With `is_default`, the plan
/// applies to every tenant without one assigned (the previous default stops being one). Other servers see the
/// change within `AUTOXIDE_TENANCY_CACHE_SECONDS`.
#[utoipa::path(
    post,
    path = "/plans",
    extensions(("x-permissions" = json!(["kernel.plans.manage"]))),
    operation_id = "create_plan",
    security(("bearer" = [])),
    request_body = NewPlan,
    responses(
        (status = 201, description = "The plan.", body = Data<Plan>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.plans.manage` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 409, description = "Another plan has the code; code `plan_code_taken`.", body = Problem),
        (status = 422, description = "A value is invalid (an unknown module, feature or limit key, a negative level); every problem is listed in `errors`.", body = Problem),
    )
)]
async fn create_plan(
    State(service): State<Arc<PlanService>>,
    principal: Principal,
    crate::http::ValidJson(input): crate::http::ValidJson<NewPlan>,
) -> Result<Created<Plan>, Error> {
    principal.require(&super::PLANS_MANAGE)?;
    require_platform(&principal)?;
    let plan = service.create_plan(Actor::from(&principal), input).await?;
    Ok(Created::new(format!("/kernel/plans/{}", plan.id), plan))
}

/// Get a plan.
///
/// Requires `kernel.plans.read` and an account of the platform tenant.
#[utoipa::path(
    get,
    path = "/plans/{plan}",
    extensions(("x-permissions" = json!(["kernel.plans.read"]))),
    operation_id = "get_plan",
    security(("bearer" = [])),
    params(("plan" = String, Path, description = "Id or code of the plan.")),
    responses(
        (status = 200, description = "The plan.", body = Data<Plan>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.plans.read` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such plan; code `plan_not_found`.", body = Problem),
    )
)]
async fn get_plan(
    State(service): State<Arc<PlanService>>,
    principal: Principal,
    Path(plan): Path<String>,
) -> Result<Tagged<Plan>, Error> {
    principal.require(&super::PLANS_READ)?;
    require_platform(&principal)?;
    let plan = service.get_plan(&plan).await?;
    Ok(Tagged { version: plan.updated_at, data: plan })
}

/// Change a plan.
///
/// Requires `kernel.plans.manage` and an account of the platform tenant. A field left out stays; `limits`
/// replaces every level. The change applies to every tenant on the plan: at once on this server, on the
/// others within `AUTOXIDE_TENANCY_CACHE_SECONDS`.
#[utoipa::path(
    patch,
    path = "/plans/{plan}",
    extensions(("x-permissions" = json!(["kernel.plans.manage"]))),
    operation_id = "update_plan",
    security(("bearer" = [])),
    params(("plan" = String, Path, description = "Id or code of the plan."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = PlanChanges,
    responses(
        (status = 200, description = "The plan after the change.", body = Data<Plan>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.plans.manage` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such plan; code `plan_not_found`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; every problem is listed in `errors`.", body = Problem),
    )
)]
async fn update_plan(
    State(service): State<Arc<PlanService>>,
    principal: Principal,
    Path(plan): Path<String>,
    if_match: IfMatch,
    crate::http::ValidJson(changes): crate::http::ValidJson<PlanChanges>,
) -> Result<Tagged<Plan>, Error> {
    principal.require(&super::PLANS_MANAGE)?;
    require_platform(&principal)?;
    let expected = if_match.expected()?;
    let plan = service.update_plan(Actor::from(&principal), &plan, changes, expected).await?;
    Ok(Tagged { version: plan.updated_at, data: plan })
}

/// Delete a plan.
///
/// Requires `kernel.plans.manage` and an account of the platform tenant. Refused while a tenant is on the plan.
/// Deleting the default plan leaves the tenants without a plan unlimited.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[utoipa::path(
    delete,
    path = "/plans/{plan}",
    extensions(("x-approval" = json!("agent")), ("x-permissions" = json!(["kernel.plans.manage"]))),
    operation_id = "delete_plan",
    security(("bearer" = [])),
    params(("plan" = String, Path, description = "Id or code of the plan."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the plan is deleted only if nobody changed it since; otherwise `412`.")),
    responses(
        (status = 204, description = "The plan is deleted."),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.plans.manage` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such plan; code `plan_not_found`.", body = Problem),
        (status = 409, description = "Tenants are on the plan; code `plan_in_use`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the plan changed since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_plan(
    State(service): State<Arc<PlanService>>,
    principal: Principal,
    Path(plan): Path<String>,
    if_match: IfMatch,
) -> Result<StatusCode, Error> {
    principal.require(&super::PLANS_MANAGE)?;
    require_platform(&principal)?;
    service.delete_plan(Actor::from(&principal), &plan, if_match.expected()?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Get a tenant's plan and usage.
///
/// Requires `kernel.plans.read` and an account of the platform tenant. The plan that applies (assigned, the
/// default one, or none), the tenant's own levels, and every limit with its level and current use.
#[utoipa::path(
    get,
    path = "/tenants/{id}/plan",
    extensions(("x-permissions" = json!(["kernel.plans.read"]))),
    operation_id = "get_tenant_plan",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant.")),
    responses(
        (status = 200, description = "The tenant's plan, limits and usage.", body = Data<TenantPlanStatus>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.plans.read` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such tenant; code `tenant_not_found`.", body = Problem),
    )
)]
async fn get_tenant_plan(
    State(service): State<Arc<PlanService>>,
    principal: Principal,
    Path(id): Path<String>,
) -> Result<Data<TenantPlanStatus>, Error> {
    principal.require(&super::PLANS_READ)?;
    require_platform(&principal)?;
    let tenant = service.tenant(&id).await?;
    Ok(Data { data: service.status(tenant).await? })
}

/// Put a tenant on a plan.
///
/// Requires `kernel.plans.manage` and an account of the platform tenant. Replaces the tenant's plan and its own
/// levels (`limits`, replacing the plan's for the keys listed), then counts what the tenant already uses. Takes
/// effect at once on this server, on the others within `AUTOXIDE_TENANCY_CACHE_SECONDS`. The platform tenant
/// cannot be put on a plan, nor a tenant that is deleted, merged into another or set aside to be deleted.
#[utoipa::path(
    put,
    path = "/tenants/{id}/plan",
    extensions(("x-permissions" = json!(["kernel.plans.manage"]))),
    operation_id = "set_tenant_plan",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant.")),
    request_body = TenantPlanInput,
    responses(
        (status = 200, description = "The tenant's plan, limits and usage afterwards.", body = Data<TenantPlanStatus>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.plans.manage` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such tenant or plan; code `tenant_not_found` or `plan_not_found`.", body = Problem),
        (status = 409, description = "The tenant is the platform tenant (`plan_platform_tenant`), or it was set aside to be deleted (`tenant_status_final`: a tenant whose provisioning never finished).", body = Problem),
        (status = 412, description = "The tenant's status changed while it was being put on the plan; code `precondition_failed`. Call again.", body = Problem),
        (status = 422, description = "A level is invalid (unknown limit key, negative); every problem is listed in `errors`.", body = Problem),
    )
)]
async fn set_tenant_plan(
    State(service): State<Arc<PlanService>>,
    principal: Principal,
    Path(id): Path<String>,
    crate::http::ValidJson(input): crate::http::ValidJson<TenantPlanInput>,
) -> Result<Data<TenantPlanStatus>, Error> {
    principal.require(&super::PLANS_MANAGE)?;
    require_platform(&principal)?;
    let tenant = service.tenant(&id).await?;
    Ok(Data { data: service.assign(Actor::from(&principal), tenant, input).await? })
}

/// Take a tenant off its plan.
///
/// Requires `kernel.plans.manage` and an account of the platform tenant. The tenant gets the default plan, or no
/// limits when there is none. A tenant without a plan assigned: nothing changes.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[utoipa::path(
    delete,
    path = "/tenants/{id}/plan",
    extensions(("x-approval" = json!("agent")), ("x-permissions" = json!(["kernel.plans.manage"]))),
    operation_id = "remove_tenant_plan",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant."), ("If-Match" = Option<String>, Header, description = "The `version` of `GET /api/v1/kernel/tenants/{id}/plan`. When given, the tenant is taken off its plan only if its assignment is still the one you read; otherwise `412`.")),
    responses(
        (status = 204, description = "The tenant has no plan assigned."),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.plans.manage` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such tenant; code `tenant_not_found`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the tenant was put on a plan again, or taken off it, since you read it; code `precondition_failed`.", body = Problem),
    )
)]
async fn remove_tenant_plan(
    State(service): State<Arc<PlanService>>,
    principal: Principal,
    Path(id): Path<String>,
    if_match: IfMatch,
) -> Result<StatusCode, Error> {
    principal.require(&super::PLANS_MANAGE)?;
    require_platform(&principal)?;
    let expected = if_match.expected()?;
    let tenant = service.tenant(&id).await?;
    service.unassign(Actor::from(&principal), tenant, expected).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Get my tenant's plan and usage.
///
/// Requires `kernel.usage.read`. The plan of the tenant the request is for, what it includes and how much of
/// each limit is used (`used` is `null` when nothing limits the tenant).
#[utoipa::path(
    get,
    path = "/plan",
    extensions(("x-permissions" = json!(["kernel.usage.read"]))),
    operation_id = "get_my_plan",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The tenant's plan, limits and usage.", body = Data<TenantPlanStatus>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.usage.read`; code `permission_denied`.", body = Problem),
    )
)]
async fn get_my_plan(
    State(service): State<Arc<PlanService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<TenantPlanStatus>, Error> {
    principal.require(&super::USAGE_READ)?;
    Ok(Data { data: service.status(tenant.id()).await? })
}

/// Routes under `/api/v1/kernel`.
pub(super) fn routes(service: Arc<PlanService>) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_plans, create_plan))
        .routes(routes!(get_plan, update_plan, delete_plan))
        .routes(routes!(get_tenant_plan, set_tenant_plan, remove_tenant_plan))
        .routes(routes!(get_my_plan))
        .with_state(service)
}
