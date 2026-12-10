//! MCP tools of feature flags: they call exactly the `FlagService` functions REST calls, with the same permission
//! and the same platform-staff check.

use std::sync::Arc;

use serde::Deserialize;
use utoipa::ToSchema;

use super::store::RolloutInput;
use super::{FLAGS_MANAGE, FLAGS_READ, FLAGS_ROLLOUT, FlagService};
use crate::access::Principal;
use crate::http::Validate;
use crate::mcp::{PageInput, Tool};
use crate::tenancy::TenantContext;
use crate::tenancy::admin::require_platform;

/// Which flag, and its new platform-wide state.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RolloutSet {
    /// Key of the flag, `<module>.<name>`.
    #[validate(length(min = 1, max = 128))]
    key: String,
    /// Platform-wide default replacing the declared one; `null` or left out: the declared default.
    #[serde(default)]
    enabled: Option<bool>,
    /// Share of users (0 to 100) to turn the flag on for; `null` or left out: no percentage rollout.
    #[serde(default)]
    #[schema(minimum = 0, maximum = 100)]
    rollout_percent: Option<u8>,
}

/// Which flag, and whether your tenant has it on or off.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TenantFlagSet {
    /// Key of the flag, `<module>.<name>`.
    #[validate(length(min = 1, max = 128))]
    key: String,
    /// `true`: on for every user of your tenant; `false`: off for every user of your tenant.
    enabled: bool,
}

/// Which flag.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FlagRef {
    /// Key of the flag, `<module>.<name>`.
    #[validate(length(min = 1, max = 128))]
    key: String,
}

/// The MCP tools of feature flags.
pub(crate) fn all(service: Arc<FlagService>) -> Vec<Tool> {
    let (list, rollout, set, remove, mine) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service);
    vec![
        Tool::new(
            "list_feature_flags",
            "List the feature flags of the installed modules, by key, with each one's platform-wide \
             default and rollout percentage and your tenant's override.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let list = list.clone();
                async move {
                    principal.require(&FLAGS_READ)?;
                    list.list(&tenant, &input.page()?).await
                }
            },
        )
        .requires(FLAGS_READ)
        .read_only(),
        Tool::new(
            "set_feature_flag_rollout",
            "Set a feature flag's platform-wide state for every tenant: `enabled` replaces the declared \
             default, `rollout_percent` (0 to 100) turns it on for that share of users; `null` clears \
             each. A tenant's own override still wins (platform staff only).",
            move |tenant: TenantContext, principal: Principal, input: RolloutSet| {
                let rollout = rollout.clone();
                async move {
                    principal.require(&FLAGS_ROLLOUT)?;
                    require_platform(&principal)?;
                    let RolloutSet { key, enabled, rollout_percent } = input;
                    rollout
                        .set_rollout(
                            &tenant,
                            &principal,
                            &key,
                            RolloutInput { enabled, rollout_percent },
                        )
                        .await
                }
            },
        )
        .requires(FLAGS_ROLLOUT)
        .idempotent(),
        Tool::new(
            "set_tenant_feature_flag",
            "Turn a feature flag on or off for every user of your tenant; it wins over the \
             platform-wide rollout.",
            move |tenant: TenantContext, principal: Principal, input: TenantFlagSet| {
                let set = set.clone();
                async move {
                    principal.require_at_root(&FLAGS_MANAGE)?;
                    set.set_override(&tenant, &principal, &input.key, Some(input.enabled)).await
                }
            },
        )
        .requires(FLAGS_MANAGE)
        .idempotent(),
        Tool::new(
            "remove_tenant_feature_flag",
            "Remove your tenant's override of a feature flag, so it follows the platform-wide \
             rollout again.",
            move |tenant: TenantContext, principal: Principal, input: FlagRef| {
                let remove = remove.clone();
                async move {
                    principal.require_at_root(&FLAGS_MANAGE)?;
                    remove.set_override(&tenant, &principal, &input.key, None).await
                }
            },
        )
        .requires(FLAGS_MANAGE)
        .idempotent(),
        Tool::new(
            "list_my_feature_flags",
            "List every feature flag as it applies to you (on or off), by key.",
            move |_tenant: TenantContext, principal: Principal, input: PageInput| {
                let mine = mine.clone();
                async move { mine.mine(&principal, &input.page()?).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
    ]
}
