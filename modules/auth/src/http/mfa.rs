//! Endpoint MFA: người dùng bật, xác nhận, tắt TOTP của chính mình; quản trị viên
//! xoá MFA của người dùng mất thiết bị.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Path, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{HttpState, require_session};
use crate::mfa::MfaStatus;
use crate::permissions::USERS_MANAGE;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        mfa_status,
        start_totp,
        confirm_totp,
        disable_totp,
        regenerate_recovery_codes,
        reset_user_mfa
    ]
}

/// Your two-step sign-in settings.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MfaStatusResponse {
    /// Sign-in asks for a code from an authenticator app.
    totp_enabled: bool,
    /// Unused recovery codes left. Make new ones before they run out.
    recovery_codes_remaining: u64,
}

impl From<MfaStatus> for MfaStatusResponse {
    fn from(status: MfaStatus) -> Self {
        MfaStatusResponse {
            totp_enabled: status.totp_enabled,
            recovery_codes_remaining: status.recovery_codes_remaining,
        }
    }
}

/// One-time recovery codes. Shown only once.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RecoveryCodesResponse {
    /// Each code signs in once in place of an authenticator code, e.g. after losing
    /// the phone. Store them somewhere safe, away from the phone.
    #[schema(example = json!(["abcd-efgh-ijkl-mnop", "qrst-uvwx-yz23-4567"]))]
    recovery_codes: Vec<String>,
}

/// What to enter in the authenticator app.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TotpSetupResponse {
    /// The secret, base32, for typing by hand.
    #[schema(example = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP")]
    secret: String,
    /// The same secret as an `otpauth://` URI: show it as a QR code to scan.
    #[schema(
        example = "otpauth://totp/Autoxide:ada%40example.com?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=Autoxide"
    )]
    otpauth_url: String,
}

/// Confirms starting two-step sign-in.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartTotpRequest {
    /// Your current password.
    #[serde(default)]
    #[validate(length(max = 1024))]
    #[schema(write_only)]
    current_password: String,
    /// A confirmation token from `POST /api/v1/auth/me/reauth`, instead of `current_password`
    /// (accounts without a password use this). Exactly one of the two.
    #[schema(write_only)]
    reauth_token: Option<String>,
}

/// A code from the authenticator app, or (where stated) a recovery code.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodeRequest {
    /// The 6-digit code currently shown by the app, or a recovery code where the
    /// endpoint accepts one.
    #[validate(length(min = 1, max = 64))]
    #[schema(example = "123456")]
    code: String,
}

/// Get your two-step sign-in settings.
///
/// Whether sign-in asks for a code from an authenticator app, and how many unused recovery codes
/// are left. Turn it on with `POST /api/v1/auth/me/mfa/totp`.
#[endpoint(
    get,
    path = "/me/mfa",
    signed_in,
    operation_id = "get_mfa",
    responses(
        (status = 200, description = "Your settings.", body = Data<MfaStatusResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
    )
)]
async fn mfa_status(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<MfaStatusResponse>, Error> {
    Ok(Data { data: state.mfa.status(&tenant, principal.user_id()).await?.into() })
}

/// Start turning on two-step sign-in with an authenticator app.
///
/// Returns a new secret to add to the app. Nothing changes until you confirm with
/// a code (`POST /api/v1/auth/me/mfa/totp/confirm`). Calling again replaces an
/// unconfirmed secret. Needs a password session, not an API key, and your current password:
/// a stolen access token alone cannot tie someone else's authenticator app to your account.
/// A wrong password counts as a failed sign-in.
#[endpoint(
    post,
    path = "/me/mfa/totp",
    signed_in,
    operation_id = "start_totp",
    request_body = StartTotpRequest,
    responses(
        (status = 200, description = "Add this secret to the authenticator app, then confirm.", body = Data<TotpSetupResponse>),
        (status = 400, description = "The current password is wrong; code `auth.wrong_password`. A user who forgot it resets it with `POST /api/v1/auth/password-reset`.", body = Problem),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "The request used an API key (code `auth.session_required`: sign in with `POST /api/v1/auth/login` and use that access token), the account signed up by itself and its email is not confirmed yet (code `auth.email_verification_required`), or this is the first second factor of an account whose role needs two-step sign-in and whose email is verified: prove the mailbox with a `reauth_token` sent by mail (`POST /api/v1/auth/me/reauth`, method `email_link`; code `auth.mfa_enrollment_mailbox_required`).", body = Problem),
        (status = 409, description = "Two-step sign-in is already on; code `auth.mfa_already_enabled`.", body = Problem),
    )
)]
async fn start_totp(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<StartTotpRequest>,
) -> Result<Data<TotpSetupResponse>, Error> {
    require_session(&principal)?;
    let setup = state
        .sessions
        .start_totp(
            &tenant,
            principal.user_id(),
            super::confirm(&input.current_password, input.reauth_token.as_deref())?,
        )
        .await?;
    Ok(Data { data: TotpSetupResponse { secret: setup.secret, otpauth_url: setup.otpauth_url } })
}

