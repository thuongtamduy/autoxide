//! MCP tools of plans: they call exactly the `PlanService` functions REST calls, with the same permission and
//! the same platform-staff check.

use std::sync::Arc;

use serde::Deserialize;
use utoipa::ToSchema;

use super::view::{Levels, NewPlan, PlanChanges, TenantPlanInput};
use super::{PLANS_MANAGE, PLANS_READ, PlanService, USAGE_READ};
use crate::access::Principal;
use crate::error::Error;
use crate::event::Actor;
use crate::http::Validate;
use crate::mcp::{Deleted, NoInput, PageInput, Tool};
use crate::tenancy::TenantContext;
use crate::tenancy::admin::require_platform;
use crate::time::Timestamp;
use crate::version::IfMatch;

/// Which plan.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanRef {
    /// Id or code of the plan.
    #[validate(length(min = 1, max = 64))]
    plan: String,
}

/// Which plan to delete.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanDeletion {
    /// Id or code of the plan.
    #[validate(length(min = 1, max = 64))]
    plan: String,
    /// The version of the plan you read (its `updated_at`, the `ETag` of REST). When given, the plan is deleted only if
    /// nobody changed it since; otherwise `precondition_failed`. Omit to delete it without checking.
    version: Option<String>,
}

/// Changes to one plan; a field left out stays as it is.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanUpdate {
    /// Id or code of the plan.
    #[validate(length(min = 1, max = 64))]
    plan: String,
    /// New name shown to people, 1 to 200 characters.
    #[validate(length(min = 1, max = 200))]
    name: Option<String>,
    /// `true`: make it the default plan; `false`: no default plan afterwards if it was the one.
    is_default: Option<bool>,
    /// Replaces the list of modules (`["*"]`: every module).
    modules: Option<Vec<String>>,
    /// Replaces the list of features (`["*"]`: every feature).
    features: Option<Vec<String>>,
    /// Replaces every limit level (`null`: unlimited).
    #[schema(value_type = Option<std::collections::BTreeMap<String, Option<i64>>>)]
    limits: Option<Levels>,
    /// The version of the plan you read (its `updated_at`, the `ETag` of REST). When given, the change is made only if
    /// nobody changed the plan since; otherwise `precondition_failed`. Omit to change it without checking.
    version: Option<String>,
}

/// Which tenant.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TenantPlanRef {
    /// Id or slug of the tenant.
    #[validate(length(min = 1, max = 63))]
    tenant: String,
}

/// Which tenant to take off its plan.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TenantPlanRemoval {
    /// Id or slug of the tenant.
    #[validate(length(min = 1, max = 63))]
    tenant: String,
    /// The `version` of `kernel.get_tenant_plan`. When given, the tenant is taken off its plan only if its assignment is
    /// still the one you read; otherwise `precondition_failed`. Omit to do it without checking.
    version: Option<String>,
}

/// The plan to put a tenant on.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TenantPlanSet {
    /// Id or slug of the tenant.
    #[validate(length(min = 1, max = 63))]
    tenant: String,
    /// Id or code of the plan.
    #[validate(length(min = 1, max = 64))]
    plan: String,
    /// The tenant's own levels replacing the plan's for the keys listed (`null`: unlimited).
    #[serde(default)]
    #[schema(value_type = std::collections::BTreeMap<String, Option<i64>>)]
    limits: Levels,
}

/// The version a tool was given, checked like the `If-Match` of REST (left out: no check), with the same 412.
fn expected(version: Option<&str>) -> Result<Option<Timestamp>, Error> {
    version.map_or(Ok(None), |version| IfMatch::from_value(version).expected())
}

