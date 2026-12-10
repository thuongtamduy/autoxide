//! The errors of plans, features and limits (moved out of `entitlement.rs` unchanged).

use crate::error::Error;

/// `module_not_enabled` (403): the tenant's plan does not include this module.
pub(crate) fn module_not_enabled(module: &str) -> Error {
    Error::forbidden(
        "module_not_enabled",
        "Your current plan does not include the module `{module}`. Upgrade the plan to use it.",
    )
    .with_param("module", module.to_owned())
}

/// `feature_not_enabled` (403): the tenant's plan does not include this feature.
pub(crate) fn feature_not_enabled(feature: &str) -> Error {
    Error::forbidden(
        "feature_not_enabled",
        "Your current plan does not include the feature `{feature}`.",
    )
    .with_param("feature", feature.to_owned())
}

/// `limit_exceeded` (403): the limit has been used up.
pub fn limit_exceeded(limit: &str, used: i64, max: i64) -> Error {
    metrics::counter!("entitlement_denials_total", "kind" => "limit").increment(1);
    Error::forbidden(
        "limit_exceeded",
        "The limit `{limit}` is used up ({used}/{max}). Upgrade the plan or free some up.",
    )
    .with_param("limit", limit.to_owned())
    .with_param("used", used)
    .with_param("max", max)
}

/// `limit_hold_missing` (409): [`Entitlements::confirm`] found no hold for `reference` — it expired, a
/// concurrent call released it, or `reserve` was not called.
pub fn hold_missing(limit: &str, reference: &str) -> Error {
    Error::conflict(
        "limit_hold_missing",
        "There is no hold on the limit `{limit}` for `{reference}` (it expired or was released); reserve again.",
    )
    .with_param("limit", limit.to_owned())
    .with_param("reference", reference.to_owned())
}

/// `quota_exhausted` (429): this period's quota has been used up; a new period starts after `retry_after` seconds.
pub fn quota_exhausted(limit: &str, retry_after: u64) -> Error {
    metrics::counter!("entitlement_denials_total", "kind" => "quota").increment(1);
    Error::too_many_requests(
        "quota_exhausted",
        "The `{limit}` of this period is used up; a new period starts in {retry_after} seconds.",
    )
    .with_param("limit", limit.to_owned())
    .with_param("retry_after", retry_after)
    .with_retry_after(retry_after)
}

/// `reference_reused` (409): the same reference already reserved a slot for a different amount.
pub fn reference_reused(reference: &str, limit: &str) -> Error {
    Error::conflict(
        "reference_reused",
        "The reference `{reference}` was already used for another amount of `{limit}`.",
    )
    .with_param("reference", reference.to_owned())
    .with_param("limit", limit.to_owned())
}
