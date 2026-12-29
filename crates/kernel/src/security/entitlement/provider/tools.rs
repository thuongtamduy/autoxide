//! MCP tools of limits: they call exactly the `LimitService` functions REST calls, with the same permission and
//! the same platform-staff check.

use std::sync::Arc;

use serde::Deserialize;
use utoipa::ToSchema;

use super::view::Levels;
use super::{LIMITS_MANAGE, LIMITS_READ, LimitService, USAGE_READ};
use crate::access::Principal;
use crate::event::Actor;
use crate::http::Validate;
use crate::mcp::{NoInput, Tool};
use crate::tenancy::TenantContext;
use crate::tenancy::admin::require_platform;

/// The default levels to set.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DefaultLimitsSet {
    /// Level of each limit by key (`null`: unlimited), replacing the whole map; `{}`: none.
    #[schema(value_type = std::collections::BTreeMap<String, Option<i64>>)]
    limits: Levels,
    /// The `version` you read. When given, the levels are changed only if nobody changed them since; otherwise
    /// `precondition_failed`. Omit to change them without checking.
    version: Option<String>,
}

/// Which tenant.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TenantLimitsRef {
    /// Id or slug of the tenant.
    #[validate(length(min = 1, max = 63))]
    tenant: String,
}

/// The own levels of a tenant to set.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TenantLimitsSet {
    /// Id or slug of the tenant.
    #[validate(length(min = 1, max = 63))]
    tenant: String,
    /// Level of each limit by key (`null`: unlimited), replacing the default ones for the keys listed. Replaces the whole
    /// map; `{}`: only the default levels apply.
    #[schema(value_type = std::collections::BTreeMap<String, Option<i64>>)]
    limits: Levels,
    /// The `version` you read. When given, the levels are changed only if nobody changed them since; otherwise
    /// `precondition_failed`. Omit to change them without checking.
    version: Option<String>,
}

/// The MCP tools of limits.
pub(super) fn all(service: Arc<LimitService>) -> Vec<Tool> {
    let (get, set, tenant_get, tenant_set, mine) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service);
    vec![
        Tool::new(
            "get_default_limits",
            "Get the default limits: the level of each limit for every tenant without one of its own (platform \
             staff only).",
            move |_tenant: TenantContext, principal: Principal, _: NoInput| {
                let get = get.clone();
                async move {
                    require_platform(&principal)?;
                    get.defaults().await
                }
            },
        )
        .requires(LIMITS_READ)
        .read_only(),
        Tool::new(
            "set_default_limits",
            "Set the default limits, replacing every default level (`null`: unlimited; an unlisted limit does not \
             limit) (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: DefaultLimitsSet| {
                let set = set.clone();
                async move {
                    require_platform(&principal)?;
                    let version = crate::version::expected(input.version.as_deref())?;
                    set.set_defaults(Actor::from(&principal), input.limits, version).await
                }
            },
        )
        .idempotent()
        .requires_approval_for_agent()
        .requires(LIMITS_MANAGE),
        Tool::new(
            "get_tenant_limits",
            "Get a tenant's own limit levels, and every limit with the level that applies and its current use \
             (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: TenantLimitsRef| {
                let get = tenant_get.clone();
                async move {
                    require_platform(&principal)?;
                    let tenant = get.tenant(&input.tenant).await?;
                    get.status(tenant).await
                }
            },
        )
        .requires(LIMITS_READ)
        .read_only(),
        Tool::new(
            "set_tenant_limits",
            "Set a tenant's own limit levels, replacing the default ones for the keys listed; returns the tenant's \
             limits and usage (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: TenantLimitsSet| {
                let set = tenant_set.clone();
                async move {
                    require_platform(&principal)?;
                    let version = crate::version::expected(input.version.as_deref())?;
                    let tenant = set.tenant(&input.tenant).await?;
                    set.set_tenant(Actor::from(&principal), tenant, input.limits, version).await
                }
            },
        )
        .idempotent()
        .requires_approval_for_agent()
        .requires(LIMITS_MANAGE),
        Tool::new(
            "get_my_usage",
            "Tell the current tenant's limits and how much of each is used.",
            move |tenant: TenantContext, _principal: Principal, _: NoInput| {
                let mine = mine.clone();
                async move { mine.status(tenant.id()).await }
            },
        )
        .requires(USAGE_READ)
        .read_only(),
    ]
}
