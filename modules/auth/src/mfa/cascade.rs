//! MFA trong transaction của bên gọi: khoá tài khoản, đặt lại mật khẩu, link đăng nhập, báo "không phải tôi" khi đổi
//! email.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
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
    let removed =
        transaction.delete::<TotpRow>().filter(TotpRow::USER_ID.eq(user_id)).exec().await?;
    super::recovery::remove(transaction, user_id).await?;
    // Chưa bật thì không có gì thay đổi: không ghi event.
    if removed > 0 {
        outbox
            .record(transaction, tenant, actor, events::user_subject(user_id), &disabled(by_admin))
            .await?;
    }
    Ok(())
}

/// Như [`remove_in`] nhưng giữ TOTP đã bật TRƯỚC `since` (khoá tài khoản sau báo "không phải tôi": TOTP có trước
/// lần đổi email là của chủ). Giữ TOTP thì chỉ xoá recovery code sinh từ `since` trở đi (bộ mã kẻ chiếm sinh lại).
pub(crate) async fn remove_added_since_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
    since: Timestamp,
) -> Result<(), Error> {
    let row = transaction.find::<TotpRow>().filter(TotpRow::USER_ID.eq(user_id)).one().await?;
    if row.and_then(|row| row.confirmed_at).is_some_and(|at| at < since) {
        return super::recovery::remove_created_since(transaction, user_id, since).await;
    }
    remove_in(transaction, tenant, outbox, actor, user_id, false).await
}

/// `user_id` đã bật TOTP (đã xác nhận mã đầu tiên) chưa, đọc trong `transaction` của bên gọi. TOTP đang bật dở
/// (chưa xác nhận) không tính.
pub(crate) async fn totp_enabled_in(transaction: &TenantTx, user_id: Uuid) -> Result<bool, Error> {
    let row = transaction.find::<TotpRow>().filter(TotpRow::USER_ID.eq(user_id)).one().await?;
    Ok(row.is_some_and(|row| row.confirmed_at.is_some()))
}

/// Event `auth.mfa_disabled`.
pub(super) fn disabled(by_admin: bool) -> events::MfaDisabled {
    events::MfaDisabled {
        before: events::MfaMethod { method: "totp".to_owned() },
        after: events::ByAdministrator { by_administrator: by_admin },
    }
}
