//! Endpoint xem / gỡ xác thực danh tính của tài khoản: chủ tài khoản xem của mình, quản trị viên xem và gỡ của người
//! khác (nhân sự lẫn người dùng cuối), nhân viên ghi đã đối chiếu giấy tờ. Phương thức khác không có endpoint ghi: chỉ
//! module nối nhà cung cấp ghi, qua `IdentityRecorder`.
//! Logic ở `crate::identity_verification`.

use std::sync::Arc;

use autoxide_kernel::access::{Principal, Realm};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use crate::identity_verification::{IdentityDocument, IdentityVerificationRow, latest_rows};
use crate::permissions::{
    IDENTITY_VERIFICATIONS_MANAGE, IDENTITY_VERIFICATIONS_READ, IDENTITY_VERIFICATIONS_VERIFY,
};

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        get_identity_verification,
        get_user_identity_verification,
        verify_user_identity_in_person,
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
    /// Kind of document staff compared with the person: `identity_card`, `passport` or `other`; `null` for other
    /// methods. Never its number.
    #[schema(example = "identity_card")]
    document: Option<String>,
    /// Id of the member of staff who compared the documents, for `auth.identity_verifications.read` only; `null` in
    /// your own view, for other methods, and once that account is deleted.
    recorded_by: Option<Uuid>,
}

/// The identity documents you compared.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VerifyInPersonRequest {
    /// Kind of document: `identity_card`, `passport` or `other`. Never send its number, or anything written on it.
    #[validate(length(max = 32))]
    #[schema(example = "identity_card")]
    document: String,
}

