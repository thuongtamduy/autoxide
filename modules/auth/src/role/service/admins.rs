//! Role `admin` dựng sẵn: gán, đếm quản trị viên còn hoạt động, chặn bỏ quản trị viên cuối cùng.

use super::*;

/// Gán role `admin` (role có mọi permission) cho người dùng `user_id`, trong
/// transaction của bên gọi.
pub(crate) async fn grant_admin(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<(), Error> {
    let admin = transaction
        .find::<RoleRow>()
        .filter(RoleRow::ALL_PERMISSIONS.eq(true))
        .one()
        .await?
        .ok_or_else(|| {
            Error::internal(
                "the built-in `admin` role of this tenant is missing; run the migrations, or \
                 provision the tenant again",
            )
        })?;
    let root = root_of(tenant.id()).as_uuid();
    let conditions = crate::role::conditions::unit_conditions(transaction, user_id, root).await?;
    transaction
        .insert(UserRoleRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id,
            role_id: admin.id,
            org_id: Some(root),
            created_at: now(),
            conditions,
            eligible: false,
        })
        .exec()
        .await?;
    Ok(())
}

/// Người dùng CÒN HOẠT ĐỘNG giữ một role mang mọi permission và không giữ role nào có permission cấm (bước 54:
/// người giữ role cấm không còn đủ mọi permission nên không tính là quản trị viên).
fn active_admins<'h, H: Handle<Access = InTenant>>(
    handle: &'h H,
) -> autoxide_kernel::db::Find<'h, H, UserRoleRow> {
    let full = handle.sub(RoleRow::ID).filter(RoleRow::ALL_PERMISSIONS.eq(true));
    let active = handle.sub(UserRow::ID).filter(UserRow::DISABLED_AT.is_null());
    let denying = handle
        .sub(RolePermissionRow::ROLE_ID)
        .filter(RolePermissionRow::EFFECT.eq(DENY.to_owned()));
    let holders_of_denies =
        handle.sub(UserRoleRow::USER_ID).filter(UserRoleRow::ROLE_ID.in_sub(denying));
    handle
        .find::<UserRoleRow>()
        .filter(UserRoleRow::ROLE_ID.in_sub(full))
        .filter(UserRoleRow::USER_ID.in_sub(active))
        .filter(!UserRoleRow::USER_ID.in_sub(holders_of_denies))
}

/// Số người dùng CÒN HOẠT ĐỘNG (chưa bị khoá) đang có một role mang mọi permission và không giữ
/// role nào có permission cấm.
pub(crate) async fn count_active_admins(transaction: &TenantTx) -> Result<u64, Error> {
    // Khoá các role toàn quyền (câu `UPDATE` không đổi gì vẫn giữ khoá dòng tới hết
    // transaction): mọi thay đổi có thể làm mất admin nối đuôi nhau. Thiếu khoá này, trên
    // Postgres hai admin cuối cùng xoá nhau cùng lúc thì mỗi bên vẫn đếm thấy người kia còn
    // và cả hai cùng thành công. SQLite chỉ có một bên ghi nên vốn đã nối đuôi.
    transaction
        .update::<RoleRow>()
        .set_expr(RoleRow::ALL_PERMISSIONS, RoleRow::ALL_PERMISSIONS.expr())
        .filter(RoleRow::ALL_PERMISSIONS.eq(true))
        .exec()
        .await?;
    count_active_admins_unlocked(transaction).await
}

/// Như [`count_active_admins`] nhưng không khoá: chỉ đọc, dùng được trên kết nối đọc (vd lệnh
/// `autoxide doctor`). Không dùng để quyết một thay đổi về quyền — đếm này có thể cũ ngay sau đó.
pub(crate) async fn count_active_admins_unlocked<H: Handle<Access = InTenant>>(
    handle: &H,
) -> Result<u64, Error> {
    Ok(u64::try_from(active_admins(handle).count().await?).unwrap_or(0))
}

/// ID của người dùng còn hoạt động có role mang mọi permission, theo thứ tự ID (chỉ đọc).
pub(crate) async fn active_admin_ids<H: Handle<Access = InTenant>>(
    handle: &H,
) -> Result<Vec<Uuid>, Error> {
    let rows = active_admins(handle).all().await?;
    let mut ids: Vec<Uuid> = rows.into_iter().map(|row| row.user_id).collect();
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

/// Lỗi khi một thay đổi sẽ để hệ thống không còn admin nào hoạt động.
pub(crate) fn last_admin() -> Error {
    Error::conflict(
        "auth.last_admin",
        "This change would leave no active user with the `admin` role, and nobody could manage \
         the system any more. Give the `admin` role to another user first.",
    )
}
