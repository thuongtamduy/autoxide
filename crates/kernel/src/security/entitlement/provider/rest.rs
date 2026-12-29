//! REST handlers of limits (under `/api/v1/kernel`): they call exactly the `LimitService` functions the MCP tools
//! call. Setting levels is for platform staff only ([`require_platform`]): the `admin` role of every tenant has
//! every permission, so the permission alone is not enough.

use std::sync::Arc;

use axum::extract::{Path, State};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::LimitService;
use super::view::{DefaultLimits, LimitsInput, TenantLimits};
use crate::access::{Permission, Principal, Risk};
use crate::error::Error;
use crate::event::Actor;
use crate::response::{Data, Problem};
use crate::tenancy::TenantContext;
use crate::tenancy::admin::require_platform;
use crate::version::IfMatch;

/// See the default levels and each tenant's, with its usage (platform staff only).
pub(crate) const LIMITS_READ: Permission = Permission::new(
    "kernel.limits.read",
    "See the default limits and the limits and usage of every tenant (platform staff only).",
);

/// Set the default levels and each tenant's (platform staff only).
pub(crate) const LIMITS_MANAGE: Permission = Permission::new(
    "kernel.limits.manage",
    "Set the default limits and the limits of every tenant (platform staff only).",
)
.with_risk(Risk::Destructive);

/// See your own tenant's limits and usage.
pub(crate) const USAGE_READ: Permission =
    Permission::new("kernel.usage.read", "See your tenant's limits and how much of each is used.");

/// Get the default limits.
///
/// Requires `kernel.limits.read` and an account of the platform tenant. They apply to every tenant that has no level of
/// its own for the key.
#[utoipa::path(
    get,
    path = "/limits",
    extensions(("x-permissions" = json!(["kernel.limits.read"]))),
    operation_id = "get_default_limits",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The default levels.", body = Data<DefaultLimits>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.limits.read` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
    )
)]
async fn get_default_limits(
    State(service): State<Arc<LimitService>>,
    principal: Principal,
) -> Result<Data<DefaultLimits>, Error> {
    principal.require(&super::LIMITS_READ)?;
    require_platform(&principal)?;
    Ok(Data { data: service.defaults().await? })
}

/// Set the default limits.
///
/// Requires `kernel.limits.manage` and an account of the platform tenant. Replaces every default level (`{}`: none).
/// Takes effect at once on this server, on the others within `AUTOXIDE_TENANCY_CACHE_SECONDS`; what the tenants already
/// use is counted in the background.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[utoipa::path(
    put,
    path = "/limits",
    extensions(("x-approval" = json!("agent")), ("x-permissions" = json!(["kernel.limits.manage"]))),
    operation_id = "set_default_limits",
    security(("bearer" = [])),
    params(("If-Match" = Option<String>, Header, description = "The `version` you read. When given, the levels are changed only if nobody changed them since; otherwise `412`.")),
    request_body = LimitsInput,
    responses(
        (status = 200, description = "The default levels afterwards.", body = Data<DefaultLimits>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.limits.manage` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the levels changed since you read them; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A level is invalid (unknown limit key, negative); every problem is listed in `errors`.", body = Problem),
    )
)]
async fn set_default_limits(
    State(service): State<Arc<LimitService>>,
    principal: Principal,
    if_match: IfMatch,
    crate::http::ValidJson(input): crate::http::ValidJson<LimitsInput>,
) -> Result<Data<DefaultLimits>, Error> {
    principal.require(&super::LIMITS_MANAGE)?;
    require_platform(&principal)?;
    let expected = if_match.expected()?;
    Ok(Data { data: service.set_defaults(Actor::from(&principal), input.limits, expected).await? })
}

/// Get a tenant's limits and usage.
///
/// Requires `kernel.limits.read` and an account of the platform tenant. The tenant's own levels, and every limit with the
/// level that applies and its current use.
#[utoipa::path(
    get,
    path = "/tenants/{id}/limits",
    extensions(("x-permissions" = json!(["kernel.limits.read"]))),
    operation_id = "get_tenant_limits",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant.")),
    responses(
        (status = 200, description = "The tenant's limits and usage.", body = Data<TenantLimits>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.limits.read` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such tenant; code `tenant_not_found`.", body = Problem),
    )
)]
async fn get_tenant_limits(
    State(service): State<Arc<LimitService>>,
    principal: Principal,
    Path(id): Path<String>,
) -> Result<Data<TenantLimits>, Error> {
    principal.require(&super::LIMITS_READ)?;
    require_platform(&principal)?;
    let tenant = service.tenant(&id).await?;
    Ok(Data { data: service.status(tenant).await? })
}

/// Set a tenant's own limits.
///
/// Requires `kernel.limits.manage` and an account of the platform tenant. Replaces the tenant's own levels, which replace
/// the default ones for the keys listed (`null`: unlimited; `{}`: only the default levels apply), then counts what the
/// tenant already uses. Takes effect at once on this server, on the others within `AUTOXIDE_TENANCY_CACHE_SECONDS`. The
/// platform tenant is never limited.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[utoipa::path(
    put,
    path = "/tenants/{id}/limits",
    extensions(("x-approval" = json!("agent")), ("x-permissions" = json!(["kernel.limits.manage"]))),
    operation_id = "set_tenant_limits",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant."), ("If-Match" = Option<String>, Header, description = "The `version` you read. When given, the levels are changed only if nobody changed them since; otherwise `412`.")),
    request_body = LimitsInput,
    responses(
        (status = 200, description = "The tenant's limits and usage afterwards.", body = Data<TenantLimits>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.limits.manage` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such tenant; code `tenant_not_found`.", body = Problem),
        (status = 409, description = "The tenant is the platform tenant (`limits_platform_tenant`), or it was set aside to be deleted (`tenant_status_final`: a tenant whose provisioning never finished).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the levels changed since you read them; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A level is invalid (unknown limit key, negative); every problem is listed in `errors`.", body = Problem),
    )
)]
async fn set_tenant_limits(
    State(service): State<Arc<LimitService>>,
    principal: Principal,
    Path(id): Path<String>,
    if_match: IfMatch,
    crate::http::ValidJson(input): crate::http::ValidJson<LimitsInput>,
) -> Result<Data<TenantLimits>, Error> {
    principal.require(&super::LIMITS_MANAGE)?;
    require_platform(&principal)?;
    let expected = if_match.expected()?;
    let tenant = service.tenant(&id).await?;
    let actor = Actor::from(&principal);
    Ok(Data { data: service.set_tenant(actor, tenant, input.limits, expected).await? })
}

/// Get my tenant's limits and usage.
///
/// Requires `kernel.usage.read`. Every limit of the tenant the request is for, with how much is used (`used` is `null`
/// when nothing limits the tenant).
#[utoipa::path(
    get,
    path = "/usage",
    extensions(("x-permissions" = json!(["kernel.usage.read"]))),
    operation_id = "get_my_usage",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The tenant's limits and usage.", body = Data<TenantLimits>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.usage.read`; code `permission_denied`.", body = Problem),
    )
)]
async fn get_my_usage(
    State(service): State<Arc<LimitService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<TenantLimits>, Error> {
    principal.require(&super::USAGE_READ)?;
    Ok(Data { data: service.status(tenant.id()).await? })
}

/// Routes under `/api/v1/kernel`.
pub(super) fn routes(service: Arc<LimitService>) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(get_default_limits, set_default_limits))
        .routes(routes!(get_tenant_limits, set_tenant_limits))
        .routes(routes!(get_my_usage))
        .with_state(service)
}
