//! Tài khoản tự đăng ký mà người đăng ký chưa chứng minh giữ hộp thư (bảng `auth_pending_registration`): đánh dấu
//! lúc đăng ký, bỏ khi email được xác minh; tới lúc đó tài khoản không thêm được cửa vào bền. Và lần đầu có người chứng minh
//! giữ hộp thư của một tài khoản bất kỳ chưa xác minh email: người đó nhận tài khoản ([`claim_unverified_in`]).

use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::user::UserService;

/// Tài khoản tự đăng ký mà người đăng ký chưa chứng minh giữ hộp thư (`auth_pending_registration`): còn dòng này thì
/// email chưa được chủ hộp thư xác nhận cho chính người đặt mật khẩu. Xoá khi email được xác minh (hay tài khoản bị xoá).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_pending_registration", scope = tenant)]
pub(crate) struct PendingRegistrationRow {
    #[record(primary_key)]
    pub user_id: Uuid,
    pub tenant_id: autoxide_kernel::db::TenantKey,
    pub created_at: Timestamp,
}

/// Ghi dấu "tự đăng ký, chưa xác minh" cho `user_id` trong `transaction` (cùng transaction tạo tài khoản).
pub(crate) async fn mark_pending_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<(), Error> {
    let row = PendingRegistrationRow {
        user_id,
        tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
        created_at: Timestamp::now(),
    };
    transaction.insert(row).exec().await?;
    Ok(())
}

/// `user_id` là tài khoản tự đăng ký mà email CHƯA được xác minh. Đọc qua `handle`: trong transaction ghi (dưới khoá
/// dòng — lần kiểm quyết định) hay `read_latest()` (lần kiểm sớm, trước khi tiêu reauth token / nghi thức passkey).
pub(crate) async fn is_pending_in<H: Handle<Access = InTenant>>(
    handle: &H,
    user_id: Uuid,
) -> Result<bool, Error> {
    use crate::user::entity::UserRow;
    let marked = handle
        .find::<PendingRegistrationRow>()
        .filter(PendingRegistrationRow::USER_ID.eq(user_id))
        .exists()
        .await?;
    if !marked {
        return Ok(false);
    }
    let unverified = handle
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .filter(UserRow::EMAIL_VERIFIED_AT.is_null())
        .exists()
        .await?;
    Ok(unverified)
}

/// Lần kiểm sớm trước bước xác nhận lại (mật khẩu, reauth token, passkey) của một lệnh thêm cửa vào bền: tài khoản
/// đang chờ xác minh thì từ chối ngay, không tiêu token / mở nghi thức vô ích. Đọc `read_latest()`; lần kiểm quyết
/// định của từng đường vẫn ở dưới khoá dòng người dùng.
pub(crate) async fn refuse_pending(tenant: &TenantContext, user_id: Uuid) -> Result<(), Error> {
    if is_pending_in(&tenant.db().read_latest(), user_id).await? {
        return Err(verify_email_first());
    }
    Ok(())
}

/// Bỏ dấu "tự đăng ký, chưa xác minh" của `user_id` (email vừa được xác minh).
pub(crate) async fn clear_pending_in(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction
        .delete::<PendingRegistrationRow>()
        .filter(PendingRegistrationRow::USER_ID.eq(user_id))
        .exec()
        .await?;
    Ok(())
}

/// Kết quả của [`claim_unverified_in`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Claim {
    /// Không đổi gì: email đã xác minh, hay không có tài khoản.
    Unchanged,
    /// Người giữ hộp thư nhận tài khoản: email đã xác minh, mọi cửa vào cũ bị gỡ.
    Claimed,
    /// Không đổi gì: passkey là yếu tố thứ hai duy nhất của role đòi MFA (`role::passkey_required_on`).
    PasskeyOnly,
}

/// Người vừa chứng minh giữ hộp thư (link xác minh mở mà không đăng nhập, link đăng nhập; với tài khoản tự đăng ký còn mail đặt lại mật khẩu) của tài
/// khoản `user_id` mà email CHƯA ai xác minh: nhận tài khoản trong `transaction` (dòng người dùng đã khoá) — gỡ mọi cửa vào
/// đặt trước đó (mật khẩu, phiên, passkey, API key, liên kết ngoài, token đang chờ), đánh dấu email đã xác minh, bỏ dấu chờ.
///
/// Cho MỌI tài khoản, không chỉ tài khoản tự đăng ký: người tạo tài khoản bằng email của người khác (quản trị viên; bản 0.9
/// gộp khách khác vào) biết mật khẩu mà chủ hộp thư không đặt, và từ khi email được xác minh thì nhà cung cấp đăng nhập tự liên
/// kết chủ hộp thư vào tài khoản đó.
///
/// Yếu tố thứ hai của tài khoản tự đăng ký do người đăng ký đặt: gỡ hết. Của tài khoản khác thì có thể là của chủ thật, mà
/// giữ hộp thư không đủ để vượt nó: TOTP được giữ (không mở được phiên nào một mình), còn passkey mở được phiên nên khi
/// không gỡ được thì không nhận ([`Claim::PasskeyOnly`]).
///
/// `read_only`: lỗi khi khách không ghi được, trả thay cho lần ghi.
pub(crate) async fn claim_unverified_in(
    users: &UserService,
    tenant: &TenantContext,
    transaction: &TenantTx,
    user_id: Uuid,
    read_only: Option<Error>,
) -> Result<Claim, Error> {
    use crate::user::entity::UserRow;
    let unverified = transaction
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .filter(UserRow::EMAIL_VERIFIED_AT.is_null())
        .exists()
        .await?;
    if !unverified {
        return Ok(Claim::Unchanged);
    }
    let self_registered = is_pending_in(transaction, user_id).await?;
    let keep_totp = !self_registered && crate::mfa::totp_enabled_in(transaction, user_id).await?;
    if !self_registered {
        let all_staff = users.mfa_policy().all_staff(tenant).await?;
        if crate::role::passkey_required_on(transaction, user_id, all_staff).await? {
            tracing::info!(%user_id, "unverified account kept: its passkey is a required second factor");
            return Ok(Claim::PasskeyOnly);
        }
    }
    if let Some(error) = read_only {
        return Err(error);
    }
    let actor = Actor::user(user_id);
    users.lock_out_keeping_in(tenant, transaction, actor, user_id, keep_totp).await?;
    let now = Timestamp::now();
    transaction
        .update::<UserRow>()
        .set(UserRow::EMAIL_VERIFIED_AT, Some(now))
        .set(UserRow::UPDATED_AT, now)
        .filter(UserRow::ID.eq(user_id))
        .exec()
        .await?;
    clear_pending_in(transaction, user_id).await?;
    tracing::info!(%user_id, self_registered, "unverified account claimed by its email owner");
    Ok(Claim::Claimed)
}

/// Lỗi khi tài khoản tự đăng ký chưa xác minh email xin thêm một cửa vào bền (TOTP, passkey, API key, liên kết đăng
/// nhập ngoài).
pub(crate) fn verify_email_first() -> Error {
    Error::forbidden(
        "auth.email_verification_required",
        "Confirm your email address first (the link in the verification mail; ask for a new one with \
         `POST /api/v1/auth/me/email/verification`), then try again.",
    )
}
