//! Endpoint xác minh email và đổi email.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Queued;
use autoxide_kernel::http::{
    NoContent, Path, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::OptionalTenant;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::HttpState;
use super::users::UserResponse;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![resend_verification, resend_user_verification, change_email, cancel_email_change].merge(
        // Link trong thư vẫn dùng được khi khách chỉ đọc (A-3.11).
        routes![confirm_email, report_email_change].allowed_while_read_only(),
    )
}

/// A new email address for the signed-in account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeEmailRequest {
    /// The new address. Case and surrounding spaces do not matter.
    #[schema(example = "ada@example.org")]
    new_email: String,
    /// Your current password.
    #[serde(default)]
    #[schema(write_only)]
    current_password: String,
    /// A confirmation token from `POST /api/v1/auth/me/reauth`, instead of `current_password`
    /// (accounts without a password use this). Exactly one of the two.
    #[schema(write_only)]
    reauth_token: Option<String>,
}

/// The token from a verification mail.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VerificationConfirmation {
    #[validate(length(min = 1, max = 256))]
    #[schema(write_only)]
    token: String,
}

/// The token from the mail sent to the old address after an email change.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EmailChangeReport {
    #[validate(length(min = 1, max = 256))]
    #[schema(write_only)]
    token: String,
}

/// Send the verification mail for your email address again.
///
/// The mail (in the language of `Accept-Language`) carries a token valid 24 hours;
/// confirm it with `POST /api/v1/auth/email-verification/confirm`. At most one mail
/// per minute per address.
#[endpoint(
    post,
    path = "/me/email/verification",
    signed_in,
    operation_id = "resend_email_verification",
    responses(
        (status = 202, description = "A verification mail is on its way."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key or a token given to an app; sign in with your password (code `auth.session_required`).", body = Problem),
        (status = 409, description = "The address is already verified (code `auth.email_already_verified`), or the user is a service account, which has no email (code `auth.not_a_person`).", body = Problem),
    )
)]
async fn resend_verification(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
) -> Result<Queued, Error> {
    super::require_session(&principal)?;
    state.verifications.send_current(&tenant, principal.user_id(), language).await?;
    Ok(Queued)
}

/// Send the verification mail of a user again.
///
/// Requires `auth.users.manage`, and every permission the user has (you cannot act on someone
/// with more power than you). For a teammate who lost or never got the mail: it goes to the
/// user's current address (in the language of `Accept-Language`), with a token valid 24 hours.
/// At most one mail per minute per address.
#[endpoint(
    post,
    path = "/users/{id}/email/verification",
    permission = "auth.users.manage",
    operation_id = "resend_user_email_verification",
    params(("id" = Uuid, Path, description = "Id of the user.")),
    responses(
        (status = 202, description = "A verification mail is on its way to the user."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), or the user has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "The address is already verified (code `auth.email_already_verified`), or the user is a service account, which has no email (code `auth.not_a_person`). Or your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
    )
)]
async fn resend_user_verification(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path(id): Path<Uuid>,
) -> Result<Queued, Error> {
    resend_for_user(&state, &tenant, &principal, id, language).await?;
    Ok(Queued)
}

// Thân của `resend_user_email_verification` (tool MCP kiểm quyền bằng `may_resend_for_user` trước khi đọc ngôn ngữ).
async fn resend_for_user(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    language: Language,
) -> Result<(), Error> {
    may_resend_for_user(state, tenant, principal, id).await?;
    state.verifications.send_current_by(tenant, state.roles.by(principal), id, language).await
}

