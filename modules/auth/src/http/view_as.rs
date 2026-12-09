//! Xem như người dùng, chỉ đọc (bước 54 P13): mở / kết thúc phiên, mã đồng ý của người dùng cuối.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Headers, NoContent, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![open_view_as, end_view_as, issue_view_as_consent, revoke_view_as_consent]
}

/// Whom to view as.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ViewAsRequest {
    /// The user to view as, in this workspace.
    target_user_id: Uuid,
    /// For an end user: the 6-digit code they made (`POST /api/v1/auth/me/view-as-consent`).
    #[schema(example = "042917")]
    consent_code: Option<String>,
}

/// The viewed user.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ViewAsTarget {
    id: Uuid,
    /// `staff` or `end_user`.
    #[schema(example = "staff")]
    realm: String,
    name: String,
}

/// An open view-as session.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ViewAsResponse {
    /// Send it as `Authorization: Bearer <token>` to see what the user sees. Every change is refused
    /// (`read_only_access`); it cannot be refreshed.
    token: String,
    session_id: Uuid,
    /// At most 30 minutes after opening.
    expires_at: Timestamp,
    target: ViewAsTarget,
}

/// An end user's consent code.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ViewAsConsentResponse {
    /// Give it to support; it works once, for 30 minutes.
    #[schema(example = "042917")]
    code: String,
    expires_at: Timestamp,
}

/// View the workspace as another user, read-only.
///
/// Requires `auth.view_as` and a recent sign-in or confirmation (`POST /api/v1/auth/me/reauth`). Staff: you
/// must hold every permission they hold, as widely; nobody views as an owner (role `admin` at the root unit).
/// End users: only with the code they made. Platform staff: only under a running `support` grant. The returned
/// token shows what the user sees for at most 30 minutes; every change with it is refused. Both of you appear in
/// the audit log.
#[endpoint(
    post,
    path = "/view-as",
    permission = "auth.view_as",
    operation_id = "open_view_as",
    request_body = ViewAsRequest,
    responses(
        (status = 201, description = "The session is open.", body = Data<ViewAsResponse>, headers(("Location" = String, description = "Address of the current session."))),
        (status = 401, description = "Not signed in, or the sign-in is too old for this (`step_up_required`); see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission (`permission_denied`); yourself (`auth.view_as_self`); an owner (`auth.view_as_owner`); someone with permissions you lack (`auth.target_has_more_permissions`); an end user without a code (`auth.view_as_consent_required`) or with a wrong one (`auth.view_as_consent_invalid`); a grant for a request of a competent authority (`auth.view_as_legal_request`); from an API key, a read-only grant, a delegation or another view-as session (`auth.session_required`, `auth.view_as_not_allowed`).", body = Problem),
        (status = 404, description = "No such active user in this workspace; code `auth.user_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn open_view_as(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    headers: Headers,
    ValidJson(input): ValidJson<ViewAsRequest>,
) -> Result<Created<ViewAsResponse>, Error> {
    // Phiên đăng nhập của người xem (từ access token của request): phiên xem gắn với nó.
    let actor_session = crate::session::bearer_token(headers.get("authorization"))
        .and_then(|token| state.sessions.verify_access(token))
        .ok()
        .filter(|verified| verified.view_as.is_none())
        .and_then(|verified| verified.session);
    let opened = state
        .view_as
        .open(
            &tenant,
            &principal,
            input.target_user_id,
            input.consent_code.as_deref(),
            actor_session,
        )
        .await?;
    let data = ViewAsResponse {
        token: opened.token,
        session_id: opened.session.id,
        expires_at: opened.session.expires_at,
        target: ViewAsTarget {
            id: opened.session.target_id,
            realm: opened.session.target_realm,
            name: opened.target_name,
        },
    };
    Ok(Created::new("/auth/view-as/current", data))
}

/// End the view-as session of this token.
///
/// Call it with the view-as token itself (`Authorization: Bearer <token>`); the only change such a token may make.
/// Ends at once.
#[endpoint(
    delete,
    path = "/view-as/current",
    // Không qua chốt đăng nhập chung (nó dựng `Principal`, mà `Principal` chỉ đọc bị chặn mọi lệnh ghi): handler tự
    // kiểm token "xem như".
    public,
    operation_id = "end_view_as",
    responses(
        (status = 204, description = "The session has ended."),
        (status = 401, description = "No view-as token, or it is invalid (`auth.invalid_token`).", body = Problem),
    )
)]
async fn end_view_as(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    headers: Headers,
) -> Result<NoContent, Error> {
    // Không nhận `Principal`: token "xem như" bị kernel chặn mọi lệnh ghi ngay ở đó; đây là lệnh ghi duy nhất nó làm.
    let token = crate::session::bearer_token(headers.get("authorization"))?;
    let verified = state.sessions.verify_access(token)?;
    let claim = verified.view_as.ok_or_else(crate::token::invalid_token)?;
    if verified.tenant != tenant.id() {
        return Err(crate::token::invalid_token());
    }
    state.view_as.end(&tenant, claim).await?;
    Ok(NoContent)
}

/// Allow support to view your account, read-only (end users).
///
/// Makes a 6-digit code that works once, for 30 minutes; give it to the support person. A new code replaces the
/// old one.
#[endpoint(
    post,
    path = "/me/view-as-consent",
    signed_in,
    operation_id = "issue_view_as_consent",
    responses(
        (status = 201, description = "The code.", body = Data<ViewAsConsentResponse>, headers(("Location" = String, description = "Address of the consent."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Not an end-user account; code `auth.view_as_consent_end_user_only`.", body = Problem),
    )
)]
async fn issue_view_as_consent(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Created<ViewAsConsentResponse>, Error> {
    let consent = state.view_as.issue_consent(&tenant, &principal).await?;
    let data = ViewAsConsentResponse { code: consent.code, expires_at: consent.expires_at };
    Ok(Created::new("/auth/me/view-as-consent", data))
}

/// Withdraw your consent (end users).
///
/// The unused code stops working and any session viewing your account ends at once.
#[endpoint(
    delete,
    path = "/me/view-as-consent",
    signed_in,
    operation_id = "revoke_view_as_consent",
    responses(
        (status = 204, description = "Withdrawn."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Not an end-user account; code `auth.view_as_consent_end_user_only`.", body = Problem),
    )
)]
async fn revoke_view_as_consent(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoContent, Error> {
    state.view_as.revoke_consent(&tenant, &principal).await?;
    Ok(NoContent)
}
