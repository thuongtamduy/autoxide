//! Endpoint số điện thoại đã xác minh của tài khoản: chủ tài khoản thêm / đổi (mã qua SMS), xác nhận, xoá; quản trị
//! viên xem, đặt, xoá. Logic ở `crate::phone`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::{
    NoContent, Path, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::privacy::mask_phone;
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::version::Precondition;
use autoxide_kernel::version::IfMatch;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{HttpState, require_session};
use crate::permissions::{USERS_MANAGE, USERS_READ};
use crate::phone::PhoneStatus;

pub(super) fn routes() -> Routes<Arc<HttpState>> {
    routes![
        get_phone,
        start_phone,
        confirm_phone,
        remove_phone,
        get_user_phone,
        set_user_phone,
        remove_user_phone
    ]
}

/// The phone number of an account.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PhoneResponse {
    /// The verified number, E.164; `null` when the account has none. SMS to the account go to this number.
    #[schema(example = "+84912345678", extensions(("x-data-class" = json!("personal"))))]
    phone: Option<String>,
    /// When `phone` was verified; `null` when there is none.
    verified_at: Option<Timestamp>,
    /// How `phone` was verified: `sms` (the owner typed the code sent to it) or `administrator` (set by an
    /// administrator); `null` when there is none.
    #[schema(example = "sms")]
    verified_by: Option<String>,
    /// The number waiting for its code (E.164); `null` when none, or when its code expired. It replaces `phone` once
    /// confirmed with `POST /api/v1/auth/me/phone/confirm`.
    #[schema(example = "+84987654321", extensions(("x-data-class" = json!("personal"))))]
    pending_phone: Option<String>,
    /// When the code sent to `pending_phone` expires.
    code_expires_at: Option<Timestamp>,
    /// Version of the record: an administrator sends it as it is in `If-Match` (MCP: `version`) when changing or removing
    /// the number. `null`: there is no record yet (`If-None-Match: *`).
    #[schema(example = "\"1766570000000000\"")]
    version: Option<String>,
}

impl From<PhoneStatus> for PhoneResponse {
    fn from(status: PhoneStatus) -> Self {
        PhoneResponse {
            phone: status.number,
            verified_at: status.verified_at,
            verified_by: status.verified_by,
            pending_phone: status.pending_number,
            code_expires_at: status.code_expires_at,
            version: status.version.map(autoxide_kernel::version::etag),
        }
    }
}

/// A phone number for an account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PhoneRequest {
    /// The number: international (`+84912345678`, `0084912345678`), or national (`0912345678`) when the server sets
    /// a default country (`AUTOXIDE_AUTH_PHONE_COUNTRY_CODE`). Spaces, dots, dashes and brackets are ignored.
    #[validate(length(min = 1, max = 32))]
    #[schema(example = "+84912345678")]
    phone: String,
}

/// The code sent by SMS.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PhoneCodeRequest {
    /// The 6-digit code.
    #[validate(length(min = 1, max = 16))]
    #[schema(example = "123456", write_only)]
    code: String,
}

