//! Điều đã chứng minh người dùng khi cấp phiên ([`Proof`]) và các lần khoá dòng người dùng trước khi cấp quyền mới: kiểm
//! lại TRONG transaction cấp, dưới khoá dòng người dùng, nên lần đổi mật khẩu / khoá tài khoản / gỡ liên kết chen giữa
//! lúc kiểm và lúc cấp làm lần cấp thất bại thay vì để lại quyền sống sót.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use uuid::Uuid;

use super::RefreshTokenRow;

/// Khoá dòng người dùng `user_id` tới hết transaction (`for_update`): refresh, thu hồi phiên, khoá tài khoản
/// hay đổi mật khẩu của cùng người dùng nối đuôi nhau thay vì chen nhau — Postgres bằng `FOR UPDATE`, SQLite
/// vốn chỉ có một bên ghi. `true` nếu có dòng (và, với `only_active`, tài khoản chưa bị khoá).
async fn lock_user_row(
    transaction: &TenantTx,
    user_id: Uuid,
    only_active: bool,
) -> Result<bool, Error> {
    use crate::user::entity::UserRow;
    let mut find = transaction.find::<UserRow>().filter(UserRow::ID.eq(user_id));
    if only_active {
        find = find.filter(UserRow::DISABLED_AT.is_null());
    }
    Ok(find.for_update().one().await?.is_some())
}

/// Điều chứng minh người dùng khi mở phiên (xem `SessionService::start_session`).
pub(super) enum Proof {
    /// Mật khẩu vừa kiểm khớp hash này.
    Password(String),
    /// Mật khẩu đúng và mã MFA đúng: lượt chờ `id` (dùng hết ngay trong transaction).
    Challenge(Uuid),
    /// Passkey `id` vừa xác minh.
    Passkey(Uuid),
    /// Người dùng vừa chứng minh xong ở bước trước trong cùng request (vd vừa đổi mật khẩu).
    Active,
    /// Người dùng vừa chứng minh ở một transaction trước (vd tiêu link đăng nhập), lúc đó mật khẩu là hash này (`None`:
    /// không có mật khẩu): chỉ cấp khi tài khoản còn hoạt động và mật khẩu chưa đổi.
    Unchanged(Option<String>),
    /// Nhà cung cấp đăng nhập ngoài vừa xác nhận danh tính (nơi phát, `subject`) đã liên kết với người dùng: chỉ cấp khi tài
    /// khoản còn hoạt động, liên kết đó còn (đặt lại mật khẩu gỡ mọi liên kết) và nhà cung cấp vẫn là nơi phát đó.
    Identity(crate::oidc::source::Source, String),
}

impl Proof {
    /// Điều đã chứng minh còn đúng trong `transaction`: khoá dòng người dùng TRƯỚC dòng con (lượt chờ mã, passkey, liên
    /// kết), cùng thứ tự với khoá tài khoản / đổi mật khẩu — khoá ngược thì hai bên chờ nhau (deadlock) trên Postgres.
    /// Lượt chờ mã được dùng hết ngay ở đây.
    pub(super) async fn holds(&self, transaction: &TenantTx, user_id: Uuid) -> Result<bool, Error> {
        Ok(match self {
            Proof::Password(hash) => lock_grant(transaction, user_id, Some(hash)).await?,
            Proof::Active => lock_grant(transaction, user_id, None).await?,
            Proof::Unchanged(hash) => lock_unchanged(transaction, user_id, hash.as_deref()).await?,
            Proof::Challenge(id) => {
                let granted = lock_grant(transaction, user_id, None).await?;
                super::challenge::consume(transaction, *id).await? && granted
            }
            Proof::Passkey(id) => {
                lock_grant(transaction, user_id, None).await?
                    && crate::passkey::still_registered_in(transaction, *id, user_id).await?
            }
            Proof::Identity(source, subject) => {
                lock_grant(transaction, user_id, None).await?
                    && crate::oidc::identity::linked_in(transaction, user_id, source, subject)
                        .await?
            }
        })
    }

    /// Lỗi trả khi [`holds`](Self::holds) là `false`.
    pub(super) fn refused(&self) -> Error {
        match self {
            Proof::Challenge(_) => super::challenge::invalid_mfa_token(),
            Proof::Password(_) | Proof::Unchanged(_) | Proof::Identity(..) => {
                crate::user::invalid_credentials()
            }
            Proof::Active | Proof::Passkey(_) => crate::user::user_disabled(),
        }
    }
}

/// Khoá dòng người dùng `user_id` trong `connection` trước khi cấp quyền mới (phiên, API key):
/// `true` nếu tài khoản còn hoạt động và — khi có `password_hash` — mật khẩu vẫn là mật khẩu
/// vừa kiểm. Khoá dòng có điều kiện (`rows::lock_one`): chạy như nhau trên SQLite và Postgres,
/// và chờ transaction đang đổi mật khẩu / khoá tài khoản xong rồi mới xét.
pub(crate) async fn lock_grant(
    transaction: &TenantTx,
    user_id: Uuid,
    password_hash: Option<&str>,
) -> Result<bool, Error> {
    use crate::user::entity::UserRow;
    let mut find = transaction
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .filter(UserRow::DISABLED_AT.is_null());
    if let Some(hash) = password_hash {
        find = find.filter(UserRow::PASSWORD_HASH.eq(Some(hash.to_owned())));
    }
    Ok(find.for_update().one().await?.is_some())
}