/// The MCP tools of plans.
pub(super) fn all(service: Arc<PlanService>) -> Vec<Tool> {
    let (list, get, create, update, delete) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    let (tenant_get, tenant_set, tenant_remove, mine) =
        (service.clone(), service.clone(), service.clone(), service);
    vec![
        Tool::new(
            "list_plans",
            "List the plans of the platform with their modules, features and limit levels, oldest \
             first (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: PageInput| {
                let list = list.clone();
                async move {
                    require_platform(&principal)?;
                    list.list_plans(&input.page()?).await
                }
            },
        )
        .requires(PLANS_READ)
        .read_only(),
        Tool::new(
            "get_plan",
            "Get one plan by id or code (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: PlanRef| {
                let get = get.clone();
                async move {
                    require_platform(&principal)?;
                    get.get_plan(&input.plan).await
                }
            },
        )
        .requires(PLANS_READ)
        .read_only(),
        Tool::new(
            "create_plan",
            "Create a plan: a code, a name, the modules and features it includes (`[\"*\"]`, the \
             default: everything) and a level per limit key (`null`: unlimited; an unlisted limit \
             does not limit). `is_default` makes it the plan of every tenant without one \
             (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: NewPlan| {
                let create = create.clone();
                async move {
                    require_platform(&principal)?;
                    create.create_plan(Actor::from(&principal), input).await
                }
            },
        )
        .requires(PLANS_MANAGE),
        Tool::new(
            "update_plan",
            "Change a plan's name, default flag, modules, features or limit levels (`limits` \
             replaces every level); a field left out stays (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: PlanUpdate| {
                let update = update.clone();
                async move {
                    require_platform(&principal)?;
                    let version = expected(input.version.as_deref())?;
                    let changes = PlanChanges {
                        name: input.name,
                        is_default: input.is_default,
                        modules: input.modules,
                        features: input.features,
                        limits: input.limits,
                    };
                    update.update_plan(Actor::from(&principal), &input.plan, changes, version).await
                }
            },
        )
        .idempotent()
        .requires(PLANS_MANAGE),
        Tool::new(
            "delete_plan",
            "Delete a plan no tenant is on (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: PlanDeletion| {
                let delete = delete.clone();
                async move {
                    require_platform(&principal)?;
                    let version = expected(input.version.as_deref())?;
                    let id =
                        delete.delete_plan(Actor::from(&principal), &input.plan, version).await?;
                    Ok::<_, Error>(Deleted::new(id))
                }
            },
        )
        .destructive()
        .requires_approval_for_agent()
        .requires(PLANS_MANAGE),
        Tool::new(
            "get_tenant_plan",
            "Get a tenant's plan (assigned, default or none), its own levels and every limit with \
             its level and current use (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: TenantPlanRef| {
                let get = tenant_get.clone();
                async move {
                    require_platform(&principal)?;
                    let tenant = get.tenant(&input.tenant).await?;
                    get.status(tenant).await
                }
            },
        )
        .requires(PLANS_READ)
        .read_only(),
        Tool::new(
            "set_tenant_plan",
            "Put a tenant on a plan, with its own limit levels replacing the plan's for the keys \
             listed; returns the tenant's plan, limits and usage (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: TenantPlanSet| {
                let set = tenant_set.clone();
                async move {
                    require_platform(&principal)?;
                    let tenant = set.tenant(&input.tenant).await?;
                    let plan = TenantPlanInput { plan: input.plan, limits: input.limits };
                    set.assign(Actor::from(&principal), tenant, plan).await
                }
            },
        )
        .idempotent()
        .requires(PLANS_MANAGE),
        Tool::new(
            "remove_tenant_plan",
            "Take a tenant off its plan: it gets the default plan, or no limits when there is none \
             (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: TenantPlanRemoval| {
                let remove = tenant_remove.clone();
                async move {
                    require_platform(&principal)?;
                    let version = expected(input.version.as_deref())?;
                    let tenant = remove.tenant(&input.tenant).await?;
                    remove.unassign(Actor::from(&principal), tenant, version).await?;
                    remove.status(tenant).await
                }
            },
        )
        .idempotent()
        .requires_approval_for_agent()
        .requires(PLANS_MANAGE),
        Tool::new(
            "my_plan",
            "Tell the current tenant's plan, what it includes and how much of each limit is used.",
            move |tenant: TenantContext, _principal: Principal, _: NoInput| {
                let mine = mine.clone();
                async move { mine.status(tenant.id()).await }
            },
        )
        .requires(USAGE_READ)
        .read_only(),
    ]
}
