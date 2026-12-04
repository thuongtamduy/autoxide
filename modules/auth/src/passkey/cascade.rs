//! Passkey trong transaction của bên gọi: khoá tài khoản, đặt lại / đổi mật khẩu, link đăng nhập, mở phiên.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::{CeremonyRow, PasskeyRow};
use super::service::{now, removed_event};
use crate::events;

/// Xoá mọi passkey của người dùng `user_id` trong `transaction` (của bên gọi, vd đặt lại mật khẩu — chủ tài khoản
/// lấy lại tài khoản thì mọi cửa khác đóng cùng lúc). Mỗi passkey một event. Trả số passkey đã xoá.
pub(crate) async fn remove_all_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
    by_admin: bool,
) -> Result<u64, Error> {
    remove_in(transaction, tenant, outbox, actor, user_id, by_admin, None).await
}

/// Như [`remove_all_in`] nhưng chỉ xoá passkey thêm từ `since` trở đi.
pub(crate) async fn remove_added_since_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
    since: Timestamp,
) -> Result<u64, Error> {
    remove_in(transaction, tenant, outbox, actor, user_id, false, Some(since)).await
}

async fn remove_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
    by_admin: bool,
    since: Option<Timestamp>,
) -> Result<u64, Error> {
    let mut query = transaction.find::<PasskeyRow>().filter(PasskeyRow::USER_ID.eq(user_id));
    if let Some(since) = since {
        query = query.filter(PasskeyRow::CREATED_AT.gte(since));
    }
    let rows = query.all().await?;
    for row in &rows {
        transaction.delete::<PasskeyRow>().filter(PasskeyRow::ID.eq(row.id)).exec().await?;
        let event = removed_event(&row.name, by_admin);
        outbox.record(transaction, tenant, actor, events::user_subject(user_id), &event).await?;
    }
    Ok(rows.len() as u64)
}

/// `user_id` có passkey nào không, đọc trong `transaction` của bên gọi.
pub(crate) async fn any_in(transaction: &TenantTx, user_id: Uuid) -> Result<bool, Error> {
    let row =
        transaction.find::<PasskeyRow>().filter(PasskeyRow::USER_ID.eq(user_id)).one().await?;
    Ok(row.is_some())
}

/// Bỏ mọi nghi thức đăng ký passkey đang dở của `user_id` trong `transaction`: đổi mật khẩu thì nghi thức mở bằng mật
/// khẩu cũ hết dùng được.
pub(crate) async fn drop_ceremonies_in(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction
        .delete::<CeremonyRow>()
        .filter(CeremonyRow::USER_ID.eq(Some(user_id)))
        .exec()
        .await?;
    Ok(())
}

/// Passkey `id` của `user_id` còn đó không, trong `transaction` (cấp phiên): đặt lại mật khẩu xoá passkey trong
/// transaction của nó, nên passkey vừa bị xoá không mở được phiên. Còn thì ghi lúc dùng gần nhất.
pub(crate) async fn still_registered_in(
    transaction: &TenantTx,
    id: Uuid,
    user_id: Uuid,
) -> Result<bool, Error> {
    let touched = transaction
        .update::<PasskeyRow>()
        .set(PasskeyRow::LAST_USED_AT, Some(now()))
        .filter(PasskeyRow::ID.eq(id))
        .filter(PasskeyRow::USER_ID.eq(user_id))
        .exec()
        .await?;
    Ok(touched == 1)
}