/// Confirm two-step sign-in with the first code from the app.
///
/// From now on, signing in asks for a code. The response holds ten one-time
/// recovery codes, shown only this once. Needs a password session. Every other
/// session of the account ends (their refresh tokens stop working) and the MCP
/// clients it approved lose access, as with `DELETE /api/v1/auth/me/sessions`;
/// the session making this call stays signed in.
#[endpoint(
    post,
    path = "/me/mfa/totp/confirm",
    signed_in,
    operation_id = "confirm_totp",
    request_body = CodeRequest,
    responses(
        (status = 200, description = "Two-step sign-in is on; store the recovery codes now.", body = Data<RecoveryCodesResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "The request used an API key (code `auth.session_required`: sign in with `POST /api/v1/auth/login` and use that access token), or the account signed up by itself and its email is not confirmed yet (code `auth.email_verification_required`).", body = Problem),
        (status = 409, description = "No setup was started (`auth.mfa_setup_not_started`; start one with `POST /api/v1/auth/me/mfa/totp`), or it is already on (`auth.mfa_already_enabled`).", body = Problem),
        (status = 422, description = "The code is wrong or expired; `errors` names the field `code`.", body = Problem),
    )
)]
async fn confirm_totp(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    headers: autoxide_kernel::http::Headers,
    ValidJson(input): ValidJson<CodeRequest>,
) -> Result<Data<RecoveryCodesResponse>, Error> {
    require_session(&principal)?;
    // Phiên của chính token đang gọi: giữ lại; mọi phiên khác kết thúc khi TOTP bật.
    let keep = state
        .sessions
        .verify_bearer(headers.get("authorization"))
        .await
        .ok()
        .and_then(|verified| verified.session);
    let recovery_codes =
        state.mfa.confirm_totp(&tenant, principal.user_id(), &input.code, keep).await?;
    Ok(Data { data: RecoveryCodesResponse { recovery_codes } })
}

/// Replace your recovery codes with ten new ones.
///
/// The old codes stop working. Needs a current authenticator code (not a recovery
/// code) and a password session.
#[endpoint(
    post,
    path = "/me/mfa/recovery-codes",
    signed_in,
    operation_id = "regenerate_recovery_codes",
    request_body = CodeRequest,
    responses(
        (status = 200, description = "The new codes; store them now.", body = Data<RecoveryCodesResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "The request used an API key; code `auth.session_required`. Sign in with `POST /api/v1/auth/login` and use that access token.", body = Problem),
        (status = 409, description = "Two-step sign-in is not on; code `auth.mfa_not_enabled`.", body = Problem),
        (status = 422, description = "The code is wrong or expired; `errors` names the field `code`.", body = Problem),
        (status = 429, description = "Too many wrong codes for this account in a row; code `auth.mfa_locked`. Wait the number of seconds in the `Retry-After` header, or ask an administrator to reset two-step sign-in.", body = Problem),
    )
)]
async fn regenerate_recovery_codes(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CodeRequest>,
) -> Result<Data<RecoveryCodesResponse>, Error> {
    require_session(&principal)?;
    let recovery_codes =
        state.mfa.regenerate_recovery_codes(&tenant, principal.user_id(), &input.code).await?;
    Ok(Data { data: RecoveryCodesResponse { recovery_codes } })
}

