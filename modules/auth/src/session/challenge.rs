//! Lượt đăng nhập chờ lớp thứ hai (MFA): đã đúng mật khẩu, chưa nhập mã.
//!
//! Client nhận một `mfa_token` ngẫu nhiên (database giữ bản băm), sống
//! [`CHALLENGE_TTL_SECONDS`], dùng một lần, cho sai tối đa [`MAX_ATTEMPTS`] lần.

use autoxide_kernel::db::{Expr, Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::token;

pub(crate) const CHALLENGE_TTL_SECONDS: i64 = 300;
/// Số lần nhập sai cho một lượt; hết thì phải nhập lại mật khẩu.
const MAX_ATTEMPTS: i32 = 5;

/// Entity của bảng `auth_mfa_challenge` (SeaORM).
/// Một lượt chờ mã (`auth_mfa_challenge`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_mfa_challenge", scope = tenant)]
pub(crate) struct ChallengeRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub token_hash: String,
    pub attempts: i32,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
}

/// Mở một lượt cho `user_id`; trả về `mfa_token` (chỉ lần này).
pub(crate) async fn open(
    tenant: &TenantContext,
    user_id: Uuid,
    now: Timestamp,
) -> Result<String, Error> {
    let transaction = tenant.db().begin_write().await?;
    let mfa_token = open_in(&transaction, tenant, user_id, now).await?;
    transaction.commit().await?;
    Ok(mfa_token)
}

/// Như [`open`], trong `transaction` của bên gọi (đã kiểm điều vừa chứng minh dưới khoá dòng người dùng).
pub(crate) async fn open_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
    now: Timestamp,
) -> Result<String, Error> {
    let mfa_token = token::random_token(32)?;
    transaction
        .insert(ChallengeRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id,
            token_hash: token::sha256(&mfa_token),
            attempts: 0,
            expires_at: now + Duration::from_secs(CHALLENGE_TTL_SECONDS),
            created_at: now,
        })
        .exec()
        .await?;
    Ok(mfa_token)
}

/// Xin một lượt nhập mã của `mfa_token`, TRƯỚC khi kiểm mã: (ID lượt, người dùng). Câu
/// `UPDATE` có điều kiện đếm lượt này; hết lượt hay hết hạn thì từ chối — nhiều request
/// cùng lúc không vượt được [`MAX_ATTEMPTS`] lần đoán.
pub(crate) async fn claim_attempt(
    tenant: &TenantContext,
    mfa_token: &str,
    now: Timestamp,
) -> Result<(Uuid, Uuid), Error> {
    let transaction = tenant.db().begin_write().await?;
    let row = transaction
        .find::<ChallengeRow>()
        .filter(ChallengeRow::TOKEN_HASH.eq(token::sha256(mfa_token)))
        .one()
        .await?
        .ok_or_else(invalid_mfa_token)?;
    let claimed = transaction
        .update::<ChallengeRow>()
        .set_expr(ChallengeRow::ATTEMPTS, ChallengeRow::ATTEMPTS.expr() + Expr::value(1))
        .filter(ChallengeRow::ID.eq(row.id))
        .filter(ChallengeRow::ATTEMPTS.lt(MAX_ATTEMPTS))
        .filter(ChallengeRow::EXPIRES_AT.gt(now))
        .exec()
        .await?;
    transaction.commit().await?;
    if claimed == 0 {
        return Err(invalid_mfa_token());
    }
    Ok((row.id, row.user_id))
}

/// Dùng hết lượt (đã nhập đúng). `false` nếu request khác vừa dùng nó: mỗi lượt cấp
/// token đúng một lần.
pub(crate) async fn consume(transaction: &TenantTx, id: Uuid) -> Result<bool, Error> {
    let deleted =
        transaction.delete::<ChallengeRow>().filter(ChallengeRow::ID.eq(id)).exec().await?;
    Ok(deleted == 1)
}

/// Xoá mọi lượt chờ của `user_id`.
pub(crate) async fn drop_for_user(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction.delete::<ChallengeRow>().filter(ChallengeRow::USER_ID.eq(user_id)).exec().await?;
    Ok(())
}

pub(crate) fn invalid_mfa_token() -> Error {
    Error::unauthenticated(
        "auth.invalid_mfa_token",
        "This sign-in attempt is unknown, expired or used up. Sign in again with your email and password.",
    )
}
