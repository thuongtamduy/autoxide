//! Tool MCP gửi lại mail xác minh email: cùng service với `POST /api/v1/auth/me/email/verification` và
//! `POST /api/v1/auth/users/{id}/email/verification`; và cách chọn ngôn ngữ cho mọi mail tool `auth` gửi.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::HttpState;
use crate::permissions::USERS_MANAGE;

/// Ngôn ngữ của mail do tool gửi. REST đọc header `Accept-Language`; tool MCP không thấy header của request nên nhận
/// trường `language` (cùng cú pháp, vd `vi` hay `vi, en;q=0.5`). Không nêu thì theo ngôn ngữ ưa thích của tài khoản
/// người gọi (`locale`), không có nữa thì tiếng Anh. Khác REST: REST thiếu header thì luôn tiếng Anh, không xem `locale`
/// của người gọi.
pub(super) async fn mail_language(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    language: Option<&str>,
) -> Result<Language, Error> {
    match language {
        Some(tag) => Ok(Language::negotiate(Some(tag))),
        None => state.users.mail_language(tenant, principal.user_id(), Language::En).await,
    }
}

/// The language of the mail.
#[derive(Debug, Default, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MailLanguageInput {
    /// Language of the mail, `en` or `vi` (an `Accept-Language` value works too); omit for your account's language,
    /// else English.
    #[validate(length(max = 200))]
    language: Option<String>,
}

/// A user, and the language of the mail.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UserMailInput {
    /// Id of the user.
    id: Uuid,
    /// Language of the mail, `en` or `vi` (an `Accept-Language` value works too); omit for your account's language,
    /// else English.
    #[validate(length(max = 200))]
    language: Option<String>,
}

/// A mail is on its way.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MailQueued {
    /// Always `true`: the mail goes out shortly.
    queued: bool,
}

pub(super) fn tools(state: &Arc<HttpState>) -> Vec<Tool> {
    let (own, other) = (state.clone(), state.clone());
    vec![
        Tool::new(
            "resend_email_verification",
            "Send the verification mail for your own email address again; its token is valid 24 hours. At most one \
             mail per minute per address. Needs a password session.",
            move |tenant: TenantContext, principal: Principal, input: MailLanguageInput| {
                let state = own.clone();
                async move {
                    crate::access::require_session(&principal)?;
                    let language =
                        mail_language(&state, &tenant, &principal, input.language.as_deref()).await?;
                    let (actor, id) = (Actor::from(&principal), principal.user_id());
                    state.verifications.send_current_by(&tenant, actor, id, language).await?;
                    Ok::<_, Error>(MailQueued { queued: true })
                }
            },
        )
        .open_world()
        .for_any_signed_in()
        .not_for_api_keys(),
        Tool::new(
            "resend_user_email_verification",
            "Send the verification mail of a user again, to their current address, e.g. when they lost it; its token \
             is valid 24 hours. At most one mail per minute per address. You need every permission the user has.",
            move |tenant: TenantContext, principal: Principal, input: UserMailInput| {
                let state = other.clone();
                async move {
                    // Quyền và người nhận trước, rồi mới đọc ngôn ngữ của người gọi.
                    crate::http::email::may_resend_for_user(&state, &tenant, &principal, input.id).await?;
                    let language =
                        mail_language(&state, &tenant, &principal, input.language.as_deref()).await?;
                    state
                        .verifications
                        .send_current_by(&tenant, state.roles.by(&principal), input.id, language)
                        .await?;
                    Ok::<_, Error>(MailQueued { queued: true })
                }
            },
        )
        .open_world()
        .requires(USERS_MANAGE),
    ]
}
