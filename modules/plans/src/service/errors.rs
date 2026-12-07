//! Lỗi của service gói, thuê bao, ngoại lệ (mã ổn định `plans.*`).

use super::*;

pub(super) fn code_taken(error: Error, code: &str) -> Error {
    if is_unique_violation(&error) {
        Error::conflict("plans.plan_code_taken", "The plan code `{code}` is already used.")
            .with_param("code", code.to_owned())
    } else {
        error
    }
}

pub(super) fn one_of(field: &str, values: &[&str]) -> FieldError {
    let listed: Vec<String> = values.iter().map(|value| format!("`{value}`")).collect();
    FieldError::new(field, "one_of", "must be one of {values}")
        .with_param("values", listed.join(", "))
}

pub(super) fn range(field: &str, min: i64, max: i64) -> FieldError {
    FieldError::new(field, "range", "must be between {min} and {max}")
        .with_param("min", min)
        .with_param("max", max)
}

pub(crate) fn plan_not_found(id: Uuid) -> Error {
    Error::not_found("plans.plan_not_found", "There is no plan `{id}`.").with_param("id", id)
}

pub(crate) fn plan_not_active(code: &str) -> Error {
    Error::conflict("plans.plan_not_active", "The plan `{code}` is no longer sold.")
        .with_param("code", code.to_owned())
}

pub(super) fn plan_in_use() -> Error {
    Error::conflict(
        "plans.plan_in_use",
        "Tenants use this plan: it can only be retired, not deleted or turned into another kind.",
    )
}

pub(crate) fn price_not_found(id: Uuid) -> Error {
    Error::not_found("plans.price_not_found", "There is no price `{id}` of this plan.")
        .with_param("id", id)
}

pub(crate) fn subscription_not_found() -> Error {
    Error::not_found("plans.subscription_not_found", "This tenant has no subscription.")
}

pub(crate) fn invalid_transition(status: &str) -> Error {
    Error::conflict(
        "plans.invalid_transition",
        "The subscription is `{status}`, so this cannot be done.",
    )
    .with_param("status", status.to_owned())
}

pub(crate) fn addon_not_allowed(code: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "plans.addon_not_allowed",
        "`{code}` is not the right kind of plan here: a subscription has one base plan and any number of add-ons.",
    )
    .with_param("code", code.to_owned())
}

pub(super) fn override_not_found(id: Uuid) -> Error {
    Error::not_found("plans.override_not_found", "This tenant has no override `{id}`.")
        .with_param("id", id)
}

pub(crate) fn platform_exempt() -> Error {
    Error::new(
        ErrorKind::Validation,
        "plans.platform_exempt",
        "The platform tenant is never limited by a plan: it has no subscription or overrides.",
    )
}

/// Gói có giá định kỳ đang bán mà lệnh không chọn giá: bỏ trống giá thì không ai thu tiền (dùng miễn phí mãi).
pub(crate) fn price_required_field() -> FieldError {
    FieldError::new(
        "price_id",
        "required",
        "this plan is sold at a price: pick one of its active recurring prices",
    )
}

pub(crate) fn price_required() -> Error {
    Error::validation(vec![price_required_field()])
}

/// Gói thêm không được tính tiền (`plans` chỉ lập kỳ cho giá của gói chính): gói thêm không có giá.
pub(super) fn addon_not_priced() -> Error {
    Error::conflict(
        "plans.addon_not_priced",
        "Add-ons are not billed, so an add-on plan has no prices: platform staff give add-ons with a tenant's subscription.",
    )
}

/// Giá theo lượng dùng: chưa có đường tính tiền.
pub(super) fn metered_not_billed() -> Error {
    Error::conflict(
        "plans.metered_not_billed",
        "Prices by use (`metered`) are not billed yet, so they cannot be added: limit the use with the plan's metered \
         limit and sell it with a recurring price.",
    )
}
