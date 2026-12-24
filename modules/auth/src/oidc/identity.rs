//! Liên kết tài khoản với danh tính ở nhà cung cấp ngoài (bảng `auth_identity`): một
//! dòng cho mỗi `(nhà cung cấp, subject)`. Email và cờ xác minh là bản chụp lúc đăng nhập gần
//! nhất — dữ liệu cá nhân: có trong bản xuất, xoá cùng tài khoản.

use autoxide_kernel::db::{
    Cond, Handle, InTenant, Queries as _, Record, TenantKey, TenantTx, is_unique_violation,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::provider::ProviderRow;
use super::source::Source;

/// Một liên kết (`auth_identity`). Khoá chính (`tenant_id`, `id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_identity", scope = tenant)]
pub(crate) struct IdentityRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub user_id: Uuid,
    pub provider_id: Uuid,
    pub subject: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub created_at: Timestamp,
    pub last_login_at: Option<Timestamp>,
    /// Chủ tài khoản tự gắn trong phiên của mình. `false`: tự gộp theo email, do nhà cung cấp tạo tài khoản, hay có từ trước
    /// cột này — chỉ mở được tài khoản mà người bảo lãnh nơi phát còn bao trùm (`OidcService::opens`).
    pub by_owner: bool,
}

pub(crate) type Identity = IdentityRow;

/// Liên kết tạo ở nơi phát `source`, chừng nào nhà cung cấp còn bật và vẫn là nơi phát đó.
fn issued_by<H: Handle<Access = InTenant>>(handle: &H, source: &Source) -> Cond<IdentityRow> {
    IdentityRow::PROVIDER_ID.in_sub(handle.sub(ProviderRow::ID).filter(source.unchanged()))
}

/// Danh tính `subject` của nơi phát `source` còn liên kết với người dùng `user_id`, đọc trong `transaction`.
pub(crate) async fn linked_in(
    transaction: &TenantTx,
    user_id: Uuid,
    source: &Source,
    subject: &str,
) -> Result<bool, Error> {
    transaction
        .find::<IdentityRow>()
        .filter(IdentityRow::USER_ID.eq(user_id))
        .filter(issued_by(transaction, source))
        .filter(IdentityRow::SUBJECT.eq(subject.to_owned()))
        .exists()
        .await
}

/// Danh tính `subject` của nơi phát `source`. Bản vừa commit: kết quả dẫn tới một lần ghi (đăng nhập, liên kết).
pub(crate) async fn find(
    tenant: &TenantContext,
    source: &Source,
    subject: &str,
) -> Result<Option<Identity>, Error> {
    let latest = tenant.db().read_latest();
    latest
        .find::<IdentityRow>()
        .filter(issued_by(&latest, source))
        .filter(IdentityRow::SUBJECT.eq(subject.to_owned()))
        .one()
        .await
}

