//! Endpoint đặt lại mật khẩu qua mail.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::{ClientInfo, Queued};
use autoxide_kernel::http::{NoContent, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::response::Problem;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::OptionalTenant;
use serde::Deserialize;

use super::HttpState;
use crate::antispam::FormProof;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    // Khách chỉ đọc: quên mật khẩu vẫn lấy lại được để đăng nhập xem dữ liệu (A-3.11).
    routes![request_reset, confirm_reset].allowed_while_read_only()
}

/// The account whose password to reset.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResetRequest {
    #[validate(length(min = 1, max = 254))]
    #[schema(example = "ada@example.com")]
    email: String,
    /// `staff` (default) or `end_user`: an end-user account of this tenant is separate
    /// from a staff account with the same email.
    #[serde(default)]
    realm: autoxide_kernel::access::Realm,
    /// Form token from `GET /api/v1/antispam/token?scope=auth:password-reset`, when the server asks for one
    /// (`antispam` in `GET /api/v1/kernel/client-config`). Works once.
    #[validate(length(max = 1024))]
    #[schema(write_only)]
    form_token: Option<String>,
    /// The solution of the challenge that came with the form token (the ALTCHA widget's
    /// payload), when there was one.
    #[validate(length(max = 4096))]
    challenge: Option<String>,
}

/// A new password, with the token from the reset mail.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResetConfirmation {
    /// The token from the reset mail.
    #[schema(write_only)]
    token: String,
    /// 15 to 128 characters, not a common or breached password.
    #[schema(write_only)]
    password: String,
}

/// Ask for a password-reset mail.
///
/// Always answers 202, whether or not an account has this email, and in the same time:
/// the account is looked up and the mail sent by a background job a moment later, so
/// neither the answer nor its timing reveals who has an account. When one does, a mail
/// with a reset token (valid 30 minutes) is sent in the language of `Accept-Language`. At
/// most one mail per minute per account.
#[endpoint(
    post,
    path = "/password-reset",
    public,
    operation_id = "request_password_reset",
    request_body = ResetRequest,
    responses(
        (status = 202, description = "If an active account has this email, a reset mail is on its way."),
        (status = 400, description = "A form token is needed and is missing, wrong, expired or for another form, or its challenge was not solved; codes `antispam.token_missing`, `antispam.token_invalid`, `antispam.token_expired`, `antispam.challenge_required`, `antispam.challenge_failed`. Get a new token and send the form again.", body = Problem),
        (status = 422, description = "The body is missing a field or a value is invalid.", body = Problem),
        (status = 429, description = "Too many requests from this network or for this email in the last hour (AUTOXIDE_AUTH_ANTISPAM_PER_ADDRESS_PER_HOUR, AUTOXIDE_AUTH_ANTISPAM_PER_EMAIL_PER_HOUR); code `auth.form_rate_limited`. Wait the number of seconds in the `Retry-After` header.", body = Problem),
    )
)]
async fn request_reset(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    language: Language,
    client: ClientInfo,
    ValidJson(input): ValidJson<ResetRequest>,
) -> Result<Queued, Error> {
    let proof = FormProof {
        token: input.form_token.as_deref(),
        challenge: input.challenge.as_deref(),
        client: Some(&client),
        email: Some(&input.email),
    };
    state.resets.request(&tenant, &input.email, input.realm, language, proof).await?;
    Ok(Queued)
}

/// Choose a new password with the token from the reset mail.
///
/// Signs the account out everywhere; every other reset token of the account stops
/// working. Then sign in with the new password. Needs no tenant header: the token
/// names its tenant.
#[endpoint(
    post,
    path = "/password-reset/confirm",
    public,
    operation_id = "confirm_password_reset",
    request_body = ResetConfirmation,
    responses(
        (status = 204, description = "The password was changed."),
        (status = 400, description = "The token is unknown, expired or used; code `auth.invalid_reset_token`, with `reason` (`expired`, `used` or `unknown`). Ask for a new mail with `POST /api/v1/auth/password-reset`.", body = Problem),
        (status = 403, description = "The tenant signs its staff in only through its sign-in provider (setting `auth.sso_only`) and the account is not an emergency account, so a password is no way in; code `auth.sso_required`.", body = Problem),
        (status = 422, description = "The password breaks the rules: it must be 15 to 128 characters (more when the tenant raises `auth.password_min_length`) and neither on the list of common or breached passwords nor contain the account email, account name, tenant name or service name (field code `common_password`); see `errors`.", body = Problem),
    )
)]
async fn confirm_reset(
    State(state): State<Arc<HttpState>>,
    OptionalTenant(tenant): OptionalTenant,
    ValidJson(input): ValidJson<ResetConfirmation>,
) -> Result<NoContent, Error> {
    // Khách lấy từ token trong link: chạy cả trên tên miền chính không header.
    state.resets.confirm(tenant.as_ref(), &input.token, input.password).await?;
    Ok(NoContent)
}

#[cfg(test)]
mod tests {
    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::http::StatusCode;
    use serde_json::json;

    use crate::http::test_support::{app, call};

    #[tokio::test]
    async fn yeu_cau_dat_lai_luon_tra_202() {
        TestDatabase::run(async |test| {
            let (app, services) = app(test).await;

            let known = json!({"email": "ada@example.com"});
            let unknown = json!({"email": "ghost@example.com"});
            let (status_known, _, _) =
                call(&app, "POST", "/password-reset", None, Some(known)).await;
            let (status_unknown, _, _) =
                call(&app, "POST", "/password-reset", None, Some(unknown)).await;

            // Cùng một câu trả lời: không ai biết email nào có tài khoản. Request chỉ xếp job:
            // mail đi khi worker chạy.
            assert_eq!(status_known, StatusCode::ACCEPTED);
            assert_eq!(status_unknown, StatusCode::ACCEPTED);
            assert!(services.mails.sent().is_empty());
            crate::testing::send_resets(&services).await;
            assert_eq!(services.mails.sent().len(), 1);

            let body = json!({"token": "nope", "password": "a brand new passphrase"});
            let (status, _, problem) =
                call(&app, "POST", "/password-reset/confirm", None, Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(problem["code"], "auth.invalid_reset_token");
        })
        .await
        .unwrap();
    }
}
