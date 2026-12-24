//! Tool MCP số điện thoại đã xác minh: cùng service và permission với `/api/v1/auth/me/phone` và
//! `/api/v1/auth/users/{id}/phone`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::version::Precondition;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::HttpState;
use crate::http::phone::PhoneResponse;
use crate::permissions::{USERS_MANAGE, USERS_READ};

/// A phone number for your account, and the language of the SMS.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartPhoneInput {
    /// The number: international (`+84912345678`), or national (`0912345678`) when the server sets a default
    /// country.
    #[validate(length(min = 1, max = 32))]
    phone: String,
    /// Language of the SMS, `en` or `vi`; omit for your account's language, else English.
    #[validate(length(max = 200))]
    language: Option<String>,
}

/// The code sent by SMS.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmPhoneInput {
    /// The 6-digit code.
    #[validate(length(min = 1, max = 16))]
    code: String,
}

/// A user.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserPhoneInput {
    /// Id of the user.
    id: Uuid,
}

/// A user whose phone number to remove.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveUserPhoneInput {
    /// Id of the user.
    id: Uuid,
    /// The `version` of the record you read (`get_user_phone`). When given, the change is made only if nobody changed the record since;
    /// otherwise `precondition_failed`. Omit to change it without checking.
    #[validate(length(max = 64))]
    version: Option<String>,
}

/// A user and the phone number to set as verified.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetUserPhoneInput {
    /// Id of the user.
    id: Uuid,
    /// The number, as for `start_phone_verification`.
    #[validate(length(min = 1, max = 32))]
    phone: String,
    /// The `version` of the record you read (`get_user_phone`). When given, the change is made only if nobody changed the record since;
    /// otherwise `precondition_failed`. Omit to change it without checking.
    #[validate(length(max = 64))]
    version: Option<String>,
}

/// The phone number was removed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneRemoved {
    /// Always `true`.
    removed: bool,
}

pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    let (get, start, confirm, remove) =
        (state.clone(), state.clone(), state.clone(), state.clone());
    let (user_get, user_set, user_remove) = (state.clone(), state.clone(), state.clone());
    vec![
        Tool::new(
            "get_phone",
            "Your phone number: the verified one (SMS to your account go there) and the one waiting for its code.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let state = get.clone();
                async move {
                    let status = state.phones.status(&tenant, principal.user_id()).await?;
                    Ok::<_, Error>(PhoneResponse::from(status))
                }
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "start_phone_verification",
            "Add or change your phone number: sends a 6-digit code by SMS to it, valid 10 minutes; then call \
             `confirm_phone` with the code. Your current verified number stays until then. At most 5 codes per hour \
             for an account and 5 per hour to one number in the tenant; the server also caps codes per hour to one \
             number across all tenants and per tenant in total (`AUTOXIDE_AUTH_PHONE_CODES_PER_NUMBER`, \
             `AUTOXIDE_AUTH_PHONE_CODES_PER_TENANT`). If the SMS fails, nothing is kept and the try does not count \
             for your account. Needs a password session.",
            move |tenant: TenantContext, principal: Principal, input: StartPhoneInput| {
                let state = start.clone();
                async move {
                    crate::access::require_session(&principal)?;
                    let language = super::email::mail_language(
                        &state,
                        &tenant,
                        &principal,
                        input.language.as_deref(),
                    )
                    .await?;
                    let status = state
                        .phones
                        .start(&tenant, principal.user_id(), &input.phone, language)
                        .await?;
                    Ok::<_, Error>(PhoneResponse::from(status))
                }
            },
        )
        .open_world()
        .for_any_signed_in()
        .not_for_api_keys(),
        Tool::new(
            "confirm_phone",
            "Confirm your phone number with the code sent by SMS: the waiting number becomes your verified number. \
             At most 10 tries per hour. Needs a password session.",
            move |tenant: TenantContext, principal: Principal, input: ConfirmPhoneInput| {
                let state = confirm.clone();
                async move {
                    crate::access::require_session(&principal)?;
                    let status =
                        state.phones.confirm(&tenant, principal.user_id(), &input.code).await?;
                    Ok::<_, Error>(PhoneResponse::from(status))
                }
            },
        )
        .for_any_signed_in()
        .not_for_api_keys(),
        Tool::new(
            "remove_phone",
            "Remove your phone number (verified and waiting); no SMS goes to your account afterwards. Needs a \
             password session.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let state = remove.clone();
                async move {
                    crate::access::require_session(&principal)?;
                    let user_id = principal.user_id();
                    state.phones.remove(&tenant, Actor::from(&principal), user_id, "user", Precondition::Missing).await?;
                    Ok::<_, Error>(PhoneRemoved { removed: true })
                }
            },
        )
        .idempotent()
        .destructive()
        .for_any_signed_in()
        .not_for_api_keys(),
        Tool::new(
            "get_user_phone",
            "A user's phone number (verified and waiting). Needs `auth.read_personal` as well.",
            move |tenant: TenantContext, principal: Principal, input: UserPhoneInput| {
                let state = user_get.clone();
                async move {
                    let status =
                        crate::http::phone::user_phone(&state, &tenant, &principal, input.id).await?;
                    Ok::<_, Error>(PhoneResponse::from(status))
                }
            },
        )
        .read_only()
        // Như REST (`GET /users/{id}/phone`): `auth.read_personal` kiểm trong `user_phone`, hàm dùng chung.
        .requires(USERS_READ),
        Tool::new(
            "set_user_phone",
            "Set a user's verified phone number at once, with no code sent: for a number you checked yourself. A \
             number waiting for a code is dropped. You need every permission the user has.",
            move |tenant: TenantContext, principal: Principal, input: SetUserPhoneInput| {
                let state = user_set.clone();
                async move {
                    let status = crate::http::phone::set_for_user(
                        &state,
                        &tenant,
                        &principal,
                        input.id,
                        &input.phone,
                        super::seen(input.version.as_deref()),
                    )
                    .await?;
                    Ok::<_, Error>(PhoneResponse::from(status))
                }
            },
        )
        .idempotent()
        .requires(USERS_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "remove_user_phone",
            "Remove a user's phone number (verified and waiting). You need every permission the user has.",
            move |tenant: TenantContext, principal: Principal, input: RemoveUserPhoneInput| {
                let state = user_remove.clone();
                async move {
                    let seen = super::seen(input.version.as_deref());
                    crate::http::phone::remove_for_user(&state, &tenant, &principal, input.id, seen).await?;
                    Ok::<_, Error>(PhoneRemoved { removed: true })
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(USERS_MANAGE)
        .requires_approval_for_agent(),
    ]
}

#[cfg(test)]
mod tests;