/// Mọi liên kết của người dùng `user_id`, cũ trước.
pub(crate) async fn for_user(
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<Vec<Identity>, Error> {
    for_user_in(&tenant.db().read(), user_id).await
}

/// Một trang liên kết của người dùng `user_id`, mới nhất trước trừ `order=asc` (keyset trên index
/// (tenant_id, user_id, id)).
pub(crate) async fn page_for_user(
    tenant: &TenantContext,
    user_id: Uuid,
    page: &autoxide_kernel::pagination::PageRequest,
) -> Result<autoxide_kernel::pagination::Page<Identity>, Error> {
    tenant
        .db()
        .read()
        .find::<IdentityRow>()
        .filter(IdentityRow::USER_ID.eq(user_id))
        .page_keyed(IdentityRow::ID, |row| row.id, page)
        .await
}

/// Như [`for_user`], đọc qua `handle` của bên gọi (vd transaction đã khoá dòng người dùng).
pub(crate) async fn for_user_in<H: Handle<Access = InTenant>>(
    handle: &H,
    user_id: Uuid,
) -> Result<Vec<Identity>, Error> {
    handle
        .find::<IdentityRow>()
        .filter(IdentityRow::USER_ID.eq(user_id))
        .order_asc(IdentityRow::ID)
        .all()
        .await
}

/// Có nhà cung cấp đang bật mà tài khoản `user_id` liên kết, hay là người cấu hình: gỡ hai vai đó ở khách chỉ cho đăng nhập
/// qua nhà cung cấp là khoá người đó ở ngoài.
pub(crate) async fn needed_for_sso<H: Handle<Access = InTenant>>(
    handle: &H,
    user_id: Uuid,
) -> Result<bool, Error> {
    let linked: Vec<Uuid> =
        for_user_in(handle, user_id).await?.into_iter().map(|row| row.provider_id).collect();
    handle
        .find::<ProviderRow>()
        .filter(
            Cond::any()
                .with(ProviderRow::ID.is_in(linked))
                .with(ProviderRow::CONFIGURED_BY.eq(Some(user_id))),
        )
        .filter(ProviderRow::ENABLED.eq(true))
        .exists()
        .await
}

/// Danh tính mới nhận được từ nhà cung cấp (đã kiểm).
pub(crate) struct External {
    pub subject: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub name: Option<String>,
}

/// Thêm liên kết trong transaction của bên gọi. Danh tính đã thuộc người khác (hai request đồng
/// thời): `auth.identity_taken`.
pub(crate) async fn insert(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
    provider_id: Uuid,
    external: &External,
    by_owner: bool,
) -> Result<Identity, Error> {
    let now = Timestamp::now();
    let row = IdentityRow {
        tenant_id: TenantKey::new(tenant.id()),
        id: Uuid::now_v7(),
        user_id,
        provider_id,
        subject: external.subject.clone(),
        email: external.email.clone(),
        email_verified: external.email_verified,
        created_at: now,
        last_login_at: Some(now),
        by_owner,
    };
    match transaction.insert(row.clone()).exec().await {
        Ok(_) => Ok(row),
        Err(error) if is_unique_violation(&error) => Err(taken()),
        Err(error) => Err(error),
    }
}

/// Ghi lần đăng nhập và email mới nhất của danh tính `id`, do nơi phát `source` khai.
pub(crate) async fn touch(
    tenant: &TenantContext,
    source: &Source,
    id: Uuid,
    external: &External,
) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<IdentityRow>()
        .set(IdentityRow::LAST_LOGIN_AT, Some(Timestamp::now()))
        .set(IdentityRow::EMAIL, external.email.clone())
        .set(IdentityRow::EMAIL_VERIFIED, external.email_verified)
        .filter(IdentityRow::ID.eq(id))
        .filter(issued_by(&transaction, source))
        .exec()
        .await?;
    transaction.commit().await
}

/// Chủ tài khoản xác nhận liên kết `id` đã có của mình: từ nay nó là liên kết tự gắn. Bên gọi giữ khoá dòng người dùng và
/// nơi phát. `None`: liên kết không còn.
pub(crate) async fn claim(
    transaction: &TenantTx,
    user_id: Uuid,
    id: Uuid,
    external: &External,
) -> Result<Option<Identity>, Error> {
    let own = Cond::all().with(IdentityRow::ID.eq(id)).with(IdentityRow::USER_ID.eq(user_id));
    transaction
        .update::<IdentityRow>()
        .set(IdentityRow::BY_OWNER, true)
        .set(IdentityRow::EMAIL, external.email.clone())
        .set(IdentityRow::EMAIL_VERIFIED, external.email_verified)
        .filter(own.clone())
        .exec()
        .await?;
    transaction.find::<IdentityRow>().filter(own).one().await
}

/// Gỡ liên kết `id` của người dùng `user_id`; `false` khi không có.
pub(crate) async fn delete_one(
    transaction: &TenantTx,
    user_id: Uuid,
    id: Uuid,
) -> Result<bool, Error> {
    let deleted = transaction
        .delete::<IdentityRow>()
        .filter(IdentityRow::ID.eq(id))
        .filter(IdentityRow::USER_ID.eq(user_id))
        .exec()
        .await?;
    Ok(deleted > 0)
}

/// Xoá mọi liên kết của người dùng `user_id` (xoá tài khoản).
pub(crate) async fn delete_for_user(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction.delete::<IdentityRow>().filter(IdentityRow::USER_ID.eq(user_id)).exec().await?;
    Ok(())
}

/// Xoá mọi liên kết tới nhà cung cấp `provider_id` (xoá nhà cung cấp, hay đổi nơi phát danh tính của nó); trả số đã xoá.
pub(crate) async fn delete_for_provider(
    transaction: &TenantTx,
    provider_id: Uuid,
) -> Result<u64, Error> {
    transaction
        .delete::<IdentityRow>()
        .filter(IdentityRow::PROVIDER_ID.eq(provider_id))
        .exec()
        .await
}

pub(crate) fn taken() -> Error {
    Error::conflict(
        "auth.identity_taken",
        "This sign-in is already linked to another account. Remove it there first.",
    )
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("auth.identity_not_found", "You have no sign-in link with id `{id}`.")
        .with_param("id", id)
}