/// Như [`lock_grant`], đòi mật khẩu của tài khoản đúng là `password_hash` — kể cả "không có mật khẩu" (`None`): việc chứng
/// minh ở transaction trước (link đăng nhập) chỉ còn giá trị khi không lần đổi / đặt lại mật khẩu nào chen vào.
async fn lock_unchanged(
    transaction: &TenantTx,
    user_id: Uuid,
    password_hash: Option<&str>,
) -> Result<bool, Error> {
    use crate::user::entity::UserRow;
    let find = transaction
        .find::<UserRow>()
        .filter(UserRow::ID.eq(user_id))
        .filter(UserRow::DISABLED_AT.is_null());
    let find = match password_hash {
        Some(hash) => find.filter(UserRow::PASSWORD_HASH.eq(Some(hash.to_owned()))),
        None => find.filter(UserRow::PASSWORD_HASH.is_null()),
    };
    Ok(find.for_update().one().await?.is_some())
}

/// Phiên mà `principal` mang (access token của phiên) còn sống trong `transaction`: còn refresh token chưa dùng, chưa
/// thu hồi, chưa hết hạn (như cờ "phiên còn sống" lúc xác thực). Gọi SAU [`lock_grant`] (dòng người dùng đã khoá):
/// đổi mật khẩu, khoá tài khoản thu hồi phiên sau khi khoá cùng dòng đó, nên ở đây thấy kết quả đã commit của chúng.
/// Không mang phiên (API key, client OAuth, job): `false`.
pub(crate) async fn session_live_in(
    transaction: &TenantTx,
    principal: &autoxide_kernel::access::Principal,
) -> Result<bool, Error> {
    let Some(session) = principal.session_id() else {
        return Ok(false);
    };
    session_of_live_in(transaction, principal.user_id(), session).await
}

/// Như [`session_live_in`], cho phiên `session` của `user_id` nhớ từ trước (việc bắt đầu ở request này, xong ở request
/// khác). Cũng gọi khi dòng người dùng đã khoá.
pub(crate) async fn session_of_live_in(
    transaction: &TenantTx,
    user_id: Uuid,
    session: Uuid,
) -> Result<bool, Error> {
    transaction
        .find::<RefreshTokenRow>()
        .filter(RefreshTokenRow::FAMILY_ID.eq(session))
        .filter(RefreshTokenRow::USER_ID.eq(user_id))
        .filter(RefreshTokenRow::USED_AT.is_null())
        .filter(RefreshTokenRow::REVOKED_AT.is_null())
        .filter(RefreshTokenRow::EXPIRES_AT.gt(autoxide_kernel::time::Timestamp::now()))
        .exists()
        .await
}

/// Phiên `session` của `user_id` chưa bị kết thúc (đăng xuất, thu hồi): còn refresh token chưa dùng, chưa thu hồi —
/// hết hạn vẫn tính là chưa kết thúc. Cho việc nền kiểm lại (`Authenticator::session_active`); đọc bản vừa commit.
pub(crate) async fn session_not_ended(
    tenant: &autoxide_kernel::tenancy::TenantContext,
    user_id: Uuid,
    session: Uuid,
) -> Result<bool, Error> {
    tenant
        .db()
        .read_latest()
        .find::<RefreshTokenRow>()
        .filter(RefreshTokenRow::USER_ID.eq(user_id))
        .filter(RefreshTokenRow::FAMILY_ID.eq(session))
        .filter(RefreshTokenRow::USED_AT.is_null())
        .filter(RefreshTokenRow::REVOKED_AT.is_null())
        .exists()
        .await
}

/// Khoá dòng người dùng `user_id` (xem [`lock_user_row`]).
pub(super) async fn lock_user(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    lock_user_row(transaction, user_id, false).await.map(|_| ())
}

/// Khoá dòng người dùng `user_id` nếu tài khoản còn hoạt động; `false` nếu đã bị khoá
/// (hoặc không còn).
pub(super) async fn lock_active_user(transaction: &TenantTx, user_id: Uuid) -> Result<bool, Error> {
    lock_user_row(transaction, user_id, true).await
}

/// Như [`session_not_ended`], trong `transaction` của bên gọi.
pub(crate) async fn session_not_ended_in(
    transaction: &TenantTx,
    user_id: Uuid,
    session: Uuid,
) -> Result<bool, Error> {
    transaction
        .find::<RefreshTokenRow>()
        .filter(RefreshTokenRow::USER_ID.eq(user_id))
        .filter(RefreshTokenRow::FAMILY_ID.eq(session))
        .filter(RefreshTokenRow::USED_AT.is_null())
        .filter(RefreshTokenRow::REVOKED_AT.is_null())
        .exists()
        .await
}
