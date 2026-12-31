//! Lời mời người dùng qua email.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::http::{
    Headers, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::OptionalTenant;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::HttpState;
use super::session::TokenResponse;
use crate::antispam::FormProof;
use crate::invitation::{Accepter, Invitation, NewInvitation};
use crate::permissions::INVITATIONS_MANAGE;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        list_invitations,
        create_invitation,
        revoke_invitation,
        resend_invitation,
        accept_invitation
    ]
}

/// An invitation to work in this tenant.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct InvitationResponse {
    id: Uuid,
    #[schema(example = "new.colleague@example.com")]
    email: String,
    name: String,
    /// The unit the roles apply at.
    org_id: Uuid,
    /// The roles given on acceptance.
    role_ids: Vec<Uuid>,
    /// Your own reference, e.g. an HR ticket.
    reference: Option<String>,
    /// `pending`, `accepted` or `revoked`. A pending invitation past `expires_at` can no longer be
    /// accepted; resend it.
    #[schema(example = "pending")]
    status: String,
    expires_at: Timestamp,
    /// The account that accepted it.
    accepted_user_id: Option<Uuid>,
    /// Who invited: their permissions count again when it is accepted. For an AI agent's invitation, who approved it.
    invited_by: Option<Uuid>,
    created_at: Timestamp,
}

impl From<Invitation> for InvitationResponse {
    fn from(row: Invitation) -> Self {
        InvitationResponse {
            role_ids: row.roles(),
            id: row.id,
            email: row.email,
            name: row.name,
            org_id: row.org_id,
            reference: row.reference,
            status: row.status,
            expires_at: row.expires_at,
            accepted_user_id: row.accepted_user_id,
            invited_by: row.invited_by,
            created_at: row.created_at,
        }
    }
}

/// A new invitation.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InvitationRequest {
    #[schema(example = "new.colleague@example.com")]
    email: String,
    /// Display name for the new account (they can change it).
    name: Option<String>,
    /// The unit they will work at; omit for the root unit. It must be in your scope.
    org_id: Option<Uuid>,
    /// Roles given at that unit when they accept; you must have every permission of each role.
    #[validate(length(max = 100))]
    role_ids: Vec<Uuid>,
    /// Your own reference, up to 200 characters.
    reference: Option<String>,
}

#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct InvitationQuery {
    /// Only `pending`, `accepted` or `revoked` invitations.
    #[param(example = "pending")]
    status: Option<String>,
}

/// Accept an invitation.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AcceptInvitationRequest {
    /// The token from the invitation mail.
    #[validate(length(min = 1, max = 512))]
    #[schema(write_only)]
    token: String,
    /// For a new account: display name (default: the one in the invitation).
    name: Option<String>,
    /// For a new account: a password (15 to 128 characters, not a common or breached one).
    /// Omit to sign in later with a link or add a passkey with the tokens returned here.
    #[schema(write_only)]
    password: Option<String>,
    /// Form token from `GET /api/v1/antispam/token?scope=auth:invitation`, when the server asks for one
    /// (`antispam` in `GET /api/v1/kernel/client-config`) and you are not signed in. Ask for it on the
    /// tenant's domain or with its `Autoxide-Tenant` header. Works once.
    #[validate(length(max = 1024))]
    #[schema(write_only)]
    form_token: Option<String>,
    /// The solution of the challenge that came with the form token (the ALTCHA widget's
    /// payload), when there was one.
    #[validate(length(max = 4096))]
    challenge: Option<String>,
}

/// The result of accepting.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AcceptedResponse {
    /// The account that now has the roles.
    user_id: Uuid,
    /// Tokens of a new session when a new account was created; `null` when you accepted with
    /// your existing account.
    tokens: Option<TokenResponse>,
}

