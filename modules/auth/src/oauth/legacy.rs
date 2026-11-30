//! Đường cũ (SeaORM) của OAuth, chỉ cho bên gọi còn truyền transaction SeaORM (khoá, xoá, lấy lại tài khoản, đăng
//! xuất khắp nơi). Chạy trên kết nối SeaORM của bên gọi, không trên handle của `db`. Gỡ khi các vùng đó chuyển sang
//! handle của kernel (bước 71 G2).

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::{ScopeExt as _, TenantContext};
use autoxide_kernel::time::Timestamp;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, ConnectionTrait, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use super::entity::legacy::{grant, token};
use super::grants::{revoked_event, subject};

/// Thu hồi mọi grant còn hiệu lực của người dùng `user_id` trong transaction của bên gọi (khoá, xoá, lấy lại tài
/// khoản, đăng xuất khắp nơi). Như `grants::revoke_in` cho từng grant (kèm grant con).
pub(crate) async fn revoke_user_grants_in<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
) -> Result<(), Error> {
    let ids: Vec<Uuid> = grant::Entity::find()
        .filter(grant::Column::UserId.eq(user_id))
        .filter(grant::Column::RevokedAt.is_null())
        .scoped(tenant)
        .all(connection)
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    for id in ids {
        revoke_one(connection, tenant, outbox, actor, id, "account").await?;
        let children: Vec<Uuid> = grant::Entity::find()
            .filter(grant::Column::ParentGrantId.eq(id))
            .filter(grant::Column::RevokedAt.is_null())
            .scoped(tenant)
            .all(connection)
            .await?
            .into_iter()
            .map(|row| row.id)
            .collect();
        for child in children {
            revoke_one(connection, tenant, outbox, actor, child, "parent_revoked").await?;
        }
    }
    Ok(())
}

async fn revoke_one<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    id: Uuid,
    reason: &'static str,
) -> Result<(), Error> {
    let updated = grant::Entity::update_many()
        .col_expr(grant::Column::RevokedAt, Expr::value(Some(Timestamp::now())))
        .filter(grant::Column::TenantId.eq(tenant.id().as_uuid()))
        .filter(grant::Column::Id.eq(id))
        .filter(grant::Column::RevokedAt.is_null())
        .exec(connection)
        .await?;
    token::Entity::delete_many()
        .filter(token::Column::TenantId.eq(tenant.id().as_uuid()))
        .filter(token::Column::GrantId.eq(id))
        .exec(connection)
        .await?;
    if updated.rows_affected == 1 {
        outbox.record(connection, tenant, actor, subject(id), &revoked_event(id, reason)).await?;
    }
    Ok(())
}
