//! Ai bị bắt MFA / passkey (cài đặt `auth.require_mfa`, role đòi MFA) và người đó đã có yếu tố thứ hai chưa.

use super::*;

/// Người dùng `user` bị `auth.require_mfa` (khách bật: `all_staff`) bắt MFA: tài khoản người, nhân sự.
pub(crate) fn staff_must_use_mfa(all_staff: bool, user: &User) -> bool {
    all_staff && !user.service_account && user.realm == autoxide_kernel::access::Realm::Staff
}

/// Role trong `ids` (của khách `tenant`) bắt buộc MFA mà người dùng `user_id` của khách đó
/// chưa bật MFA. Quyền dựng ở khách khác (uỷ quyền xuống khách con, quyền hỗ trợ) bỏ các role này
/// như [`principal_from_rows`] bỏ ở khách nhà — trước đây đi đường vòng qua khách khác thì vẫn dùng
/// được quyền của role đòi MFA (rà soát bảo mật 2026-11).
///
/// `all_staff`: khách `tenant` bắt mọi nhân sự bật MFA (`auth.require_mfa`) — mọi role trong `ids` tính như đòi MFA
/// khi `user_id` là nhân sự (tài khoản người).
pub(crate) async fn roles_blocked_by_mfa(
    tenant: &TenantContext,
    user_id: Uuid,
    ids: &[Uuid],
    all_staff: bool,
) -> Result<std::collections::HashSet<Uuid>, Error> {
    if ids.is_empty() {
        return Ok(std::collections::HashSet::new());
    }
    // Bản vừa commit (như `role_grants`): role vừa bật `requires_mfa` có hiệu lực ngay.
    let read = tenant.db().read_latest();
    let mut strict_roles = read.find::<RoleRow>().filter(RoleRow::ID.is_in(ids.iter().copied()));
    if !(all_staff && is_staff_person(&read, user_id).await?) {
        strict_roles = strict_roles.filter(RoleRow::REQUIRES_MFA.eq(true));
    }
    let strict: std::collections::HashSet<Uuid> =
        strict_roles.all().await?.into_iter().map(|row| row.id).collect();
    if strict.is_empty() || has_second_factor(&read, user_id).await? {
        return Ok(std::collections::HashSet::new());
    }
    Ok(strict)
}

/// Người dùng `user_id` là nhân sự, tài khoản người (đối tượng của `auth.require_mfa`).
pub(crate) async fn is_staff_person<H: Handle<Access = InTenant>>(
    read: &H,
    user_id: Uuid,
) -> Result<bool, Error> {
    read.find::<UserRow>().filter(UserRow::ID.eq(user_id)).filter(staff_person()).exists().await
}

/// Điều kiện trên dòng `auth_user`: nhân sự (giá trị `realm` khác `end_user` là nhân sự, như `realm_of`), tài khoản
/// người — người `auth.require_mfa` bắt bật MFA.
fn staff_person() -> Cond<UserRow> {
    Cond::all()
        .with(UserRow::REALM.ne("end_user".to_owned()))
        .with(UserRow::KIND.ne(crate::user::entity::SERVICE.to_owned()))
}

/// Người dùng `user_id` giữ role đòi MFA mà yếu tố thứ hai duy nhất là passkey (chưa bật
/// TOTP). Role đòi MFA được tính theo tài khoản *đã bật* yếu tố thứ hai; đăng nhập bằng mật khẩu chỉ hỏi
/// mã TOTP, nên tài khoản như vậy mở được phiên mang quyền của role chỉ bằng mật khẩu. Các cách đăng
/// nhập không qua yếu tố thứ hai từ chối tài khoản này (`auth.passkey_required`): chỉ passkey mở phiên
/// (phát hiện của đợt rà soát bảo mật 11/2026).
///
/// `all_staff`: khách bắt mọi nhân sự bật MFA (`MfaPolicy::all_staff`) — mọi role của nhân sự tính như đòi MFA.
pub(crate) async fn passkey_required(
    tenant: &TenantContext,
    user_id: Uuid,
    all_staff: bool,
) -> Result<bool, Error> {
    passkey_required_on(&tenant.db().read_latest(), user_id, all_staff).await
}

/// Như [`passkey_required`], đọc trên `read` (vd transaction ghi của bên gọi: đặt lại mật khẩu, khoá tài khoản).
pub(crate) async fn passkey_required_on<H: Handle<Access = InTenant>>(
    read: &H,
    user_id: Uuid,
    all_staff: bool,
) -> Result<bool, Error> {
    use crate::mfa::entity::TotpRow;
    use crate::passkey::entity::PasskeyRow;
    let holder = read
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .filter(holds_mfa_role(read, user_id, all_staff))
        .exists()
        .await?;
    if !holder {
        return Ok(false);
    }
    let totp = read
        .find::<TotpRow>()
        .filter(TotpRow::USER_ID.eq(user_id))
        .filter(TotpRow::CONFIRMED_AT.is_not_null())
        .exists()
        .await?;
    if totp {
        return Ok(false);
    }
    read.find::<PasskeyRow>().filter(PasskeyRow::USER_ID.eq(user_id)).exists().await
}

