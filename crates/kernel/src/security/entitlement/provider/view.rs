//! What the limits API takes (`LimitsInput`) and returns (`DefaultLimits`, `TenantLimits`), and how the levels are
//! stored.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entitlement::{EntitlementCatalog, LimitKind};
use crate::error::Error;
use crate::http::Validate;

/// Limit levels by key: `null` = unlimited.
pub(crate) type Levels = BTreeMap<String, Option<i64>>;

/// The levels to set.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LimitsInput {
    /// Level of each limit by key (the keys are listed by `GET /api/v1/kernel/modules`); `null`: unlimited. Replaces the
    /// whole map: a key left out has no level afterwards, `{}` removes every level.
    #[schema(value_type = BTreeMap<String, Option<i64>>, example = json!({"files.storage_bytes": 1_073_741_824_i64, "auth.members": 5}))]
    pub limits: Levels,
}

/// The levels of every tenant that has none of its own for the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct DefaultLimits {
    /// Level of each limit by key; `null`: unlimited. A limit without a level does not limit the tenants (a limit with a
    /// server default, like `kernel.api_rate_per_minute`, keeps that default).
    #[schema(value_type = BTreeMap<String, Option<i64>>, example = json!({"files.storage_bytes": 1_073_741_824_i64, "auth.members": 5}))]
    pub limits: Levels,
    /// Version of these levels: send it as it is in `If-Match` (MCP: `version`) when changing them. `null`: none set.
    #[schema(example = "\"1766570000000000\"")]
    pub version: Option<String>,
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
    /// Most allowed; `null`: not limited.
    pub max: Option<i64>,
    /// In use (this month for a `metered` limit); `null` when not counted (a tenant with no level is not counted).
    pub used: Option<i64>,
}

/// A tenant's limits and how much of each it uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub(crate) struct TenantLimits {
    pub tenant_id: Uuid,
    /// Version of the tenant's own levels: send it as it is in `If-Match` (MCP: `version`) when changing them. `null`: the
    /// tenant has none of its own.
    //
    // Trong thân, không phải header `ETag`: câu trả lời còn có lượng đang dùng, đổi mà mức không đổi — `ETag` theo mức sẽ
    // làm `If-None-Match` trả 304 với số cũ.
    #[schema(example = "\"1766570000000000\"")]
    pub version: Option<String>,
    /// The tenant's own levels, replacing the default ones key by key.
    #[schema(value_type = BTreeMap<String, Option<i64>>)]
    pub own: Levels,
    /// Every limit declared by the installed modules, with the level that applies to the tenant and its use.
    pub limits: Vec<LimitStatus>,
}

/// Limit levels stored as JSON text.
pub(super) fn decode_levels(text: &str) -> Result<Levels, Error> {
    serde_json::from_str(text)
        .map_err(|error| Error::internal(format!("stored limit levels: {error}")))
}

/// JSON text of limit levels.
pub(super) fn encode_levels(levels: &Levels) -> Result<String, Error> {
    serde_json::to_string(levels)
        .map_err(|error| Error::internal(format!("limit levels to JSON: {error}")))
}

/// Every declared limit with its level in `levels` and its use (`None`: not counted).
pub(super) fn statuses(
    levels: &Levels,
    used: Option<&BTreeMap<String, i64>>,
    catalog: &EntitlementCatalog,
) -> Vec<LimitStatus> {
    // Mọi hạn mức đã khai, cộng mức riêng của từng phần (`<khoá>.<phần>`) có đặt.
    let mut keys: Vec<String> =
        catalog.limits().map(|found| found.limit.key().to_owned()).collect();
    for key in levels.keys() {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    keys.into_iter()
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
                max: levels.get(&key).copied().flatten(),
                used: used.map(|used| used.get(&key).copied().unwrap_or(0)),
                key,
            })
        })
        .collect()
}
