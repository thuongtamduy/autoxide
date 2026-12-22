//! Tool MCP xem / gỡ xác thực danh tính: cùng service và permission với `/api/v1/auth/me/identity-verification` và
//! `/api/v1/auth/users/{id}/identity-verification`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::HttpState;
use crate::http::identity_verification::{of_me, of_user, remove_of_user, verify_in_person};
use crate::permissions::{
    IDENTITY_VERIFICATIONS_MANAGE, IDENTITY_VERIFICATIONS_READ, IDENTITY_VERIFICATIONS_VERIFY,
};

/// A user.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserIdentityVerificationInput {
    /// Id of the user (staff or end user).
    id: Uuid,
}

/// A user, and which of their identity verifications to remove.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveIdentityVerificationInput {
    /// Id of the user (staff or end user).
    id: Uuid,
    /// Only the verification by this method, as `get_user_identity_verification` says; omit to remove all.
    #[validate(length(max = 100))]
    method: Option<String>,
}

/// A user whose identity documents you compared.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VerifyInPersonInput {
    /// Id of the user (staff or end user).
    id: Uuid,
    /// Kind of document: `identity_card`, `passport` or `other`. Never its number.
    #[validate(length(max = 32))]
    document: String,
}

/// The identity verification was removed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IdentityVerificationRemoved {
    /// `false`: the user had none.
    removed: bool,
}

pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    let (user_get, user_verify, user_remove) = (state.clone(), state.clone(), state.clone());
    vec![
        Tool::new(
            "get_identity_verification",
            "Whether and how an identity provider verified who you are (methods, provider, when); an empty list \
             when it was not. Never an identification number or a name.",
            |tenant: TenantContext, principal: Principal, _: NoInput| async move {
                of_me(&tenant, &principal).await
            },
        )
        .read_only()
        .for_any_signed_in(),
        Tool::new(
            "get_user_identity_verification",
            "Whether and how the identity of a user (staff or end user) was verified; an empty list when it was not.",
            move |tenant: TenantContext,
                  principal: Principal,
                  input: UserIdentityVerificationInput| {
                let state = user_get.clone();
                async move {
                    of_user(&state, &tenant, &principal, input.id).await
                }
            },
        )
        .read_only()
        .requires(IDENTITY_VERIFICATIONS_READ),
        Tool::new(
            "verify_user_identity_in_person",
            "Record that you, a person on staff, compared a user's identity documents with the person in front of you. \
             Takes only the kind of document. Not for yourself. Needs a password session and every permission the user \
             has.",
            move |tenant: TenantContext, principal: Principal, input: VerifyInPersonInput| {
                let state = user_verify.clone();
                async move {
                    verify_in_person(&state, &tenant, &principal, input.id, &input.document).await
                }
            },
        )
        .idempotent()
        .requires(IDENTITY_VERIFICATIONS_VERIFY)
        .not_for_api_keys(),
        Tool::new(
            "remove_user_identity_verification",
            "Remove a user's identity verifications, or only the one by `method`: they stop counting at once; the \
             provider is not told. You need every permission the user has.",
            move |tenant: TenantContext,
                  principal: Principal,
                  input: RemoveIdentityVerificationInput| {
                let state = user_remove.clone();
                async move {
                    let method = input.method.as_deref();
                    let removed =
                        remove_of_user(&state, &tenant, &principal, input.id, method).await?;
                    Ok::<_, Error>(IdentityVerificationRemoved { removed })
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(IDENTITY_VERIFICATIONS_MANAGE)
        .requires_approval_for_agent(),
    ]
}
