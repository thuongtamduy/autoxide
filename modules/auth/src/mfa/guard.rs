//! Trần cứng số lần nhập sai lớp thứ hai, theo TÀI KHOẢN, lưu trên dòng `auth_totp` (bền qua thời gian, mọi máy
//! chủ dùng chung).
//!
//! Mọi đường kiểm mã của chính tài khoản — bước hai của đăng nhập, xác nhận lại (`/me/reauth`, tạo API key…), tắt
//! TOTP, sinh lại recovery code — đi qua CÙNG một bộ đếm: mở lượt đăng nhập mới hay xen kẽ các đường không mở thêm
//! lượt đoán. Sai [`FREE_ATTEMPTS`] lần liên tiếp thì ngừng kiểm mã của tài khoản trong [`LOCK_BASE`], mỗi lần sai
//! sau đó gấp đôi thời gian, tối đa [`LOCK_MAX`]; một lần đúng thì về 0. Quản trị viên xoá MFA (`MfaService::reset`)
//! thì dòng và bộ đếm mất theo — đường khôi phục cho chủ tài khoản bị khoá. Đang khoá vẫn nhận recovery code (ở đường
//! cho phép nó): mỗi mã 80 bit ngẫu nhiên nên trần lần sai không cần cho nó, và người chỉ biết mật khẩu không khoá
//! được chủ tài khoản khỏi chính tài khoản đó.
//!
//! Đếm TRƯỚC khi kiểm ([`claim`]): lượt được đếm như một lần sai, đúng thì xoá ([`settle`]). Đọc rồi ghi dưới khoá
//! dòng (`SELECT … FOR UPDATE` trên Postgres, SQLite ghi tuần tự sẵn), nên nhiều request cùng lúc không cùng lọt
//! quá ngưỡng.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::entity::TotpRow;
use crate::events;

/// Số lần sai liên tiếp được kiểm trước khi bắt đầu khoá.
pub(super) const FREE_ATTEMPTS: i32 = 5;
/// Lần khoá đầu; mỗi lần sai tiếp theo gấp đôi.
const LOCK_BASE: Duration = Duration::from_mins(5);
/// Lâu nhất một lần khoá: sau vài lần, còn khoảng một lần đoán mỗi ngày.
const LOCK_MAX: Duration = Duration::from_hours(24);

/// Lượt kiểm mã đã xin (và đã đếm như một lần sai).
pub(super) struct Claim {
    /// Dòng `auth_totp`.
    id: Uuid,
    /// Số lần sai liên tiếp tính cả lượt này.
    failures: i32,
    /// Lúc hết khoá, khi lượt này sai.
    locked_until: Option<Timestamp>,
}

/// Xin một lượt kiểm mã cho `user_id`: `None` khi chưa bật TOTP (không có gì để kiểm, không đếm); đang khoá thì
/// 429 `auth.mfa_locked`.
pub(super) async fn claim(tenant: &TenantContext, user_id: Uuid) -> Result<Option<Claim>, Error> {
    let now = Timestamp::now();
    let transaction = tenant.db().begin_write().await?;
    let row = transaction
        .find::<TotpRow>()
        .filter(TotpRow::USER_ID.eq(user_id))
        .for_update()
        .one()
        .await?;
    let Some(row) = row.filter(|row| row.confirmed_at.is_some()) else {
        transaction.rollback().await?;
        return Ok(None);
    };
    if let Some(until) = row.locked_until.filter(|until| *until > now) {
        transaction.rollback().await?;
        return Err(locked(until, now));
    }
    let failures = row.failed_attempts.saturating_add(1);
    // Lượt chạm ngưỡng khoá NGAY (trước khi biết đúng sai): request song song sau nó bị từ chối; đúng thì `settle`
    // gỡ khoá.
    let locked_until = (failures >= FREE_ATTEMPTS).then(|| now + lock_for(failures));
    transaction
        .update::<TotpRow>()
        .set(TotpRow::FAILED_ATTEMPTS, failures)
        .set(TotpRow::LOCKED_UNTIL, locked_until)
        .filter(TotpRow::ID.eq(row.id))
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(Some(Claim { id: row.id, failures, locked_until }))
}

/// Kết thúc lượt `claim`: đúng thì xoá bộ đếm; sai thì giữ (đã đếm), và lần sai dẫn tới khoá thì ghi event
/// [`events::MfaLocked`] để chủ tài khoản / quản trị viên được báo.
pub(super) async fn settle(
    tenant: &TenantContext,
    outbox: &Outbox,
    user_id: Uuid,
    claim: &Claim,
    valid: bool,
) -> Result<(), Error> {
    if valid {
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<TotpRow>()
            .set(TotpRow::FAILED_ATTEMPTS, 0)
            .set(TotpRow::LOCKED_UNTIL, None)
            .filter(TotpRow::ID.eq(claim.id))
            .exec()
            .await?;
        return transaction.commit().await;
    }
    // Mỗi lần khoá (bắt đầu hay dài thêm) một event: lượt đầu lỗi giữa chừng thì lần sau vẫn báo. Sau vài lần, tối đa
    // khoảng một event mỗi ngày.
    let Some(locked_until) = claim.locked_until else {
        return Ok(());
    };
    tracing::warn!(user_id = %user_id, failures = claim.failures, "second-factor checks paused");
    let event = events::MfaLocked {
        after: events::MfaLock { failed_attempts: claim.failures, locked_until },
    };
    let transaction = tenant.db().begin_write().await?;
    let subject = events::user_subject(user_id);
    outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
    transaction.commit().await
}

/// Xoá bộ đếm của `user_id` (recovery code đúng lúc đang khoá, xem `MfaService::check_second_factor`).
pub(super) async fn clear(tenant: &TenantContext, user_id: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<TotpRow>()
        .set(TotpRow::FAILED_ATTEMPTS, 0)
        .set(TotpRow::LOCKED_UNTIL, None)
        .filter(TotpRow::USER_ID.eq(user_id))
        .exec()
        .await?;
    transaction.commit().await
}

/// Thời gian khoá sau `failures` lần sai liên tiếp (≥ [`FREE_ATTEMPTS`]): gấp đôi mỗi lần, tối đa [`LOCK_MAX`].
fn lock_for(failures: i32) -> Duration {
    let doublings = u32::try_from(failures.saturating_sub(FREE_ATTEMPTS)).unwrap_or(0).min(16);
    let seconds = LOCK_BASE.as_secs().saturating_mul(1_i64 << doublings);
    Duration::from_secs(seconds.min(LOCK_MAX.as_secs()))
}

fn locked(until: Timestamp, now: Timestamp) -> Error {
    let seconds = until.since(now).as_secs().max(1);
    Error::too_many_requests(
        "auth.mfa_locked",
        "Too many wrong codes for this account. Wait {seconds} seconds, then try again, or ask an \
         administrator to reset two-step sign-in.",
    )
    .with_param("seconds", seconds)
    .with_retry_after(u64::try_from(seconds).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn khoa_gap_doi_moi_lan_toi_da_mot_ngay() {
        assert_eq!(lock_for(FREE_ATTEMPTS).as_secs(), 300);
        assert_eq!(lock_for(FREE_ATTEMPTS + 1).as_secs(), 600);
        assert_eq!(lock_for(FREE_ATTEMPTS + 3).as_secs(), 2400);
        assert_eq!(lock_for(FREE_ATTEMPTS + 9).as_secs(), 24 * 3600);
        assert_eq!(lock_for(i32::MAX).as_secs(), 24 * 3600);
    }
}
