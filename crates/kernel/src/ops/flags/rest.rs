//! REST handlers of feature flags: `/api/v1/kernel/flags` (manage) and `/api/v1/me/feature-flags` (read your own).
//! They call exactly the `FlagService` functions the MCP tools call.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::FlagService;
use super::store::{FlagView, MyFlag, RolloutInput, TenantInput};
use crate::access::{Permission, Principal};
use crate::error::Error;
use crate::pagination::{Page, PageQuery, PageRequest};
use crate::response::{Data, Problem};
use crate::tenancy::TenantContext;
use crate::tenancy::admin::require_platform;

/// See the feature flags and your tenant's overrides.
pub(crate) const FLAGS_READ: Permission = Permission::new(
    "kernel.flags.read",
    "See the feature flags of the installed modules, their platform-wide rollout and your tenant's overrides.",
);

/// Turn feature flags on or off for your own tenant.
pub(crate) const FLAGS_MANAGE: Permission = Permission::new(
    "kernel.flags.manage",
    "Turn the feature flags of the installed modules on or off for your tenant.",
);

/// Set the platform-wide default and rollout percentage of a feature flag (platform staff only).
pub(crate) const FLAGS_ROLLOUT: Permission = Permission::new(
    "kernel.flags.rollout",
    "Set the platform-wide default and rollout percentage of a feature flag, for every tenant \
     (platform staff only).",
);

/// List the feature flags.
///
/// Requires `kernel.flags.read`. Every flag the installed modules declare, by key, with its platform-wide
/// default and rollout percentage and your tenant's override.
#[utoipa::path(
    get,
    path = "/flags",
    extensions(("x-permissions" = json!(["kernel.flags.read"]))),
    operation_id = "list_feature_flags",
    security(("bearer" = [])),
    params(PageQuery),
    responses(
        (status = 200, description = "One page of feature flags, by key.", body = Page<FlagView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.flags.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_feature_flags(
    State(service): State<Arc<FlagService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<FlagView>, Error> {
    principal.require(&FLAGS_READ)?;
    service.list(&tenant, &PageRequest::try_from(page)?).await
}

/// Set a feature flag's platform-wide rollout.
///
/// Requires `kernel.flags.rollout` and an account of the platform tenant. `enabled` replaces the declared default
/// for every tenant; `rollout_percent` turns the flag on for that share of users (a stable hash of the flag and the
/// user, so raising it never turns it off for anyone). Both replace the stored values (`null` clears). A tenant's
/// own override still wins. Other servers see the change within `AUTOXIDE_TENANCY_CACHE_SECONDS`.
#[utoipa::path(
    put,
    path = "/flags/{key}",
    extensions(("x-permissions" = json!(["kernel.flags.rollout"]))),
    operation_id = "set_feature_flag_rollout",
    security(("bearer" = [])),
    params(("key" = String, Path, description = "Key of the flag, `<module>.<name>`.")),
    request_body = RolloutInput,
    responses(
        (status = 200, description = "The flag after the change.", body = Data<FlagView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.flags.rollout` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No installed module declares the flag; code `feature_flag_not_found`.", body = Problem),
        (status = 422, description = "`rollout_percent` is not from 0 to 100; see `errors`.", body = Problem),
    )
)]
async fn set_feature_flag_rollout(
    State(service): State<Arc<FlagService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
    crate::http::ValidJson(input): crate::http::ValidJson<RolloutInput>,
) -> Result<Data<FlagView>, Error> {
    principal.require(&FLAGS_ROLLOUT)?;
    require_platform(&principal)?;
    Ok(Data { data: service.set_rollout(&tenant, &principal, &key, input).await? })
}

/// Turn a feature flag on or off for your tenant.
///
/// Requires `kernel.flags.manage` at the tenant's root unit. The override applies to every user of your tenant and wins over the
/// platform-wide rollout; remove it with `DELETE` to follow the rollout again.
#[utoipa::path(
    put,
    path = "/flags/{key}/tenant",
    extensions(("x-permissions" = json!(["kernel.flags.manage"]))),
    operation_id = "set_tenant_feature_flag",
    security(("bearer" = [])),
    params(("key" = String, Path, description = "Key of the flag, `<module>.<name>`.")),
    request_body = TenantInput,
    responses(
        (status = 200, description = "The flag after the change.", body = Data<FlagView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.flags.manage` (code `permission_denied`), or it is held only below the tenant's root unit (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No installed module declares the flag; code `feature_flag_not_found`.", body = Problem),
        (status = 422, description = "The body is invalid; see `errors`.", body = Problem),
    )
)]
async fn set_tenant_feature_flag(
    State(service): State<Arc<FlagService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
    crate::http::ValidJson(input): crate::http::ValidJson<TenantInput>,
) -> Result<Data<FlagView>, Error> {
    principal.require_at_root(&FLAGS_MANAGE)?;
    Ok(Data { data: service.set_override(&tenant, &principal, &key, Some(input.enabled)).await? })
}

/// Remove your tenant's override of a feature flag.
///
/// Requires `kernel.flags.manage` at the tenant's root unit. Your tenant follows the platform-wide rollout again. Removing an override that
/// does not exist changes nothing.
#[utoipa::path(
    delete,
    path = "/flags/{key}/tenant",
    extensions(("x-permissions" = json!(["kernel.flags.manage"]))),
    operation_id = "remove_tenant_feature_flag",
    security(("bearer" = [])),
    params(("key" = String, Path, description = "Key of the flag, `<module>.<name>`.")),
    responses(
        (status = 200, description = "The flag after the change.", body = Data<FlagView>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.flags.manage` (code `permission_denied`), or it is held only below the tenant's root unit (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No installed module declares the flag; code `feature_flag_not_found`.", body = Problem),
    )
)]
async fn remove_tenant_feature_flag(
    State(service): State<Arc<FlagService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(key): Path<String>,
) -> Result<Data<FlagView>, Error> {
    principal.require_at_root(&FLAGS_MANAGE)?;
    Ok(Data { data: service.set_override(&tenant, &principal, &key, None).await? })
}

/// List my feature flags.
///
/// Any signed-in caller: every declared flag, by key, as it applies to you (your tenant's override, then the
/// rollout, then the default). Show or hide the features they guard; the server checks the flag again on every call.
#[utoipa::path(
    get,
    path = "/feature-flags",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_my_feature_flags",
    security(("bearer" = [])),
    params(PageQuery),
    responses(
        (status = 200, description = "One page of your feature flags, by key.", body = Page<MyFlag>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_my_feature_flags(
    State(service): State<Arc<FlagService>>,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<MyFlag>, Error> {
    service.mine(&principal, &PageRequest::try_from(page)?).await
}

/// Routes under `/api/v1/kernel`.
pub(crate) fn routes(service: Arc<FlagService>) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_feature_flags))
        .routes(routes!(set_feature_flag_rollout))
        .routes(routes!(set_tenant_feature_flag, remove_tenant_feature_flag))
        .with_state(service)
}

/// Routes under `/api/v1/me`.
pub(crate) fn me_routes(service: Arc<FlagService>) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(list_my_feature_flags)).with_state(service)
}
