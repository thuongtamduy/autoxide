//! Cài đặt theo cây tổ chức do `auth` khai: đọc ở nút gốc của khách qua
//! `OrgDirectory::setting` của module `organizations`.

use autoxide_kernel::unstable::tenancy::OrgSetting;
use serde_json::Value;

/// Khách cho người dùng cuối tự tạo tài khoản (`POST /registrations` với `realm: end_user`).
pub(crate) const END_USER_REGISTRATION: OrgSetting = OrgSetting::new(
    "auth.end_user_registration",
    "Whether end users can create their own accounts on this tenant \
     (`POST /api/v1/auth/registrations` with `realm: end_user`). Read at the root unit.",
)
.with_default("true")
.with_schema(r#"{"type":"boolean"}"#)
.checked(boolean);

/// Khách cho người lạ tự tạo tài khoản nhân sự (`POST /registrations` với `realm: staff`, đăng nhập OIDC lần đầu); chưa
/// đặt thì theo biến chung `AUTOXIDE_AUTH_SELF_REGISTRATION` (mục 2 của đợt cấu hình theo khách).
pub(crate) const STAFF_REGISTRATION: OrgSetting = OrgSetting::new(
    "auth.staff_registration",
    "Whether anyone may create their own staff account in this tenant (`POST \
     /api/v1/auth/registrations` with `realm: staff`, or a first sign-in with a sign-in provider that \
     allows sign-up). New accounts get no role. Unset: the server's \
     AUTOXIDE_AUTH_SELF_REGISTRATION. Read at the root unit.",
)
.with_schema(r#"{"type":"boolean"}"#)
.checked(boolean);

/// Chính sách đăng nhập theo khách (mục 10 của đợt cấu hình theo khách): chỉ siết
/// hơn cấu hình của máy chủ, không nới.
pub(crate) const PASSWORD_MIN_LENGTH: OrgSetting = OrgSetting::new(
    "auth.password_min_length",
    "Shortest password this tenant accepts, 15 to 128 characters, when a password is set or \
     changed (existing passwords keep working). It can only raise the server's minimum of 15. \
     Read at the root unit.",
)
.with_schema(r#"{"type":"integer"}"#)
.checked(password_length);

/// Hạn không hoạt động của phiên ở khách, theo phút (NIST SP 800-63B-4 §2.2.3: ~60 phút cho AAL2). Trước là
/// `auth.session_days` (theo ngày): giá trị khách đã lưu được chuyển sang (× 1440), không bao giờ âm thầm về mặc định.
pub(crate) const SESSION_IDLE_MINUTES: OrgSetting = OrgSetting::new(
    "auth.session_idle_minutes",
    "How long a sign-in session in this tenant may stay unused, in minutes (5 to 525600): the \
     lifetime of each refresh token, counted again at every refresh. 60 follows NIST SP 800-63B-4 \
     at AAL2. It can only shorten the server's AUTOXIDE_AUTH_SESSION_IDLE_MINUTES, never lengthen \
     it; sessions already open keep their current token until it is refreshed. Read at the root \
     unit.",
)
.with_schema(r#"{"type":"integer"}"#)
.checked(idle_minutes)
.renamed_from("auth.session_days", days_to_minutes);

/// Hạn tuyệt đối của phiên đăng nhập ở khách, tính từ lần đăng nhập mở phiên.
pub(crate) const SESSION_MAX_DAYS: OrgSetting = OrgSetting::new(
    "auth.session_max_days",
    "Longest a sign-in session lasts in this tenant, in days (1 to 365), counted from the sign-in \
     that started it, however often it is refreshed. It can only shorten the server's \
     AUTOXIDE_AUTH_SESSION_MAX_DAYS, never lengthen it; open sessions follow it at their next \
     refresh. Read at the root unit.",
)
.with_schema(r#"{"type":"integer"}"#)
.checked(session_days);

/// Khách chỉ cho nhân sự đăng nhập qua nhà cung cấp danh tính (OIDC); tài khoản khẩn cấp được miễn.
pub(crate) const SSO_ONLY: OrgSetting = OrgSetting::new(
    "auth.sso_only",
    "Staff of this tenant sign in only through one of its sign-in providers (OpenID Connect): \
     password, sign-in links by email and passkeys open no session (403 `auth.sso_required`), and \
     no password-reset or sign-in-link mail is sent. Emergency (break-glass) accounts keep every \
     way in, so mark one before turning this on. End users are not affected. Changing it needs a \
     recent sign-in. Read at the root unit.",
)
.with_default("false")
.with_schema(r#"{"type":"boolean"}"#)
.checked(boolean)
.needs_step_up();

/// Tên hiện cạnh tài khoản trong app xác thực của khách.
pub(crate) const TOTP_ISSUER: OrgSetting = OrgSetting::new(
    "auth.totp_issuer",
    "Name shown next to the account in authenticator apps when someone in this tenant turns on \
     two-step sign-in (1 to 100 characters, no `:`), instead of the server's \
     AUTOXIDE_AUTH_TOTP_ISSUER. Apps that already hold the account keep the old name. Read at \
     the root unit.",
)
.with_schema(r#"{"type":"string"}"#)
.checked(totp_issuer);

pub(crate) fn all() -> Vec<OrgSetting> {
    vec![
        END_USER_REGISTRATION,
        STAFF_REGISTRATION,
        PASSWORD_MIN_LENGTH,
        SESSION_IDLE_MINUTES,
        SESSION_MAX_DAYS,
        SSO_ONLY,
        TOTP_ISSUER,
    ]
}

fn password_length(value: &Value) -> Result<Value, String> {
    // Cùng khoảng với luật của server: một giá trị dưới mức tối thiểu không có tác dụng gì nên báo sai.
    const MIN: u64 = crate::password::MIN_LENGTH as u64;
    const MAX: u64 = crate::password::MAX_LENGTH as u64;
    value
        .as_u64()
        .filter(|length| (MIN..=MAX).contains(length))
        .map(Value::from)
        .ok_or_else(|| format!("must be a whole number from {MIN} to {MAX}"))
}

fn idle_minutes(value: &Value) -> Result<Value, String> {
    value
        .as_u64()
        .filter(|minutes| (5..=525_600).contains(minutes))
        .map(Value::from)
        .ok_or_else(|| "must be a whole number from 5 to 525600".to_owned())
}

/// Giá trị cũ của `auth.session_days` (ngày) thành phút.
fn days_to_minutes(days: &Value) -> Option<Value> {
    Some(Value::from(days.as_u64()?.checked_mul(1440)?))
}

fn session_days(value: &Value) -> Result<Value, String> {
    value
        .as_u64()
        .filter(|days| (1..=365).contains(days))
        .map(Value::from)
        .ok_or_else(|| "must be a whole number from 1 to 365".to_owned())
}

fn totp_issuer(value: &Value) -> Result<Value, String> {
    let name = value.as_str().map(str::trim).unwrap_or_default();
    if name.is_empty() || name.chars().count() > 100 || name.contains(':') {
        return Err("must be 1 to 100 characters, without `:`".to_owned());
    }
    Ok(Value::from(name))
}

/// Giá trị cài đặt `setting` ở nút gốc của khách (`None`: chưa đặt, hay app không có `organizations`).
pub(crate) async fn value(
    orgs: Option<&std::sync::Arc<dyn autoxide_organizations::api::OrgDirectory>>,
    tenant: &autoxide_kernel::tenancy::TenantContext,
    setting: &OrgSetting,
) -> Result<Option<Value>, autoxide_kernel::error::Error> {
    let Some(orgs) = orgs else { return Ok(None) };
    let root = autoxide_kernel::tenancy::root_of(tenant.id());
    let found = orgs.setting(tenant, root, setting.key()).await?;
    if let Some(value) = found.and_then(|found| found.value) {
        return Ok(Some(value));
    }
    // Cài đặt đổi tên (`OrgSetting::renamed_from`): khoá mới trống thì đọc giá trị còn lưu ở khoá cũ, đã chuyển — giới hạn
    // khách đã đặt (hạn phiên) không bao giờ âm thầm về mặc định lỏng hơn, kể cả trước khi kho cài đặt
    // (`organizations`) chuyển dòng sang khoá mới. Chuyển xong thì khoá cũ trống và nhánh này không còn tác dụng.
    let Some(old) = setting.old_key() else { return Ok(None) };
    let stored = orgs.setting(tenant, root, old).await?.and_then(|found| found.value);
    Ok(stored.and_then(|value| setting.convert_old(&value)))
}

fn boolean(value: &Value) -> Result<Value, String> {
    value.as_bool().map(Value::from).ok_or_else(|| "must be `true` or `false`".to_owned())
}

/// Giá trị bật / tắt của cài đặt `key` ở nút gốc của khách: không có `organizations` (test riêng
/// của module) hay chưa đặt thì mặc định của cài đặt.
pub(crate) async fn enabled(
    orgs: Option<&std::sync::Arc<dyn autoxide_organizations::api::OrgDirectory>>,
    tenant: &autoxide_kernel::tenancy::TenantContext,
    setting: &OrgSetting,
) -> Result<bool, autoxide_kernel::error::Error> {
    let default = setting.default_value().and_then(|value| value.as_bool()).unwrap_or(true);
    enabled_or(orgs, tenant, setting, default).await
}

/// Như [`enabled`], chưa đặt thì `default` (cài đặt không có mặc định riêng, theo biến chung của máy chủ).
pub(crate) async fn enabled_or(
    orgs: Option<&std::sync::Arc<dyn autoxide_organizations::api::OrgDirectory>>,
    tenant: &autoxide_kernel::tenancy::TenantContext,
    setting: &OrgSetting,
    default: bool,
) -> Result<bool, autoxide_kernel::error::Error> {
    let Some(orgs) = orgs else { return Ok(default) };
    let root = autoxide_kernel::tenancy::root_of(tenant.id());
    let found = orgs.setting(tenant, root, setting.key()).await?;
    Ok(found.and_then(|found| found.value).and_then(|value| value.as_bool()).unwrap_or(default))
}

/// Cài đặt theo khách của kernel (`TenantSettings`) do `auth` khai — khác các `OrgSetting` ở trên (đọc ở nút gốc qua
/// `organizations`).
pub(crate) fn tenant_settings() -> Vec<autoxide_kernel::tenancy::TenantSetting> {
    let mut settings = vec![
        crate::api_key::REQUIRE_APPROVAL,
        crate::step_up::STEP_UP,
        crate::step_up::STEP_UP_PERMISSIONS,
        crate::mfa::REQUIRE_MFA,
        crate::passkey::TENANT_RP_ID,
    ];
    settings.extend(crate::links::ALL);
    settings
}
