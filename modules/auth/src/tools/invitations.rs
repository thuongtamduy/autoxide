//! Tool MCP của lời mời: cùng service với `/api/v1/auth/invitations`.

use super::*;

/// A new invitation.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateInvitationInput {
    /// Email to invite.
    email: String,
    /// Display name for the new account.
    name: Option<String>,
    /// Unit the roles apply at; omit for the root unit. It must be in your scope.
    org_id: Option<Uuid>,
    /// Roles given on acceptance; you must have every permission of each.
    role_ids: Vec<Uuid>,
    /// Your own reference, up to 200 characters.
    reference: Option<String>,
    /// Language of the mail, `en` or `vi` (an `Accept-Language` value works too); omit for your account's language,
    /// else English.
    #[validate(length(max = 200))]
    language: Option<String>,
}

/// Which invitations to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListInvitationsInput {
    /// Only `pending`, `accepted` or `revoked`.
    status: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// Tool về lời mời: cùng service với `/api/v1/auth/invitations`.
pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    use crate::http::invitations::InvitationResponse;
    use crate::permissions::INVITATIONS_MANAGE;
    let (create, list, revoke) = (state.clone(), state.clone(), state.clone());
    vec![
        Tool::new(
            "create_invitation",
            "Invite someone by email to work at an organization unit with given roles; the mail \
             goes out shortly and the link can be used once. You can only invite with roles whose \
             permissions you have as widely (`auth.role_beyond_you`).",
            move |tenant: TenantContext, principal: Principal, input: CreateInvitationInput| {
                let state = create.clone();
                async move {
                    let language = super::email::mail_language(
                        &state,
                        &tenant,
                        &principal,
                        input.language.as_deref(),
                    )
                    .await?;
                    let input = crate::invitation::NewInvitation {
                        email: input.email,
                        name: input.name,
                        org_id: input.org_id,
                        role_ids: input.role_ids,
                        reference: input.reference,
                    };
                    let row = state
                        .invitations
                        .create(&tenant, Some(&principal), input, language)
                        .await?;
                    Ok::<_, Error>(InvitationResponse::from(row))
                }
            },
        )
        .open_world()
        .requires(INVITATIONS_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "list_invitations",
            "List the invitations at units in your scope, newest first; filter by status.",
            move |tenant: TenantContext, principal: Principal, input: ListInvitationsInput| {
                let state = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let status = input.status.as_deref();
                    let page = state.invitations.list(&tenant, &principal, status, &page).await?;
                    Ok::<_, Error>(page.map(InvitationResponse::from))
                }
            },
        )
        .requires(INVITATIONS_MANAGE)
        .read_only(),
        Tool::new(
            "revoke_invitation",
            "Revoke an invitation: its link stops working.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let state = revoke.clone();
                async move {
                    let row = state.invitations.revoke(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(InvitationResponse::from(row))
                }
            },
        )
        .idempotent()
        .requires(INVITATIONS_MANAGE),
    ]
}