impl IdentityVerificationResponse {
    /// `for_staff`: người xem có `auth.identity_verifications.read`; chủ tài khoản không thấy ID nhân viên đã ghi.
    pub(crate) fn of(rows: Vec<IdentityVerificationRow>, for_staff: bool) -> Self {
        let verifications = rows
            .into_iter()
            .map(|row| VerifiedIdentity {
                method: row.method,
                by_owner: row.by_owner,
                provider: row.provider,
                verified_at: row.verified_at,
                document: row.document,
                recorded_by: row.recorded_by.filter(|_| for_staff),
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
/// keeps no identification number, name or birth date. You verify with the module that connects a provider, when the
/// server has one, or by showing your documents to staff.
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
    Ok(Data { data: of_me(&tenant, &principal).await? })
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
        (status = 403, description = "Missing permission `auth.identity_verifications.read` (code `permission_denied`), or your API key is bound to a unit and the user is an end user or does not have all their roles there (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
    )
)]
async fn get_user_identity_verification(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<IdentityVerificationResponse>, Error> {
    Ok(Data { data: of_user(&state, &tenant, &principal, id).await? })
}

/// Remove a user's identity verification.
///
/// Requires `auth.identity_verifications.manage`, and every permission the user has (you cannot act on someone with
/// more power than you). For a verification that is wrong (`method` names it), or when the person withdraws their
/// consent (all of them, without `method`). It stops counting at once; the event `auth.identity_verification_removed`
/// says so for each. The provider is not told. Without `method`, succeeds also when there is nothing to
/// remove. An AI agent's call waits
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
        (status = 403, description = "Missing permission `auth.identity_verifications.manage` (code `permission_denied`), or the user has permissions you lack, or your API key is bound to a unit and the user does not have all their roles there, as an end user never has (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id (code `auth.user_not_found`), or the user has no verification by `method` (code `auth.identity_verification_not_found`).", body = Problem),
        (status = 409, description = "Your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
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

/// Record that you compared a user's identity documents.
///
/// Requires `auth.identity_verifications.verify`, a session (not an API key or an app's token) signed in or confirmed
/// recently (`POST /api/v1/auth/me/reauth`), and every permission the user has. For staff who had the person and their documents in front of them: the account gets the method `in_person`
/// with `by_owner: false`, the kind of document, the time and your account; doing it again replaces that. Nothing written
/// on the document is taken. You cannot do it for yourself, nor in a tenant where you have no account. The event
/// `auth.identity_verified` records it. Whether this method is enough is for each module, and the law it applies.
#[endpoint(
    put,
    path = "/users/{id}/identity-verification/in-person",
    permission = "auth.identity_verifications.verify",
    operation_id = "verify_user_identity_in_person",
    params(("id" = Uuid, Path, description = "Id of the user (staff or end user).")),
    request_body = VerifyInPersonRequest,
    responses(
        (status = 200, description = "The user's identity verifications now.", body = Data<IdentityVerificationResponse>),
        (status = 401, description = "Not signed in, or your session ended (see `GET /api/v1/auth/me` for the codes); or you did not sign in or confirm it is you recently (code `step_up_required`).", body = Problem),
        (status = 403, description = "Missing permission `auth.identity_verifications.verify` (code `permission_denied`), called with an API key (code `auth.session_required`), you have no account in this tenant (code `auth.home_account_required`), it is your own account or has your email (code `auth.identity_self_verification`), the user has permissions you lack (code `auth.target_has_more_permissions`), or the user signed up by themselves and did not confirm their email yet (code `auth.email_verification_required`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "The user is a service account; code `auth.not_a_person`. Or your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 422, description = "`document` is missing or not one of the values; see `errors`.", body = Problem),
    )
)]
async fn verify_user_identity_in_person(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<VerifyInPersonRequest>,
) -> Result<Data<IdentityVerificationResponse>, Error> {
    Ok(Data { data: verify_in_person(&state, &tenant, &principal, id, &input.document).await? })
}

// Thân dùng chung của REST và tool MCP: kiểm quyền rồi gọi service.

pub(crate) async fn of_me(
    tenant: &TenantContext,
    principal: &Principal,
) -> Result<IdentityVerificationResponse, Error> {
    let rows = latest_rows(tenant, principal.user_id()).await?;
    Ok(IdentityVerificationResponse::of(rows, false))
}

/// Người dùng `id` có thật, và người gọi có mọi permission của họ.
async fn check_target(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<(), Error> {
    // Người dùng cuối không ở đơn vị nào, nên với key gắn đơn vị họ cũng ngoài nhánh.
    state.roles.require_own_branch(tenant, principal, id).await?;
    // Bản vừa commit: tài khoản vừa tạo ở quầy phải thấy được.
    let user =
        state.users.get_latest(tenant, id).await?.ok_or_else(|| crate::user::user_not_found(id))?;
    // Người dùng cuối không bao giờ có role hay permission, nên không có gì để so; `require_covers` chỉ nhận nhân sự.
    if user.realm != Realm::EndUser {
        state.roles.require_covers(tenant, principal, id).await?;
    }
    Ok(())
}

pub(crate) async fn verify_in_person(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    document: &str,
) -> Result<IdentityVerificationResponse, Error> {
    principal.require(&IDENTITY_VERIFICATIONS_VERIFY)?;
    // Trước khi tìm người dùng (service kiểm lại): câu trả lời cho API key không được cho biết ID nào có thật.
    crate::access::require_session(principal)?;
    let document = IdentityDocument::parse(document)?;
    check_target(state, tenant, principal, id).await?;
    state.identities.verify_in_person(tenant, &state.roles, principal, id, document).await?;
    Ok(IdentityVerificationResponse::of(latest_rows(tenant, id).await?, true))
}

pub(crate) async fn of_user(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<IdentityVerificationResponse, Error> {
    principal.require(&IDENTITY_VERIFICATIONS_READ)?;
    // Người dùng cuối không có membership nào, nên với key gắn đơn vị họ cũng ngoài phạm vi.
    state.roles.require_visible(tenant, principal, &IDENTITY_VERIFICATIONS_READ, id).await?;
    state.users.get(tenant, id).await?.ok_or_else(|| crate::user::user_not_found(id))?;
    Ok(IdentityVerificationResponse::of(latest_rows(tenant, id).await?, true))
}

pub(crate) async fn remove_of_user(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    method: Option<&str>,
) -> Result<bool, Error> {
    principal.require(&IDENTITY_VERIFICATIONS_MANAGE)?;
    check_target(state, tenant, principal, id).await?;
    let removed = state
        .identities
        .remove_by_administrator(tenant, state.roles.by(principal), id, method)
        .await?;
    match method {
        // Nêu đích danh mà không có: nói ra, không để người gõ sai tưởng đã gỡ.
        Some(method) if !removed => {
            Err(crate::identity_verification::verification_not_found(method))
        }
        _ => Ok(removed),
    }
}
