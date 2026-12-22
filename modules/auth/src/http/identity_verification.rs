//! Endpoint xem / gỡ xác thực danh tính của tài khoản: chủ tài khoản xem của mình, quản trị viên xem và gỡ của người
//! khác (nhân sự lẫn người dùng cuối). Không có endpoint ghi: chỉ module nối nhà cung cấp ghi, qua `IdentityRecorder`.
//! Logic ở `crate::identity_verification`.

use std::sync::Arc;

use autoxide_kernel::access::{IdentityVerification, Principal, Realm};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{NoContent, Params, Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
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

/// Whether and how the identity of an account was verified; never who the person is.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct IdentityVerificationResponse {
    /// The current verifications, newest first, at most one per method; empty when the identity is not verified.
    verifications: Vec<VerifiedIdentity>,
}

/// One verification.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct VerifiedIdentity {
    /// How: `electronic_id_1`, `electronic_id_2` (electronic identification account of that level), `electronic_id`
    /// (one without a level, or whose level is not known), `id_card_chip` (chip of the identity card read and the face
    /// compared), `digital_signature`, `in_person` (staff compared the documents with the person), or `other:<name>`.
    /// More values may come.
    #[schema(example = "electronic_id_2")]
    method: String,
    /// `true`: the owner of the account verified themselves with the provider; `false`: someone recorded it for them.
    by_owner: bool,
    /// Name of the identity provider, as the module that connects it calls it.
    #[schema(example = "acme-id")]
    provider: String,
    /// When the provider verified it.
    verified_at: Timestamp,
}

impl From<Vec<IdentityVerification>> for IdentityVerificationResponse {
    fn from(identities: Vec<IdentityVerification>) -> Self {
        let verifications = identities
            .into_iter()
            .map(|identity| VerifiedIdentity {
                method: identity.method().code().into_owned(),
                by_owner: identity.is_by_owner(),
                provider: identity.provider().to_owned(),
                verified_at: identity.verified_at(),
            })
            .collect();
        IdentityVerificationResponse { verifications }
    }
}

/// Which verifications to remove.
// Gõ sai tên tham số thì kernel từ chối (400 `unknown_query_parameter`), không lặng lẽ gỡ hết.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct RemoveIdentityQuery {
    /// Only the verification by this method, as `method` of the user's verifications says; omit to remove all.
    #[param(example = "in_person")]
    method: Option<String>,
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
        (status = 200, description = "How your identity was verified; `verifications` is empty when it was not.", body = Data<IdentityVerificationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
    )
)]
async fn get_identity_verification(
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<IdentityVerificationResponse>, Error> {
    let identities = crate::identity_verification::current(&tenant, principal.user_id()).await?;
    Ok(Data { data: identities.into() })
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
        (status = 200, description = "How the user's identity was verified; `verifications` is empty when it was not.", body = Data<IdentityVerificationResponse>),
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
/// more power than you). For a verification that is wrong (`method` names it), or when the person withdraws their
/// consent (all of them, without `method`). It stops counting at once; the event `auth.identity_verification_removed`
/// says so for each. The provider is not told. Succeeds also when there is nothing to remove. An AI agent's call waits
/// for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/users/{id}/identity-verification",
    permission = "auth.identity_verifications.manage",
    operation_id = "remove_user_identity_verification",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the user (staff or end user)."), RemoveIdentityQuery),
    responses(
        (status = 204, description = "The user has no such verification now."),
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
    Query(query): Query<RemoveIdentityQuery>,
) -> Result<NoContent, Error> {
    remove_of_user(&state, &tenant, &principal, id, query.method.as_deref()).await?;
    Ok(NoContent)
}

// Thân dùng chung của REST và tool MCP: kiểm quyền rồi gọi service.

pub(crate) async fn of_user(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<Vec<IdentityVerification>, Error> {
    principal.require(&IDENTITY_VERIFICATIONS_READ)?;
    state.users.get(tenant, id).await?.ok_or_else(|| crate::user::user_not_found(id))?;
    crate::identity_verification::current(tenant, id).await
}

pub(crate) async fn remove_of_user(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    method: Option<&str>,
) -> Result<(), Error> {
    principal.require(&IDENTITY_VERIFICATIONS_MANAGE)?;
    let user = state.users.get(tenant, id).await?.ok_or_else(|| crate::user::user_not_found(id))?;
    // Người dùng cuối không bao giờ có role hay permission, nên không có gì để so; `require_covers` chỉ nhận nhân sự.
    if user.realm != Realm::EndUser {
        state.roles.require_covers(tenant, principal, id).await?;
    }
    state.identities.remove_by_administrator(tenant, Actor::from(principal), id, method).await
}
