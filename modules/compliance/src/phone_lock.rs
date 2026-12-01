//! Trạng thái chống đoán mã đăng nhập SMS theo số (PT-7, D-20261126-otp-nist): client quen của số và bộ đếm lần sai
//! liên tiếp. Mọi hàm nhận khoá của số (`SecretKey::phone_key`, HMAC theo khách), không nhận số.

use autoxide_kernel::db::{Expr, Handle, InTenant, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{phone_challenge, phone_failure, phone_known_client};

type Failure = phone_failure::Model;
type KnownClient = phone_known_client::Model;
type Challenge = phone_challenge::Model;

/// Số lần sai liên tiếp của số `phone_key` kể từ lần đúng gần nhất.
pub(crate) async fn failures<H: Handle<Access = InTenant>>(
    handle: &H,
    phone_key: &str,
) -> Result<i32, Error> {
    Ok(handle
        .find::<Failure>()
        .filter(Failure::PHONE_KEY.eq(phone_key.to_owned()))
        .one()
        .await?
        .map_or(0, |row| row.failures))
}

/// Cộng một lần sai cho số (trong transaction của lần kiểm mã). Một câu upsert: hai lần sai cùng lúc đều được đếm,
/// không đọc trước. Khoá unique là (`tenant_id`, `phone_key`): cùng một số ở hai khách là hai bộ đếm riêng.
pub(crate) async fn record_failure(
    transaction: &TenantTx,
    tenant: &TenantContext,
    phone_key: &str,
    at: Timestamp,
) -> Result<(), Error> {
    transaction
        .insert(Failure {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            phone_key: phone_key.to_owned(),
            failures: 1,
            updated_at: at,
            unlocked_at: None,
        })
        .on_conflict_set(
            [Failure::TENANT_ID.key(), Failure::PHONE_KEY.key()],
            [
                Failure::FAILURES.set_to(Failure::FAILURES.expr() + Expr::value(1)),
                Failure::UPDATED_AT.set_to(Expr::value(at)),
            ],
        )
        .exec()
        .await?;
    Ok(())
}

/// Quản trị viên mở khoá số: chỉ khi số đang khoá (`locked_from` lần sai liên tiếp trở lên) — đưa bộ đếm về 0 và ghi
/// mốc `unlocked_at` (giới hạn mã sai mỗi ngày coi như một lần đúng). `true` nếu số đang khoá và đã được mở.
pub(crate) async fn unlock(
    transaction: &TenantTx,
    phone_key: &str,
    locked_from: i32,
    at: Timestamp,
) -> Result<bool, Error> {
    let updated = transaction
        .update::<Failure>()
        .set(Failure::FAILURES, 0)
        .set(Failure::UPDATED_AT, at)
        .set(Failure::UNLOCKED_AT, Some(at))
        .filter(Failure::PHONE_KEY.eq(phone_key.to_owned()))
        .filter(Failure::FAILURES.gte(locked_from))
        .exec()
        .await?;
    Ok(updated > 0)
}

/// Lúc quản trị viên mở khoá số gần nhất (nếu có).
pub(crate) async fn unlocked_at<H: Handle<Access = InTenant>>(
    handle: &H,
    phone_key: &str,
) -> Result<Option<Timestamp>, Error> {
    Ok(handle
        .find::<Failure>()
        .filter(Failure::PHONE_KEY.eq(phone_key.to_owned()))
        .one()
        .await?
        .and_then(|row| row.unlocked_at))
}

/// Lần đúng: xoá bộ đếm lần sai của số (NIST SP 800-63B-4 §3.2.2) và cho hết hạn mọi mã đăng nhập còn mở khác của số
/// — mã tạo trước lần đúng không còn nhận lượt đoán nào nữa.
pub(crate) async fn succeeded(
    transaction: &TenantTx,
    phone: &str,
    phone_key: &str,
    used: Uuid,
    at: Timestamp,
) -> Result<(), Error> {
    transaction
        .delete::<Failure>()
        .filter(Failure::PHONE_KEY.eq(phone_key.to_owned()))
        .exec()
        .await?;
    expire_open_sign_in_codes(transaction, phone, Some(used), at).await
}

/// Cho hết hạn mọi mã đăng nhập còn mở của số (trừ `except`). Chỉ mã đăng nhập (chưa có tài khoản): mã xác thực số của
/// người đã đăng nhập thuộc tài khoản của họ.
pub(crate) async fn expire_open_sign_in_codes(
    transaction: &TenantTx,
    phone: &str,
    except: Option<Uuid>,
    at: Timestamp,
) -> Result<(), Error> {
    let mut update = transaction
        .update::<Challenge>()
        .set(Challenge::EXPIRES_AT, at)
        .filter(Challenge::PHONE.eq(phone.to_owned()))
        .filter(Challenge::USER_ID.eq(Uuid::nil()))
        .filter(Challenge::CONSUMED_AT.is_null())
        .filter(Challenge::EXPIRES_AT.gt(at));
    if let Some(except) = except {
        update = update.filter(Challenge::ID.ne(except));
    }
    update.exec().await?;
    Ok(())
}

/// Nhớ client `block` là client quen của số (đăng nhập đúng lúc `at`).
pub(crate) async fn remember_client(
    transaction: &TenantTx,
    tenant: &TenantContext,
    phone_key: &str,
    block: &str,
    at: Timestamp,
) -> Result<(), Error> {
    transaction
        .insert(KnownClient {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            phone_key: phone_key.to_owned(),
            requester_block: block.to_owned(),
            last_success_at: at,
        })
        .on_conflict_update(
            [
                KnownClient::TENANT_ID.key(),
                KnownClient::PHONE_KEY.key(),
                KnownClient::REQUESTER_BLOCK.key(),
            ],
            [KnownClient::LAST_SUCCESS_AT.updated()],
        )
        .exec()
        .await?;
    Ok(())
}

/// Client `block` đã đăng nhập đúng bằng mã của số sau `since`.
pub(crate) async fn is_known<H: Handle<Access = InTenant>>(
    handle: &H,
    phone_key: &str,
    block: Option<&str>,
    since: Timestamp,
) -> Result<bool, Error> {
    let Some(block) = block else { return Ok(false) };
    handle
        .find::<KnownClient>()
        .filter(KnownClient::PHONE_KEY.eq(phone_key.to_owned()))
        .filter(KnownClient::REQUESTER_BLOCK.eq(block.to_owned()))
        .filter(KnownClient::LAST_SUCCESS_AT.gt(since))
        .exists()
        .await
}
