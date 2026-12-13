//! Tài khoản tự đăng ký mà người đăng ký chưa chứng minh giữ hộp thư (bảng `auth_pending_registration`): đánh dấu
//! lúc đăng ký, bỏ khi email được xác minh; tới lúc đó tài khoản không thêm được cửa vào bền, và người chứng minh giữ
//! hộp thư (xác minh không kèm phiên, link đăng nhập, đặt lại mật khẩu) nhận tài khoản.

use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::user::UserService;

fn now() -> Timestamp {
    Timestamp::now()
}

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
        created_at: now(),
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

/// Người vừa chứng minh giữ hộp thư (link đăng nhập, mail đặt lại mật khẩu) với tài khoản tự đăng ký chưa xác minh
/// `user_id`: nhận tài khoản trong `transaction` (dòng người dùng đã khoá) — gỡ MỌI cửa vào người đăng ký đặt (mật khẩu,
/// phiên, TOTP, passkey, API key, liên kết ngoài, token đang chờ), đánh dấu email đã xác minh, bỏ dấu chờ. `false`:
/// không phải tài khoản như vậy, không đổi gì.
pub(crate) async fn claim_pending_in(
    users: &UserService,
    tenant: &TenantContext,
    transaction: &TenantTx,
    user_id: Uuid,
) -> Result<bool, Error> {
    use crate::user::entity::UserRow;
    if !is_pending_in(transaction, user_id).await? {
        return Ok(false);
    }
    users.lock_out_in(tenant, transaction, Actor::user(user_id), user_id).await?;
    let now = now();
    transaction
        .update::<UserRow>()
        .set(UserRow::EMAIL_VERIFIED_AT, Some(now))
        .set(UserRow::UPDATED_AT, now)
        .filter(UserRow::ID.eq(user_id))
        .exec()
        .await?;
    clear_pending_in(transaction, user_id).await?;
    tracing::info!(%user_id, "self-registered account claimed by its email owner");
    Ok(true)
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