/// Lỗi khi đăng nhập không qua yếu tố thứ hai mà tài khoản phải dùng passkey ([`passkey_required`]).
pub(crate) fn passkey_required_error() -> Error {
    Error::forbidden(
        "auth.passkey_required",
        "This account must sign in with its passkey: one of its roles requires two-step sign-in, \
         and a passkey is its only second step.",
    )
}

/// Tài khoản `user_id` đã bật MFA: TOTP đã xác nhận, hay có ít nhất một passkey.
pub(crate) async fn has_second_factor<H: Handle<Access = InTenant>>(
    read: &H,
    user_id: Uuid,
) -> Result<bool, Error> {
    use crate::mfa::entity::TotpRow;
    use crate::passkey::entity::PasskeyRow;
    let totp = read
        .find::<TotpRow>()
        .filter(TotpRow::USER_ID.eq(user_id))
        .filter(TotpRow::CONFIRMED_AT.is_not_null())
        .exists()
        .await?;
    if totp {
        return Ok(true);
    }
    read.find::<PasskeyRow>().filter(PasskeyRow::USER_ID.eq(user_id)).exists().await
}

/// Điều kiện đặt trong câu đọc dòng `auth_user` của người dùng `user_id`: người đó giữ ít nhất một role bắt buộc MFA
/// ở khách của `handle` (dùng cho cờ `mfa_required` của `GET /me`, không tốn câu riêng). Subquery dựng từ `handle`:
/// chỉ dùng trong câu của chính handle đó, và câu đó phải lọc `UserRow::ID.eq(user_id)` — điều kiện chỉ đúng cho
/// dòng của `user_id`.
// Vì sao lọc `user_id` trong subquery: không lọc thì SQLite dựng danh sách MỌI membership của khách (`id IN (SELECT
// user_id FROM auth_user_role WHERE tenant_id = ? AND role_id IN (…))`) ở mỗi request — 100 000 membership tốn
// ~8 ms CPU. Lọc thêm `user_id` thì câu con chỉ đi index `(tenant_id, user_id, …)` qua vài dòng của người gọi;
// ngữ nghĩa không đổi vì dòng ngoài cũng là `user_id`.
///
/// `all_staff`: khách bắt mọi nhân sự bật MFA (`auth.require_mfa`) — nhân sự (tài khoản người) giữ role nào cũng tính.
pub(crate) fn holds_mfa_role<H: Handle<Access = InTenant>>(
    handle: &H,
    user_id: Uuid,
    all_staff: bool,
) -> Cond<UserRow> {
    let strict = handle.sub(RoleRow::ID).filter(RoleRow::REQUIRES_MFA.eq(true));
    let held = handle
        .sub(UserRoleRow::USER_ID)
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::ROLE_ID.in_sub(strict));
    let holds_strict = UserRow::ID.in_sub(held);
    if !all_staff {
        return holds_strict;
    }
    let any_role = handle.sub(UserRoleRow::USER_ID).filter(UserRoleRow::USER_ID.eq(user_id));
    Cond::any()
        .with(holds_strict)
        .with(Cond::all().with(UserRow::ID.in_sub(any_role)).with(staff_person()))
}

/// Điều kiện đặt trong câu đọc dòng `auth_user` của người dùng `user_id`: người đó đã bật MFA (TOTP đã xác nhận, hay
/// có passkey) — cùng nghĩa với [`has_second_factor`]. Như [`holds_mfa_role`], câu ngoài phải lọc
/// `UserRow::ID.eq(user_id)`.
pub(crate) fn has_second_factor_condition<H: Handle<Access = InTenant>>(
    handle: &H,
    user_id: Uuid,
) -> Cond<UserRow> {
    use crate::mfa::entity::TotpRow;
    use crate::passkey::entity::PasskeyRow;
    // Lọc `user_id` trong câu con vì cùng lý do với `holds_mfa_role`: không dựng danh sách của cả khách.
    let totp = handle
        .sub(TotpRow::USER_ID)
        .filter(TotpRow::USER_ID.eq(user_id))
        .filter(TotpRow::CONFIRMED_AT.is_not_null());
    let passkey = handle.sub(PasskeyRow::USER_ID).filter(PasskeyRow::USER_ID.eq(user_id));
    Cond::any().with(UserRow::ID.in_sub(totp)).with(UserRow::ID.in_sub(passkey))
}

/// Kích hoạt role `role` cần MFA với người dùng `user_id`: role đòi MFA, hay khách bắt mọi nhân sự bật MFA (`all_staff`)
/// mà người đó là nhân sự — cùng luật với [`roles_blocked_by_mfa`], đọc trên `read` (transaction của bên gọi).
pub(crate) async fn activation_needs_mfa<H: Handle<Access = InTenant>>(
    read: &H,
    role: &RoleRow,
    user_id: Uuid,
    all_staff: bool,
) -> Result<bool, Error> {
    Ok(role.requires_mfa || (all_staff && is_staff_person(read, user_id).await?))
}

/// Lỗi khi kích hoạt role cần MFA mà tài khoản chưa có yếu tố thứ hai nào.
pub(crate) fn role_requires_mfa() -> Error {
    Error::forbidden(
        "auth.role_requires_mfa",
        "This role requires two-step sign-in and your account has none: turn it on with \
         `POST /api/v1/auth/me/mfa/totp` or add a passkey with `POST /api/v1/auth/me/passkeys/registration`, \
         then activate the role again.",
    )
}
