//! MFA trong transaction của bên gọi: khoá tài khoản, đặt lại mật khẩu, link đăng nhập, báo "không phải tôi" khi đổi
//! email.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::json;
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

/// Event `auth.mfa_disabled`.
pub(super) fn disabled(by_admin: bool) -> events::MfaDisabled {
    events::MfaDisabled {
        before: Some(json!({"method": "totp"})),
        after: Some(json!({"by_administrator": by_admin})),
    }
}
