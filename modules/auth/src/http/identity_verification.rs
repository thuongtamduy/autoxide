//! Endpoint xem / gỡ xác thực danh tính của tài khoản: chủ tài khoản xem của mình, quản trị viên xem và gỡ của người
//! khác (nhân sự lẫn người dùng cuối). Không có endpoint ghi: chỉ module nối nhà cung cấp ghi, qua `IdentityRecorder`.
//! Logic ở `crate::identity_verification`.

use std::sync::Arc;

use autoxide_kernel::access::{IdentityVerification, Principal, Realm};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{NoContent, Path, Routes, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use super::HttpState;
use crate::permissions::{IDENTITY_VERIFICATIONS_MANAGE, IDENTITY_VERIFICATIONS_READ};

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        get_identity_verification,
        get_user_identity_verification,
        remove_user_identity_verification
    ]
}

/// How the identity of an account was verified; never who the person is.
#[derive(Debug, Default, Serialize, Schema)]
pub(crate) struct IdentityVerificationResponse {
    /// `electronic_1`, `electronic_2` (electronic identification account of that level), `electronic` (one without a
    /// level, or whose level is not known) or `other` (verified in another way); `null` when not verified. More
    /// values may come.
    #[schema(example = "electronic_2")]
    level: Option<String>,
    /// `true`: the owner of the account confirmed it with the provider; `false`: someone recorded it for them; `null`
    /// when not verified.
    by_owner: Option<bool>,
    /// Name of the identity provider, as the module that connects it calls it; `null` when not verified.
    #[schema(example = "acme-id")]
    provider: Option<String>,
    /// When the provider verified it; `null` when not verified.
    verified_at: Option<Timestamp>,
}

impl From<Option<IdentityVerification>> for IdentityVerificationResponse {
    fn from(identity: Option<IdentityVerification>) -> Self {
        identity.map_or_else(Self::default, |identity| IdentityVerificationResponse {
            level: Some(identity.level().code().to_owned()),
            by_owner: Some(identity.is_by_owner()),
            provider: Some(identity.provider().to_owned()),
            verified_at: Some(identity.verified_at()),
        })
    }
}

/// Your identity verification.
///
/// Any signed-in user, for their own account: whether and how an identity provider verified who they are. The server
/// keeps no identification number, name or birth date from the provider. Verifying is done with the module that
/// connects the provider, when the server has one.
#[endpoint(
    get,
    path = "/me/identity-verification",
    signed_in,
    operation_id = "get_identity_verification",
    responses(
        (status = 200, description = "How your identity was verified; every field is `null` when it was not.", body = Data<IdentityVerificationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
    )
)]
async fn get_identity_verification(
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<IdentityVerificationResponse>, Error> {
    let identity = crate::identity_verification::current(&tenant, principal.user_id()).await?;
    Ok(Data { data: identity.into() })
}

/// A user's identity verification.
///
/// Requires `auth.identity_verifications.read`. For staff and end-user accounts.
#[endpoint(
    get,
    path = "/users/{id}/identity-verification",
    permission = "auth.identity_verifications.read",
    operation_id = "get_user_identity_verification",
    params(("id" = Uuid, Path, description = "Id of the user (staff or end user).")),
    responses(
        (status = 200, description = "How the user's identity was verified; every field is `null` when it was not.", body = Data<IdentityVerificationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.identity_verifications.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
    )
)]
async fn get_user_identity_verification(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<IdentityVerificationResponse>, Error> {
    Ok(Data { data: of_user(&state, &tenant, &principal, id).await?.into() })
}

/// Remove a user's identity verification.
///
/// Requires `auth.identity_verifications.manage`, and every permission the user has (you cannot act on someone with
/// more power than you). For a verification that is wrong, or when the person withdraws their consent: the account
/// counts as not verified at once, and the event `auth.identity_verification_removed` says so. The provider is not
/// told. Succeeds also when the user has none. An AI agent's call waits for a person's approval (202, see
/// `x-approval`).
#[endpoint(
    delete,
    path = "/users/{id}/identity-verification",
    permission = "auth.identity_verifications.manage",
    operation_id = "remove_user_identity_verification",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the user (staff or end user).")),
    responses(
        (status = 204, description = "The user's identity is not verified now."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes. Or you did not sign in or confirm it is you recently (code `step_up_required`).", body = Problem),
        (status = 403, description = "Missing permission `auth.identity_verifications.manage` (code `permission_denied`), or the user has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
    )
)]
async fn remove_user_identity_verification(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    remove_of_user(&state, &tenant, &principal, id).await?;
    Ok(NoContent)
}

// Thân dùng chung của REST và tool MCP: kiểm quyền rồi gọi service.

pub(crate) async fn of_user(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<Option<IdentityVerification>, Error> {
    principal.require(&IDENTITY_VERIFICATIONS_READ)?;
    state.users.get(tenant, id).await?.ok_or_else(|| crate::user::user_not_found(id))?;
    crate::identity_verification::current(tenant, id).await
}

pub(crate) async fn remove_of_user(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<(), Error> {
    principal.require(&IDENTITY_VERIFICATIONS_MANAGE)?;
    let user = state.users.get(tenant, id).await?.ok_or_else(|| crate::user::user_not_found(id))?;
    // Người dùng cuối không bao giờ có role hay permission, nên không có gì để so; `require_covers` chỉ nhận nhân sự.
    if user.realm != Realm::EndUser {
        state.roles.require_covers(tenant, principal, id).await?;
    }
    state.identities.remove_by_administrator(tenant, Actor::from(principal), id).await
}