/// Your phone number.
///
/// Any signed-in user, for their own account: the verified number and the one waiting for its code.
#[endpoint(
    get,
    path = "/me/phone",
    signed_in,
    operation_id = "get_phone",
    responses(
        (status = 200, description = "Your phone number; every field is `null` when you have none.", body = Data<PhoneResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
    )
)]
async fn get_phone(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<PhoneResponse>, Error> {
    Ok(Data { data: state.phones.status(&tenant, principal.user_id()).await?.into() })
}

/// Add or change your phone number.
///
/// Needs a session (not an API key or an app's token). Sends a 6-digit code by SMS to the number (in the language of
/// your account, else of `Accept-Language`), valid 10 minutes; confirm it with `POST /api/v1/auth/me/phone/confirm`.
/// Your current verified number stays until then. Asking again sends a new code and the old one stops working. At
/// most 5 codes per hour for an account, 5 per hour to one number in this tenant, and
/// `AUTOXIDE_AUTH_PHONE_CODES_PER_NUMBER` (default 10) per hour to one number across the server; a tenant sends at most
/// `AUTOXIDE_AUTH_PHONE_CODES_PER_TENANT` (default 200) codes per hour in all. When the SMS
/// provider fails, nothing is kept (no number waits for a code) and the try does not count for your account; it still
/// counts for the number and the tenant unless the provider refused the number, since the SMS may have gone out. When your verified number changes, a security
/// mail tells you. A number an administrator set for you can be verified the same way (`verified_by` then becomes `sms`).
#[endpoint(
    put,
    path = "/me/phone",
    signed_in,
    operation_id = "start_phone_verification",
    request_body = PhoneRequest,
    responses(
        (status = 200, description = "A code is on its way; `pending_phone` is the number waiting for it.", body = Data<PhoneResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key (code `auth.session_required`), or the account signed up by itself and its email is not confirmed yet (code `auth.email_verification_required`).", body = Problem),
        (status = 404, description = "You have no account in this tenant (you work here through support access); code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "You already verified this number yourself (code `auth.phone_already_verified`), or the account is a service account (code `auth.not_a_person`).", body = Problem),
        (status = 422, description = "The number is not a phone number, or the SMS provider refused it; `errors` names the field `phone`.", body = Problem),
        (status = 429, description = "Too many codes for this account, to this number (in this tenant or across the server), or from this tenant; code `auth.phone_code_throttled`. Wait the number of seconds in the `Retry-After` header.", body = Problem),
        (status = 503, description = "SMS cannot be sent for this tenant (no SMS provider installed; code `auth.sms_unavailable`), or the SMS provider failed (its own code): nothing was kept, try again later.", body = Problem),
    )
)]
async fn start_phone(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    ValidJson(input): ValidJson<PhoneRequest>,
) -> Result<Data<PhoneResponse>, Error> {
    require_session(&principal)?;
    let status = state.phones.start(&tenant, principal.user_id(), &input.phone, language).await?;
    Ok(Data { data: status.into() })
}

/// Confirm your phone number with the code sent by SMS.
///
/// Needs a session (not an API key or an app's token). The number waiting for the code becomes your verified number.
/// At most 10 tries per hour for an account.
#[endpoint(
    post,
    path = "/me/phone/confirm",
    signed_in,
    operation_id = "confirm_phone",
    request_body = PhoneCodeRequest,
    responses(
        (status = 200, description = "The number is verified.", body = Data<PhoneResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key; code `auth.session_required`.", body = Problem),
        (status = 409, description = "No number is waiting for a code; code `auth.phone_not_pending`. Add one with `PUT /api/v1/auth/me/phone`.", body = Problem),
        (status = 422, description = "The code is wrong or expired; `errors` names the field `code`.", body = Problem),
        (status = 429, description = "Too many wrong codes; code `auth.phone_confirm_throttled`. Wait the number of seconds in the `Retry-After` header.", body = Problem),
    )
)]
async fn confirm_phone(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<PhoneCodeRequest>,
) -> Result<Data<PhoneResponse>, Error> {
    require_session(&principal)?;
    let status = state
        .phones
        .confirm(&tenant, Actor::from(&principal), principal.user_id(), &input.code)
        .await?;
    Ok(Data { data: status.into() })
}