/// Người gọi được gửi lại mail xác minh cho người `id` không: có `auth.users.manage`, người dùng có thật, và người gọi
/// có mọi permission của họ. Tool MCP gọi hàm này trước khi đọc gì khác (ngôn ngữ của người gọi).
pub(crate) async fn may_resend_for_user(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<(), Error> {
    principal.require(&crate::permissions::USERS_MANAGE)?;
    // `require_covers` đọc bản vừa commit và trả `auth.user_not_found` khi `id` không phải nhân sự của khách.
    state.roles.require_covers(tenant, principal, id).await
}

/// Change your email address.
///
/// Needs the current password and a session signed in with a password (an API key
/// cannot do this). A verification mail goes to the NEW address; the email changes
/// only when its token is confirmed with `POST /api/v1/auth/email-verification/confirm`,
/// within 24 hours. Until then the old address stays in use. Wrong passwords count
/// towards the sign-in lock of the account. Once the change is confirmed, the OLD address gets
/// a mail saying so, with a token to report the change if the owner did not make it
/// (`POST /api/v1/auth/email-change/report`, valid 7 days). The answer is the same when the new address already
/// belongs to another account (so it does not reveal which addresses have accounts): no change can happen then, and
/// that account's owner gets a mail saying someone tried.
#[endpoint(
    post,
    path = "/me/email",
    signed_in,
    operation_id = "change_email",
    request_body = ChangeEmailRequest,
    responses(
        (status = 202, description = "A verification mail is on its way to the new address (or, when the address already has an account, a notice to its owner)."),
        (status = 400, description = "The current password is wrong; code `auth.wrong_password`. A user who forgot it resets it with `POST /api/v1/auth/password-reset`.", body = Problem),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key (code `auth.session_required`), or the account is disabled (code `auth.user_disabled`).", body = Problem),
        (status = 409, description = "It is already your verified address; code `auth.email_already_verified`.", body = Problem),
        (status = 422, description = "The body is missing a field or the address is invalid; see `errors`.", body = Problem),
        (status = 429, description = "Too many wrong passwords for this email (code `auth.login_throttled`), or more than 5 email change requests for this account within an hour (code `auth.email_change_throttled`). Wait the number of seconds in the `Retry-After` header.", body = Problem),
    )
)]
async fn change_email(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    ValidJson(input): ValidJson<ChangeEmailRequest>,
) -> Result<Queued, Error> {
    super::require_session(&principal)?;
    state
        .verifications
        .change_email_confirmed(
            &tenant,
            principal.user_id(),
            &input.current_password,
            input.reauth_token.as_deref(),
            &input.new_email,
            language,
        )
        .await?;
    Ok(Queued)
}

/// Cancel a pending email change.
///
/// Any user signed in with a session (not an API key or an app's token), for their own account. The link sent to the new address stops working
/// (as does any other verification link of the account; ask for a new one if needed) and the
/// email stays as it is. See the pending change in `pending_email` of `GET /api/v1/auth/me`.
#[endpoint(
    delete,
    path = "/me/email",
    signed_in,
    operation_id = "cancel_email_change",
    responses(
        (status = 204, description = "The change was cancelled."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key or a token given to an app; sign in with your password (code `auth.session_required`).", body = Problem),
        (status = 404, description = "No change is waiting; code `auth.no_pending_email_change`.", body = Problem),
    )
)]
async fn cancel_email_change(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoContent, Error> {
    super::require_session(&principal)?;
    state.verifications.cancel_change(&tenant, principal.user_id()).await?;
    Ok(NoContent)
}

/// Confirm an email address with the token from a verification mail.
///
/// Send it signed in to the account (its access token in `Authorization`) when you can: the token proves the mail
/// was received, the sign-in proves it reached the person who set up the account.
///
/// - A token sent for a new address (`POST /api/v1/auth/me/email`) needs that sign-in; then the account's email
///   becomes that address (sign in with it from now on).
/// - The first confirmation of an account works without it, but then the mailbox owner takes the account over: the
///   password, sessions, passkeys, API keys, linked providers, approved apps, phone number and identity
///   check set up before are removed, and active temporary roles end (`has_password` is `false` in the answer). A
///   mail to choose a password goes to the address (in the language of `Accept-Language`). Two-step sign-in with TOTP
///   stays, except on an account created with `POST /api/v1/auth/registrations`. The sign-in is needed when a passkey
///   is the only second step of a role requiring two-step sign-in, and when the tenant signs its staff in only
///   through its sign-in providers (`auth.sso_only`) and the account is linked to one.
///
/// Every other verification token of the account stops working. Needs no tenant header: the token names its tenant.
#[endpoint(
    post,
    path = "/email-verification/confirm",
    public,
    operation_id = "confirm_email_verification",
    request_body = VerificationConfirmation,
    responses(
        (status = 200, description = "Verified; the account as it is now.", body = Data<UserResponse>),
        (status = 400, description = "The token is unknown, expired or used; code `auth.invalid_verification_token`, with `reason` (`expired`, `used` or `unknown`). Ask for a new mail with `POST /api/v1/auth/me/email/verification`.", body = Problem),
        (status = 401, description = "The `Authorization` header is present but invalid (see `GET /api/v1/auth/me` for the codes).", body = Problem),
        (status = 403, description = "The call is not signed in to the account, and the token is for a new address of it, or confirming it would remove the account's only way in (a required passkey, or the linked provider under `auth.sso_only`); code `auth.verification_sign_in_required`. Sign in, then send the same token again: it still works.", body = Problem),
        (status = 409, description = "Another account took this address meanwhile; code `auth.email_taken`.", body = Problem),
        (status = 422, description = "The body is missing a field or a value is invalid.", body = Problem),
    )
)]
async fn confirm_email(
    State(state): State<Arc<HttpState>>,
    OptionalTenant(tenant): OptionalTenant,
    principal: Option<Principal>,
    language: Language,
    ValidJson(input): ValidJson<VerificationConfirmation>,
) -> Result<Data<UserResponse>, Error> {
    // Khách lấy từ token trong link: chạy cả trên tên miền chính không header. Phiên của người gọi (nếu có) chứng minh
    // người mở link chính là chủ tài khoản.
    let (tenant, user) = state
        .verifications
        .confirm(tenant.as_ref(), &input.token, language, principal.as_ref())
        .await?;
    // Người có token trong link là chủ tài khoản: thấy email của chính mình.
    let owner = autoxide_kernel::access::Principal::with_grants(user.id, []);
    Ok(Data { data: super::users::describe(&state.users, &tenant, &owner, user).await? })
}

