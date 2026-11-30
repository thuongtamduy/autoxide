//! Đường cũ (SeaORM) của MFA, chỉ cho bên gọi còn truyền transaction SeaORM: khoá tài khoản, đặt lại mật khẩu, link
//! đăng nhập, báo "không phải tôi" khi đổi email. Gỡ khi các vùng đó chuyển sang handle của kernel (bước 71 G2).

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::{ScopeExt, TenantContext};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use serde_json::json;
use uuid::Uuid;

use super::entity::{recovery_code, totp};
use crate::events;

/// Tắt TOTP và xoá recovery code của `user_id` trong `transaction` (kèm event
/// `auth.mfa_disabled` khi đã bật). Như `MfaService::reset`, trong transaction của bên gọi.
pub(crate) async fn remove_in<C: ConnectionTrait>(
    transaction: &C,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
    by_admin: bool,
) -> Result<(), Error> {
    let removed = totp::Entity::delete_many()
        .filter(totp::Column::UserId.eq(user_id))
        .scoped(tenant)
        .exec(transaction)
        .await?;
    recovery_code::Entity::delete_many()
        .filter(recovery_code::Column::UserId.eq(user_id))
        .scoped(tenant)
        .exec(transaction)
        .await?;
    // Chưa bật thì không có gì thay đổi: không ghi event.
    if removed.rows_affected > 0 {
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
