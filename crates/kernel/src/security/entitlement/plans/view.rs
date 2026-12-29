//! What the plans API takes (`NewPlan`, `PlanChanges`, `TenantPlanInput`) and returns (`Plan`,
//! `TenantPlanStatus`), and how a row becomes it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::rows::PlanRow;
use super::{EVERY, Source};
use crate::entitlement::{EntitlementCatalog, LimitKind, TenantEntitlements};
use crate::error::Error;
use crate::http::Validate;
use crate::tenancy::TenantId;
use crate::time::Timestamp;

/// Limit levels by key: `null` = unlimited.
pub(crate) type Levels = BTreeMap<String, Option<i64>>;

/// A plan: the modules, features and limit levels a tenant on it may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct Plan {
    pub id: Uuid,
    /// Stable code, unique (`basic`, `pro`).
    #[schema(example = "basic")]
    pub code: String,
    pub name: String,
    /// The plan of every tenant that has no plan assigned. At most one plan is the default.
    pub is_default: bool,
    /// Modules a tenant on the plan may use; `["*"]`: every module. Foundation modules (`auth`, `files`…) are
    /// always on whatever the plan says.
    #[schema(example = json!(["*"]))]
    pub modules: Vec<String>,
    /// Features switched on; `["*"]`: every feature.
    #[schema(example = json!(["*"]))]
    pub features: Vec<String>,
    /// Level of each limit, by key (the keys are listed by `GET /api/v1/kernel/modules`); `null`: unlimited.
    /// A limit the plan does not list does not limit the tenant (a limit with a server default, like
    /// `kernel.api_rate_per_minute`, keeps that default).
    #[schema(value_type = BTreeMap<String, Option<i64>>, example = json!({"files.storage_bytes": 1_073_741_824_i64, "auth.members": 5}))]
    pub limits: Levels,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A new plan.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewPlan {
    /// Stable code: 1 to 64 lower-case letters, digits, `_` and `-`; unique.
    #[validate(length(min = 1, max = 64))]
    #[schema(example = "basic")]
    pub code: String,
    /// Name shown to people, 1 to 200 characters.
    #[validate(length(min = 1, max = 200))]
    pub name: String,
    /// Make it the plan of every tenant with none assigned (the previous default stops being one).
    #[serde(default)]
    pub is_default: bool,
    /// Modules the plan includes; `["*"]` (the default): every module.
    #[serde(default)]
    pub modules: Option<Vec<String>>,
    /// Features the plan switches on; `["*"]` (the default): every feature.
    #[serde(default)]
    pub features: Option<Vec<String>>,
    /// Level of each limit by key; `null`: unlimited. Unlisted limits do not limit the tenant.
    #[serde(default)]
    #[schema(value_type = BTreeMap<String, Option<i64>>)]
    pub limits: Levels,
}

/// Changes to a plan; a field left out stays as it is.
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanChanges {
    /// New name shown to people, 1 to 200 characters.
    #[validate(length(min = 1, max = 200))]
    pub name: Option<String>,
    /// `true`: make it the default plan; `false`: there is no default plan afterwards if it was the one.
    pub is_default: Option<bool>,
    /// Replaces the list of modules (`["*"]`: every module).
    pub modules: Option<Vec<String>>,
    /// Replaces the list of features (`["*"]`: every feature).
    pub features: Option<Vec<String>>,
    /// Replaces every limit level (send the whole map).
    #[schema(value_type = Option<BTreeMap<String, Option<i64>>>)]
    pub limits: Option<Levels>,
}

/// The plan to put a tenant on.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TenantPlanInput {
    /// Id or code of the plan.
    #[validate(length(min = 1, max = 64))]
    #[schema(example = "basic")]
    pub plan: String,
    /// This tenant's own levels, replacing the plan's for the keys listed; `null`: unlimited.
    #[serde(default)]
    #[schema(value_type = BTreeMap<String, Option<i64>>, example = json!({"auth.members": 50}))]
    pub limits: Levels,
}

/// A plan, in short.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct PlanSummary {
    pub id: Uuid,
    pub code: String,
    pub name: String,
}

/// One limit of a tenant: its level and how much is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct LimitStatus {
    /// `<module>.<name>`, or `<module>.<name>.<part>` for a part's own level.
    #[schema(example = "files.storage_bytes")]
    pub key: String,
    /// Module that declared it.
    pub module: String,
    /// `count` (records that exist), `amount` (amount in use, in `unit`) or `metered` (used this month, UTC).
    pub kind: String,
    /// Unit of an `amount` limit (e.g. `bytes`); `null` otherwise.
    pub unit: Option<String>,
    pub description: String,
    /// Most allowed; `null`: not limited (unlimited, or the plan does not set it).
    pub max: Option<i64>,
    /// In use (this month for a `metered` limit); `null` when not counted (a tenant with no plan is not counted).
    pub used: Option<i64>,
}