/// Turn off two-step sign-in.
///
/// Needs a current authenticator code or an unused recovery code, and a password
/// session. Remaining recovery codes are deleted.
#[endpoint(
    post,
    path = "/me/mfa/totp/disable",
    signed_in,
    operation_id = "disable_totp",
    request_body = CodeRequest,
    responses(
        (status = 200, description = "Two-step sign-in is off.", body = Data<MfaStatusResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "The request used an API key; code `auth.session_required`. Sign in with `POST /api/v1/auth/login` and use that access token.", body = Problem),
        (status = 409, description = "Two-step sign-in is not on (code `auth.mfa_not_enabled`), or you are the last active administrator with two-step sign-in while the `admin` role requires two-step sign-in (code `auth.admin_needs_second_factor`): add a passkey, or have another administrator turn it on, first.", body = Problem),
        (status = 422, description = "The code is wrong or expired; `errors` names the field `code`.", body = Problem),
        (status = 429, description = "Too many wrong codes for this account in a row; code `auth.mfa_locked`. Wait the number of seconds in the `Retry-After` header, or ask an administrator to reset two-step sign-in.", body = Problem),
    )
)]
async fn disable_totp(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CodeRequest>,
) -> Result<Data<MfaStatusResponse>, Error> {
    require_session(&principal)?;
    state.mfa.disable_totp(&tenant, principal.user_id(), &input.code).await?;
    Ok(Data { data: state.mfa.status(&tenant, principal.user_id()).await?.into() })
}