/// Remove your phone number.
///
/// Needs a session (not an API key or an app's token). Removes the verified number and any number waiting for its
/// code; no SMS goes to your account afterwards. Succeeds also when you have none.
#[endpoint(
    delete,
    path = "/me/phone",
    signed_in,
    operation_id = "remove_phone",
    responses(
        (status = 204, description = "You have no phone number now."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Called with an API key; code `auth.session_required`.", body = Problem),
    )
)]
async fn remove_phone(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoContent, Error> {
    require_session(&principal)?;
    let user_id = principal.user_id();
    state
        .phones
        .remove(&tenant, Actor::from(&principal), user_id, "user", Precondition::Missing)
        .await?;
    Ok(NoContent)
}

/// A user's phone number.
///
/// Requires `auth.users.read`. Without `auth.read_personal` the numbers are masked (`+84•••567`).
#[endpoint(
    get,
    path = "/users/{id}/phone",
    permission = "auth.users.read",
    operation_id = "get_user_phone",
    params(("id" = Uuid, Path, description = "Id of the user.")),
    responses(
        (status = 200, description = "The user's phone number; every field is `null` when they have none.", body = Data<PhoneResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.read` (code `permission_denied`), or your API key is bound to a unit and the account does not have all its roles there (code `org_out_of_scope`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
    )
)]
async fn get_user_phone(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<PhoneResponse>, Error> {
    Ok(Data { data: user_phone(&state, &tenant, &principal, id).await?.into() })
}

/// Set a user's verified phone number.
///
/// Requires `auth.users.manage`, and every permission the user has (you cannot act on someone with more power than
/// you). For a number you checked yourself (in person, by a call): it becomes the user's verified number at once,
/// with no code sent; a number waiting for a code is dropped. The user gets a security mail, and the
/// `auth.phone_verified` event says `after.by_administrator: true`. Setting the number the user already verified
/// themselves keeps it so (`verified_by: sms`) and records no event. An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    put,
    path = "/users/{id}/phone",
    permission = "auth.users.manage",
    operation_id = "set_user_phone",
    approval = "agent",
    params(
        ("id" = Uuid, Path, description = "Id of the user."),
        ("If-Match" = Option<String>, Header, description = "The `version` you read. When given, the change is made only if nobody changed the record since; otherwise `412`."),
        ("If-None-Match" = Option<String>, Header, description = "`*`: there was no record when you looked. When given, the record is created only if there is still none; otherwise `412`."),
    ),
    request_body = PhoneRequest,
    responses(
        (status = 200, description = "The user's verified number.", body = Data<PhoneResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), or the user has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "The user is a service account; code `auth.not_a_person`. Or your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 422, description = "The number is not a phone number; `errors` names the field `phone`.", body = Problem),
        (status = 412, description = "`If-Match` or `If-None-Match` does not hold: the record changed, was created or was removed since you read it. Read it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn set_user_phone(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    seen: Precondition,
    ValidJson(input): ValidJson<PhoneRequest>,
) -> Result<Data<PhoneResponse>, Error> {
    let status = set_for_user(&state, &tenant, &principal, id, &input.phone, seen).await?;
    Ok(Data { data: status.into() })
}

/// Remove a user's phone number.
///
/// Requires `auth.users.manage`, and every permission the user has. Removes the verified number and any number
/// waiting for its code. Succeeds also when the user has none. An AI agent's call waits for a person's approval (202,
/// see `x-approval`).
#[endpoint(
    delete,
    path = "/users/{id}/phone",
    permission = "auth.users.manage",
    operation_id = "remove_user_phone",
    approval = "agent",
    params(
        ("id" = Uuid, Path, description = "Id of the user."),
        ("If-Match" = Option<String>, Header, description = "The `version` you read. When given, the number is removed only if nobody changed the record since; otherwise `412`."),
    ),
    responses(
        (status = 204, description = "The user has no phone number now."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `auth.users.manage` (code `permission_denied`), or the user has permissions you lack (code `auth.target_has_more_permissions`).", body = Problem),
        (status = 404, description = "No user has this id; code `auth.user_not_found`.", body = Problem),
        (status = 409, description = "Your own access was reduced while the command ran, so nothing changed: send it again (code `auth.access_changed`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Read it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn remove_user_phone(
    State(state): State<Arc<HttpState>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    remove_for_user(&state, &tenant, &principal, id, if_match.into()).await?;
    Ok(NoContent)
}

// Thân dùng chung của REST và tool MCP: kiểm quyền rồi gọi service.

/// Số của người `id`, cho người có `auth.users.read`; che khi thiếu `auth.read_personal` (như email ở `GET /users/{id}`): người đổi
/// hay gỡ số vẫn đọc được phiên bản để gửi lại.
pub(crate) async fn user_phone(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<PhoneStatus, Error> {
    principal.require(&USERS_READ)?;
    state.roles.require_visible(tenant, principal, &USERS_READ, id).await?;
    let personal = principal.user_id() == id || crate::http::users::sees_personal(principal)?;
    // Như `GET /users/{id}`: chỉ nhân sự; tài khoản người dùng cuối thuộc quyền `auth.end_users.*`.
    state
        .users
        .get(tenant, id)
        .await?
        .filter(|user| user.realm == autoxide_kernel::access::Realm::Staff)
        .ok_or_else(|| crate::user::user_not_found(id))?;
    let mut status = state.phones.status(tenant, id).await?;
    if !personal {
        let masked = |number: Option<String>| number.map(|number| mask_phone(&number));
        status.number = masked(status.number);
        status.pending_number = masked(status.pending_number);
    }
    Ok(status)
}

/// Quyền đổi số của người `id`: `auth.users.manage`, người dùng có thật, người gọi có mọi permission của họ.
async fn may_manage(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
) -> Result<(), Error> {
    principal.require(&USERS_MANAGE)?;
    // `require_covers` đọc bản vừa commit và trả `auth.user_not_found` khi `id` không phải nhân sự của khách.
    state.roles.require_covers(tenant, principal, id).await
}

pub(crate) async fn set_for_user(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    phone: &str,
    seen: Precondition,
) -> Result<PhoneStatus, Error> {
    may_manage(state, tenant, principal, id).await?;
    state.phones.set_verified(tenant, state.roles.by(principal), id, phone, seen).await
}

pub(crate) async fn remove_for_user(
    state: &HttpState,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    seen: Precondition,
) -> Result<(), Error> {
    may_manage(state, tenant, principal, id).await?;
    state.phones.remove(tenant, state.roles.by(principal), id, "administrator", seen).await
}