/// A tenant's plan, what it may use and how much of each limit it uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct TenantPlanStatus {
    pub tenant_id: Uuid,
    /// `assigned` (the plan given to this tenant), `default` (no plan assigned: the default plan applies), `none`
    /// (no plan and no default plan: nothing is limited) or `platform` (the platform tenant is never limited).
    #[schema(example = "assigned")]
    pub source: String,
    /// The plan that applies; `null` with `none` and `platform`.
    pub plan: Option<PlanSummary>,
    /// Version of this tenant's assignment (it changes each time the tenant is put on a plan): send it as it is in
    /// `If-Match` (MCP: `version`) when taking the tenant off its plan. `null`: no plan is assigned to the tenant itself.
    //
    // Trong thân, không phải header `ETag`: câu trả lời còn có lượng đang dùng, đổi mà lần gán không đổi — `ETag` theo lần
    // gán sẽ làm `If-None-Match` trả 304 với số cũ.
    #[schema(example = "\"1766570000000000\"")]
    pub version: Option<String>,
    /// This tenant's own levels replacing the plan's (only with `assigned`).
    #[schema(value_type = BTreeMap<String, Option<i64>>)]
    pub overrides: Levels,
    /// Modules the tenant may use (`["*"]`: every module); foundation modules are always on.
    pub modules: Vec<String>,
    /// Features switched on (`["*"]`: every feature).
    pub features: Vec<String>,
    /// Every limit declared by the installed modules, with the tenant's level and use.
    pub limits: Vec<LimitStatus>,
}

impl TenantPlanStatus {
    /// The plan part and the limits part, as JSON, for the `expand` of the tenant list.
    pub(super) fn split(self) -> (serde_json::Value, serde_json::Value) {
        let plan = serde_json::json!({
            "source": self.source,
            "plan": self.plan,
            "overrides": self.overrides,
        });
        let limits = serde_json::to_value(&self.limits).unwrap_or(serde_json::Value::Null);
        (plan, limits)
    }
}

fn parse<T: serde::de::DeserializeOwned>(text: &str, what: &str) -> Result<T, Error> {
    serde_json::from_str(text).map_err(|error| Error::internal(format!("stored {what}: {error}")))
}

/// Limit levels stored as JSON text.
pub(super) fn decode_limits(text: &str) -> Result<Levels, Error> {
    parse(text, "limit levels")
}

/// JSON text of a value the plans store (lists, levels): serializing them cannot fail.
pub(super) fn encode<T: Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|error| Error::internal(format!("plan to JSON: {error}")))
}

pub(super) fn decode_plan(row: PlanRow) -> Result<Plan, Error> {
    Ok(Plan {
        modules: parse(&row.modules, "plan modules")?,
        features: parse(&row.features, "plan features")?,
        limits: decode_limits(&row.limits)?,
        id: row.id,
        code: row.code,
        name: row.name,
        is_default: row.is_default,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn summary(plan: &Plan) -> PlanSummary {
    PlanSummary { id: plan.id, code: plan.code.clone(), name: plan.name.clone() }
}

/// The status of `tenant`, from where its entitlements come from, what they grant and what it uses.
pub(super) fn status(
    tenant: TenantId,
    source: &Source,
    entitlements: &TenantEntitlements,
    used: Option<&BTreeMap<String, i64>>,
    catalog: &EntitlementCatalog,
) -> TenantPlanStatus {
    let (name, plan, overrides, version) = match source {
        Source::Platform => ("platform", None, Levels::new(), None),
        Source::None => ("none", None, Levels::new(), None),
        Source::Default(plan) => ("default", Some(summary(plan)), Levels::new(), None),
        Source::Assigned { plan, overrides, version } => {
            ("assigned", Some(summary(plan)), overrides.clone(), version.map(crate::version::etag))
        }
    };
    let every = || vec![EVERY.to_owned()];
    let (modules, features) = match source {
        Source::Default(plan) | Source::Assigned { plan, .. } => {
            (plan.modules.clone(), plan.features.clone())
        }
        Source::Platform | Source::None => (every(), every()),
    };
    // Mọi hạn mức đã khai, cộng mức riêng của từng phần (`<khoá>.<phần>`) gói có đặt.
    let mut keys: Vec<String> =
        catalog.limits().map(|found| found.limit.key().to_owned()).collect();
    for key in entitlements.limits.keys() {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    let limits = keys
        .into_iter()
        .filter_map(|key| {
            let found = catalog.limit(&key)?;
            let (kind, unit) = match found.limit.kind() {
                LimitKind::Amount { unit } => ("amount", Some(unit.to_owned())),
                other => (other.as_str(), None),
            };
            Some(LimitStatus {
                module: found.module.to_owned(),
                kind: kind.to_owned(),
                unit,
                description: found.limit.description().to_owned(),
                max: entitlements.limit(&key),
                used: used.map(|used| used.get(&key).copied().unwrap_or(0)),
                key,
            })
        })
        .collect();
    TenantPlanStatus {
        tenant_id: tenant.as_uuid(),
        source: name.to_owned(),
        plan,
        version,
        overrides,
        modules,
        features,
        limits,
    }
}