/// Turn off two-step sign-in for a user who lost their device.
///
/// Requires `auth.users.manage` and a recent sign-in (step-up). The user signs in with the password alone and can
/// set up a new device. Check who is asking before using this.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/users/{id}/mfa",
    permission = "auth.users.manage", approval = "agent",
    operation_id = "reset_user_mfa",
    params(("id" = Uuid, Path, description = "Id of the user.")),
    responses(
        (status = 204, description = "Two-step sign-in is off for this user (also when it was not on)."),
        (status = 401, description = "Not signed in (see `GET /api/v1/auth/me` for the codes), or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), or the user has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "The user is the last active administrator with two-step sign-in while the `admin` role requires two-step sign-in (code `auth.admin_needs_second_factor`), and has no passkey. Or your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
    )
)]
async fn reset_user_mfa(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.require(&USERS_MANAGE)?;
    // Gỡ yếu tố thứ hai của người khác mở đường vào tài khoản đó cho ai biết mật khẩu: phiên vừa xác nhận lại.
    principal.require_fresh(&USERS_MANAGE)?;
    // `require_covers` đọc bản vừa commit và trả `auth.user_not_found` khi `id` không phải nhân sự của khách.
    state.roles.require_covers(&tenant, &principal, id).await?;
    state.mfa.reset(&tenant, state.roles.by(&principal), id).await?;
    Ok(NoContent)
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::time::Timestamp;
    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::http::StatusCode;
    use serde_json::json;

    use crate::http::test_support::{PASSWORD, app, bearer, call};
    use crate::mfa::service::tests::code_at;

    #[tokio::test]
    async fn bat_va_tat_mfa_qua_api() {
        TestDatabase::run(async |test| {
            let (app, _) = app(test).await;
            let ada = bearer(&app, "ada@example.com", PASSWORD).await;

            // Thiếu hay sai mật khẩu hiện tại: không bắt đầu được.
            let (status, _, _) = call(&app, "POST", "/me/mfa/totp", Some(&ada), None).await;
            assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
            let wrong = json!({"current_password": "not it"});
            let (status, _, refused) =
                call(&app, "POST", "/me/mfa/totp", Some(&ada), Some(wrong)).await;
            assert_eq!(
                (status, refused["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("auth.wrong_password"))
            );
            let (status, _, setup) = call(
                &app,
                "POST",
                "/me/mfa/totp",
                Some(&ada),
                Some(json!({"current_password": PASSWORD})),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{setup}");
            let secret = setup["data"]["secret"].as_str().unwrap().to_owned();
            let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();

            let body = json!({"code": "000000"});
            let (status, _, wrong) =
                call(&app, "POST", "/me/mfa/totp/confirm", Some(&ada), Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");

            let body = json!({"code": code_at(&secret, now)});
            let (status, _, on) =
                call(&app, "POST", "/me/mfa/totp/confirm", Some(&ada), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{on}");
            assert_eq!(on["data"]["recovery_codes"].as_array().unwrap().len(), 10);
            let (_, _, status_body) = call(&app, "GET", "/me/mfa", Some(&ada), None).await;
            assert_eq!(status_body["data"]["totp_enabled"], true);
            assert_eq!(status_body["data"]["recovery_codes_remaining"], 10);

            let body = json!({"code": code_at(&secret, now + 30)});
            let (status, _, renewed) =
                call(&app, "POST", "/me/mfa/recovery-codes", Some(&ada), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{renewed}");
            assert_ne!(renewed["data"]["recovery_codes"], on["data"]["recovery_codes"]);

            // Tắt bằng một recovery code (như khi mất điện thoại).
            let body = json!({"code": renewed["data"]["recovery_codes"][0]});
            // Bật rồi thì đăng nhập phải qua hai bước.
            let credentials = json!({"email": "ada@example.com", "password": PASSWORD});
            let (status, _, login) = call(&app, "POST", "/login", None, Some(credentials)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{login}");
            assert!(login["data"].get("access_token").is_none());
            assert_eq!(login["data"]["methods"], json!(["totp", "recovery_code"]));
            let second = json!({
                "mfa_token": login["data"]["mfa_token"],
                "code": renewed["data"]["recovery_codes"][1],
            });
            let (status, _, tokens) = call(&app, "POST", "/login/mfa", None, Some(second)).await;
            assert_eq!(status, StatusCode::OK, "{tokens}");
            assert!(tokens["data"]["access_token"].is_string());

            let (status, _, off) =
                call(&app, "POST", "/me/mfa/totp/disable", Some(&ada), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{off}");
            assert_eq!(off["data"]["totp_enabled"], false);
        })
        .await
        .unwrap();
    }
    /// Kiểm thử bảo mật vòng 2: bật TOTP kết thúc mọi phiên mở bằng mật khẩu ở nơi khác (refresh token của chúng
    /// không làm mới được nữa); phiên đang bật giữ nguyên.
    #[tokio::test]
    async fn bat_totp_ket_thuc_cac_phien_khac() {
        TestDatabase::run(async |test| {
            let (app, _) = app(test).await;
            let credentials = json!({"email": "ada@example.com", "password": PASSWORD});
            let mut sessions = Vec::new();
            for _ in 0..2 {
                let (status, _, login) =
                    call(&app, "POST", "/login", None, Some(credentials.clone())).await;
                assert_eq!(status, StatusCode::OK, "{login}");
                sessions.push(login["data"].clone());
            }
            let (here, elsewhere) = (&sessions[0], &sessions[1]);
            let ada = format!("Bearer {}", here["access_token"].as_str().unwrap());
            let body = json!({"current_password": PASSWORD});
            let (status, _, setup) =
                call(&app, "POST", "/me/mfa/totp", Some(&ada), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{setup}");
            let secret = setup["data"]["secret"].as_str().unwrap();
            let now = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
            let body = json!({"code": code_at(secret, now)});
            let (status, _, on) =
                call(&app, "POST", "/me/mfa/totp/confirm", Some(&ada), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{on}");

            let body = json!({"refresh_token": elsewhere["refresh_token"]});
            let (status, _, problem) = call(&app, "POST", "/refresh", None, Some(body)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{problem}");
            let body = json!({"refresh_token": here["refresh_token"]});
            let (status, _, renewed) = call(&app, "POST", "/refresh", None, Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{renewed}");
        })
        .await
        .unwrap();
    }
}