/// List invitations.
///
/// Requires `auth.invitations.manage`; only invitations at units in your scope. Newest first
/// unless `order=asc`.
#[endpoint(
    get,
    path = "/invitations",
    permission = "auth.invitations.manage",
    operation_id = "list_invitations",
    params(InvitationQuery, PageQuery),
    responses(
        (status = 200, description = "One page of invitations.", body = Page<InvitationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.invitations.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_invitations(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<InvitationQuery>,
    Query(query): Query<PageQuery>,
) -> Result<Page<InvitationResponse>, Error> {
    principal.may_attempt(&INVITATIONS_MANAGE)?;
    let page = PageRequest::try_from(query)?;
    let found =
        state.invitations.list(&tenant, &principal, filter.status.as_deref(), &page).await?;
    Ok(found.map(InvitationResponse::from))
}

/// Invite someone by email.
///
/// Requires `auth.invitations.manage` at the unit. The mail (in the language of
/// `Accept-Language`) goes out shortly; the invitation can be accepted for
/// `AUTOXIDE_AUTH_INVITATION_DAYS` days.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    post,
    path = "/invitations",
    permission = "auth.invitations.manage", approval = "agent",
    operation_id = "create_invitation",
    request_body = InvitationRequest,
    responses(
        (status = 201, description = "The invitation; its mail is on its way.", body = Data<InvitationResponse>, headers(("Location" = String, description = "Address of the invitation."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission (`permission_denied`), the unit is outside your scope (`org_out_of_scope`), the unit or a unit above it is not active (`org_frozen`), you entered this tenant through support access (`auth.home_account_required`), or a role you would give has permissions you do not have as widely as it would cover (code `auth.role_beyond_you`; `errors` names the role).", body = Problem),
        (status = 422, description = "The email is invalid or a role does not exist; see `errors`.", body = Problem),
    )
)]
async fn create_invitation(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    ValidJson(input): ValidJson<InvitationRequest>,
) -> Result<Created<InvitationResponse>, Error> {
    principal.may_attempt(&INVITATIONS_MANAGE)?;
    let input = NewInvitation {
        email: input.email,
        name: input.name,
        org_id: input.org_id,
        role_ids: input.role_ids,
        reference: input.reference,
    };
    let row = state.invitations.create(&tenant, Some(&principal), input, language).await?;
    let path = format!("/auth/invitations/{}", row.id);
    Ok(Created::new(path, row.into()))
}

/// Revoke an invitation.
///
/// Requires `auth.invitations.manage` at its unit. Its link stops working. Revoking again
/// changes nothing; an accepted invitation cannot be revoked.
#[endpoint(
    delete,
    path = "/invitations/{id}",
    permission = "auth.invitations.manage",
    operation_id = "revoke_invitation",
    params(("id" = Uuid, Path, description = "Id of the invitation.")),
    responses(
        (status = 200, description = "The invitation, revoked.", body = Data<InvitationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.invitations.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No invitation with this id in your scope; code `auth.invitation_not_found`.", body = Problem),
        (status = 409, description = "It was already accepted; code `auth.invitation_not_pending`.", body = Problem),
    )
)]
async fn revoke_invitation(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<InvitationResponse>, Error> {
    principal.may_attempt(&INVITATIONS_MANAGE)?;
    let row = state.invitations.revoke(&tenant, &principal, id).await?;
    Ok(Data { data: row.into() })
}

/// Send an invitation again.
///
/// Requires `auth.invitations.manage` at its unit. The old link stops working; the new one is
/// valid for `AUTOXIDE_AUTH_INVITATION_DAYS` days from now.
#[endpoint(
    post,
    path = "/invitations/{id}/resend",
    permission = "auth.invitations.manage",
    operation_id = "resend_invitation",
    params(("id" = Uuid, Path, description = "Id of the invitation.")),
    responses(
        (status = 200, description = "The invitation; a new mail is on its way.", body = Data<InvitationResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.invitations.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No invitation with this id in your scope; code `auth.invitation_not_found`.", body = Problem),
        (status = 409, description = "It was already accepted or revoked; code `auth.invitation_not_pending`.", body = Problem),
    )
)]
async fn resend_invitation(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path(id): Path<Uuid>,
) -> Result<Data<InvitationResponse>, Error> {
    principal.may_attempt(&INVITATIONS_MANAGE)?;
    let row = state.invitations.resend(&tenant, &principal, id, language).await?;
    Ok(Data { data: row.into() })
}

/// Accept an invitation with the token from its mail.
///
/// No sign-in needed for a new account: it is created (its email counts as verified) and signed
/// in. When the email already has an account, sign in with it first and call this with your
/// access token: the roles are added to it. The token works once.
#[endpoint(
    post,
    path = "/invitations/accept",
    public,
    operation_id = "accept_invitation",
    security((), ("bearer" = [])),
    request_body = AcceptInvitationRequest,
    responses(
        (status = 200, description = "Accepted.", body = Data<AcceptedResponse>),
        (status = 400, description = "The invitation is wrong, used, revoked or expired (code `auth.invitation_invalid`); or, without signing in, a form token is needed and is missing, wrong, expired, already used or for another form, or its challenge was not solved (codes `antispam.token_missing`, `antispam.token_invalid`, `antispam.token_expired`, `auth.form_token_used`, `antispam.challenge_required`, `antispam.challenge_failed`; get a new token and send again).", body = Problem),
        (status = 403, description = "You are signed in with another account than the invited email (code `auth.invitation_email_mismatch`), the tenant is read-only (code `tenant_read_only`), the invitation's unit is no longer active (code `org_frozen`), or you accept an invitation you sent yourself and a role it gives is beyond your lasting permissions (code `auth.role_beyond_you`).", body = Problem),
        (status = 409, description = "The email already has an account: sign in, then accept (code `auth.invitation_sign_in_required`); or a role of the invitation bans a permission and you are the last active administrator (code `auth.last_admin`) or the last active administrator with two-step sign-in while the `admin` role requires two-step sign-in (code `auth.admin_needs_second_factor`).", body = Problem),
        (status = 422, description = "The password breaks the rules: it must be 15 to 128 characters (more when the tenant raises `auth.password_min_length`) and neither on the list of common or breached passwords nor contain the account email, account name, tenant name or service name (field code `common_password`); see `errors`.", body = Problem),
        (status = 429, description = "Without signing in: too many requests from this network in the last hour (AUTOXIDE_AUTH_ANTISPAM_PER_ADDRESS_PER_HOUR); code `auth.form_rate_limited`. Wait the number of seconds in the `Retry-After` header.", body = Problem),
    )
)]
async fn accept_invitation(
    State(state): State<Arc<HttpState>>,
    OptionalTenant(tenant): OptionalTenant,
    principal: Option<Principal>,
    headers: Headers,
    client: ClientInfo,
    ValidJson(input): ValidJson<AcceptInvitationRequest>,
) -> Result<Data<AcceptedResponse>, Error> {
    let accepter = Accepter {
        principal: principal.as_ref(),
        user_agent: super::user_agent_of(&headers),
        proof: FormProof {
            token: input.form_token.as_deref(),
            challenge: input.challenge.as_deref(),
            client: Some(&client),
            email: None,
        },
    };
    let accepted = state
        .invitations
        .accept(tenant.as_ref(), &input.token, input.name, input.password, accepter)
        .await?;
    if let Some(tokens) = &accepted.tokens {
        super::note_country_of(&state, &accepted.tenant, &headers, tokens.session_id).await;
    }
    Ok(Data {
        data: AcceptedResponse {
            user_id: accepted.user_id,
            tokens: accepted.tokens.map(TokenResponse::from),
        },
    })
}
