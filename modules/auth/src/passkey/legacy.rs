//! Đường cũ (SeaORM) của passkey, chỉ cho bên gọi còn truyền transaction SeaORM: khoá tài khoản, đặt lại / đổi mật
//! khẩu, link đăng nhập, mở phiên. Gỡ khi các vùng đó chuyển sang handle của kernel (bước 71 G2).

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::{ScopeExt, TenantContext};
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use uuid::Uuid;

use super::entity::{ceremony, passkey};
use super::service::{now, removed_event};
use crate::events;

/// Xoá mọi passkey của người dùng `user_id` trong `connection` (transaction của bên gọi, vd đặt
/// lại mật khẩu — chủ tài khoản lấy lại tài khoản thì mọi cửa khác đóng cùng lúc). Mỗi passkey
/// một event. Trả số passkey đã xoá.
pub(crate) async fn remove_all_in<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
    by_admin: bool,
) -> Result<u64, Error> {
    let rows = passkey::Entity::find()
        .filter(passkey::Column::UserId.eq(user_id))
        .scoped(tenant)
        .all(connection)
        .await?;
    for row in &rows {
        passkey::Entity::delete_by_id(row.id).scoped(tenant).exec(connection).await?;
        let event = removed_event(&row.name, by_admin);
        outbox.record(connection, tenant, actor, events::user_subject(user_id), &event).await?;
    }
    Ok(rows.len() as u64)
}

/// Bỏ mọi nghi thức đăng ký passkey đang dở của `user_id` trong `connection`: đổi mật khẩu thì
/// nghi thức mở bằng mật khẩu cũ hết dùng được.
pub(crate) async fn drop_ceremonies_in<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<(), Error> {
    ceremony::Entity::delete_many()
        .filter(ceremony::Column::UserId.eq(user_id))
        .scoped(tenant)
        .exec(connection)
        .await?;
    Ok(())
}

/// Passkey `id` của `user_id` còn đó không, trong `connection` (transaction cấp phiên): đặt lại
/// mật khẩu xoá passkey trong transaction của nó, nên passkey vừa bị xoá không mở được phiên.
pub(crate) async fn still_registered_in<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    id: Uuid,
    user_id: Uuid,
) -> Result<bool, Error> {
    let touched = passkey::Entity::update_many()
        .col_expr(passkey::Column::LastUsedAt, Expr::value(Some(now())))
        .filter(passkey::Column::Id.eq(id))
        .filter(passkey::Column::UserId.eq(user_id))
        .scoped(tenant)
        .exec(connection)
        .await?;
    Ok(touched.rows_affected == 1)
}
