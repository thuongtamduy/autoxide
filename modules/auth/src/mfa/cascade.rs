//! MFA trong transaction của bên gọi: khoá tài khoản, đặt lại mật khẩu, link đăng nhập, báo "không phải tôi" khi đổi
//! email.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::entity::TotpRow;
use crate::events;

/// Tắt TOTP và xoá recovery code của `user_id` trong `transaction` (kèm event `auth.mfa_disabled` khi đã bật). Như
/// `MfaService::reset`, trong transaction của bên gọi.
pub(crate) async fn remove_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
    by_admin: bool,
) -> Result<(), Error> {
    let enabled = delete_all(transaction, user_id).await?;
    super::recovery::remove(transaction, user_id).await?;
    if enabled {
        // Gỡ trong lúc khoá mọi cửa vào: luồng khoá có thư riêng, không gửi thư "đã tắt MFA" (`locked_out`).
        let event = disabled(by_admin, true);
        outbox.record(transaction, tenant, actor, events::user_subject(user_id), &event).await?;
    }
    Ok(())
}

/// `user_id` đã bật TOTP (đã xác nhận mã đầu tiên) chưa, đọc trong `transaction` của bên gọi. TOTP đang bật dở
/// (chưa xác nhận) không tính.
pub(crate) async fn totp_enabled_in(transaction: &TenantTx, user_id: Uuid) -> Result<bool, Error> {
    let row = transaction.find::<TotpRow>().filter(TotpRow::USER_ID.eq(user_id)).one().await?;
    Ok(row.is_some_and(|row| row.confirmed_at.is_some()))
}

/// Xoá TOTP của `user_id`; trả `true` khi có TOTP ĐÃ xác nhận bị xoá. Bản đang bật dở chưa từng bảo vệ tài khoản: gỡ
/// nó không phải "tắt MFA" (không event, không thư). Xoá bản đã xác nhận bằng một câu riêng và đếm số dòng của chính
/// câu đó (không kiểm trước rồi xoá sau): `confirm_totp` chen giữa vẫn bị tính.
pub(super) async fn delete_all(transaction: &TenantTx, user_id: Uuid) -> Result<bool, Error> {
    let confirmed = transaction
        .delete::<TotpRow>()
        .filter(TotpRow::USER_ID.eq(user_id))
        .filter(TotpRow::CONFIRMED_AT.is_not_null())
        .exec()
        .await?;
    transaction.delete::<TotpRow>().filter(TotpRow::USER_ID.eq(user_id)).exec().await?;
    Ok(confirmed > 0)
}

/// Event `auth.mfa_disabled`.
pub(super) fn disabled(by_admin: bool, locked_out: bool) -> events::MfaDisabled {
    events::MfaDisabled {
        before: events::MfaMethod { method: "totp".to_owned() },
        after: events::MfaTurnedOff { by_administrator: by_admin, locked_out },
    }
}