/// Report an email change you did not make.
///
/// Needs no sign-in: the token comes from the mail sent to the old address after the
/// account's email changed. The account is then locked against whoever changed it: signed
/// out everywhere, its password removed (sign-in with a password stops working), its API
/// keys, passkeys and pending tokens removed. Two-step sign-in with TOTP stays, and so do
/// passkeys that are the only second step of a role requiring two-step sign-in: the
/// password-reset mail alone does not get past them. Such a kept passkey still signs in, so if
/// one is not yours, sign in with your own passkey and remove it, or ask an administrator to
/// remove it; a TOTP that is not yours: ask an administrator. When no other account took
/// the old address meanwhile, the email goes back to it and a mail to choose a new password
/// is sent there (in the language of `Accept-Language`); otherwise ask an administrator.
/// Needs no tenant header: the token names its tenant.
#[endpoint(
    post,
    path = "/email-change/report",
    public,
    operation_id = "report_email_change",
    request_body = EmailChangeReport,
    responses(
        (status = 204, description = "Reported; the account is locked and, when the old address was free, given back to it."),
        (status = 400, description = "The token is unknown, expired or used; code `auth.invalid_email_change_report_token`, with `reason` (`expired`, `used` or `unknown`).", body = Problem),
        (status = 422, description = "The body is missing a field or a value is invalid.", body = Problem),
    )
)]
async fn report_email_change(
    State(state): State<Arc<HttpState>>,
    OptionalTenant(tenant): OptionalTenant,
    language: Language,
    ValidJson(input): ValidJson<EmailChangeReport>,
) -> Result<NoContent, Error> {
    // Khách lấy từ token trong link: chạy cả trên tên miền chính không header.
    state.verifications.report(tenant.as_ref(), &input.token, language).await?;
    Ok(NoContent)
}

#[cfg(test)]
mod tests {
    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::http::StatusCode;
    use serde_json::json;

    use crate::http::test_support::{PASSWORD, app_with, bearer, call};

    /// Token trong mail cuối cùng.
    fn token(services: &crate::testing::Services) -> String {
        let sent = services.mails.sent();
        let text = &sent.last().unwrap().text;
        text.split_whitespace().find(|word| word.len() == 43).unwrap().to_owned()
    }

    #[tokio::test]
    async fn dang_ky_xac_minh_roi_doi_email() {
        TestDatabase::run(async |test| {
            let (app, services) = app_with(test, true).await;
            let body = json!({"email": "bob@example.com", "name": "Bob", "password": PASSWORD});
            let (status, _, accepted) =
                call(&app, "POST", "/registrations", None, Some(body)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");
            let bob = services.users.find_by_email(&services.tenant, "bob@example.com").await;
            assert!(bob.unwrap().unwrap().email_verified_at.is_none());

            // Người đăng ký mở link khi đang đăng nhập: xác minh, giữ nguyên mật khẩu.
            let bob = bearer(&app, "bob@example.com", PASSWORD).await;
            let body = json!({"token": token(&services)});
            let (status, _, verified) =
                call(&app, "POST", "/email-verification/confirm", Some(&bob), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{verified}");
            assert!(verified["data"]["email_verified_at"].is_string());
            assert_eq!(verified["data"]["has_password"], true);
            // Email đã xác minh: không còn dấu chờ xác minh.
            assert_eq!(
                crate::testing::count_rows(&services.database, "auth_pending_registration").await,
                0
            );

            let (status, _, me) = call(&app, "GET", "/me", Some(&bob), None).await;
            assert_eq!(status, StatusCode::OK);
            assert!(me["data"]["email_verified_at"].is_string());
            let (status, _, problem) =
                call(&app, "POST", "/me/email/verification", Some(&bob), None).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(problem["code"], "auth.email_already_verified");

            let body = json!({"new_email": "bob@new.example", "current_password": PASSWORD});
            let (status, _, _) = call(&app, "POST", "/me/email", Some(&bob), Some(body)).await;
            assert_eq!(status, StatusCode::ACCEPTED);
            // Link đổi email mở mà không đăng nhập: từ chối, token còn dùng được.
            let body = json!({"token": token(&services)});
            let (status, _, refused) =
                call(&app, "POST", "/email-verification/confirm", None, Some(body.clone())).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
            assert_eq!(refused["code"], "auth.verification_sign_in_required");
            let (status, _, changed) =
                call(&app, "POST", "/email-verification/confirm", Some(&bob), Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{changed}");
            assert_eq!(changed["data"]["email"], "bob@new.example");
        })
        .await
        .unwrap();
    }

    /// Tài khoản tự đăng ký: chưa xác minh email thì chưa bật được TOTP; lần xác minh đầu không kèm phiên của chính
    /// tài khoản thì người giữ hộp thư nhận tài khoản — mật khẩu và phiên cũ hết dùng, mail đặt mật khẩu được xếp gửi.
    #[tokio::test]
    async fn xac_minh_dau_khong_kem_phien_thi_nhan_tai_khoan() {
        TestDatabase::run(async |test| {
            let (app, services) = app_with(test, true).await;
            let body = json!({"email": "carol@example.com", "name": "Carol", "password": PASSWORD});
            let (status, _, _) = call(&app, "POST", "/registrations", None, Some(body)).await;
            assert_eq!(status, StatusCode::ACCEPTED);
            let link = token(&services);
            let early = bearer(&app, "carol@example.com", PASSWORD).await;
            let body = json!({"current_password": PASSWORD});
            let (status, _, refused) =
                call(&app, "POST", "/me/mfa/totp", Some(&early), Some(body)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
            assert_eq!(refused["code"], "auth.email_verification_required");
            crate::testing::take_jobs(&services, crate::reset::SEND_RESET).await;

            let body = json!({"token": link});
            let (status, _, claimed) =
                call(&app, "POST", "/email-verification/confirm", None, Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{claimed}");
            assert!(claimed["data"]["email_verified_at"].is_string());
            assert_eq!(claimed["data"]["has_password"], false);

            let (status, _, ended) = call(&app, "GET", "/me", Some(&early), None).await;
            assert_eq!(
                (status, ended["code"].as_str()),
                (StatusCode::UNAUTHORIZED, Some("auth.session_ended"))
            );
            let body = json!({"email": "carol@example.com", "password": PASSWORD});
            let (status, _, login) = call(&app, "POST", "/login", None, Some(body)).await;
            assert_eq!(
                (status, login["code"].as_str()),
                (StatusCode::UNAUTHORIZED, Some("auth.invalid_credentials"))
            );
            let resets = crate::testing::take_jobs(&services, crate::reset::SEND_RESET).await;
            assert_eq!(resets.len(), 1, "{resets:?}");
            assert!(resets[0].contains("carol@example.com"), "{resets:?}");
        })
        .await
        .unwrap();
    }

    /// Đề bài giao diện W-059: người quản trị gửi lại thư xác minh cho một người dùng; người
    /// không có quyền bị từ chối; địa chỉ đã xác minh thì 409.
    #[tokio::test]
    async fn quan_tri_vien_gui_lai_thu_xac_minh() {
        TestDatabase::run(async |test| {
            let (app, services) = app_with(test, false).await;
            let root = crate::api::NewAccount {
                email: "root@example.com".to_owned(),
                name: "Root".to_owned(),
                password: Some(PASSWORD.to_owned()),
                admin: true,
            };
            crate::api::Accounts::create(services.users.as_ref(), &services.tenant, root)
                .await
                .unwrap();
            let admin = bearer(&app, "root@example.com", PASSWORD).await;
            let ada = bearer(&app, "ada@example.com", PASSWORD).await;
            let ada_id = services
                .users
                .find_by_email(&services.tenant, "ada@example.com")
                .await
                .unwrap()
                .unwrap()
                .id;
            let path = format!("/users/{ada_id}/email/verification");
            let (status, _, _) = call(&app, "POST", &path, Some(&ada), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            let before = services.mails.sent().len();
            let (status, _, body) = call(&app, "POST", &path, Some(&admin), None).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{body}");
            let sent = services.mails.sent().clone();
            assert_eq!(sent.len(), before + 1);
            assert_eq!(sent.last().unwrap().to, "ada@example.com");

            let body = json!({"token": token(&services)});
            let (status, _, _) =
                call(&app, "POST", "/email-verification/confirm", None, Some(body)).await;
            assert_eq!(status, StatusCode::OK);
            let (status, _, problem) = call(&app, "POST", &path, Some(&admin), None).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (StatusCode::CONFLICT, Some("auth.email_already_verified"))
            );
            let missing = format!("/users/{}/email/verification", uuid::Uuid::now_v7());
            let (status, _, _) = call(&app, "POST", &missing, Some(&admin), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        })
        .await
        .unwrap();
    }
}
