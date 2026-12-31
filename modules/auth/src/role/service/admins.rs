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
            created_at: Timestamp::now(),
            conditions,
            eligible: false,
        })
        .exec()
        .await?;
    Ok(())
}

/// Người dùng CÒN HOẠT ĐỘNG giữ một role mang mọi permission và không giữ role nào có permission cấm
/// (người giữ role cấm không còn đủ mọi permission nên không tính là quản trị viên).
fn active_admins<'h, H: Handle<Access = InTenant>>(
    handle: &'h H,
) -> autoxide_kernel::db::Find<'h, H, UserRoleRow> {
    let full = handle.sub(RoleRow::ID).filter(RoleRow::ALL_PERMISSIONS.eq(true));
    // Chỉ người thật: tài khoản dịch vụ không bao giờ là quản trị viên (không được giữ role toàn quyền; lọc thêm ở đây để
    // đếm admin cuối và danh sách quản trị viên nhận thông báo không bao giờ tính nó).
    let active = handle
        .sub(UserRow::ID)
        .filter(UserRow::DISABLED_AT.is_null())
        .filter(UserRow::KIND.eq(crate::user::entity::PERSON.to_owned()));
    let denying = handle
        .sub(RolePermissionRow::ROLE_ID)
        .filter(RolePermissionRow::EFFECT.eq(DENY.to_owned()));
    let holders_of_denies =
        handle.sub(UserRoleRow::USER_ID).filter(UserRoleRow::ROLE_ID.in_sub(denying));
    handle
        .find::<UserRoleRow>()
        .filter(UserRoleRow::ROLE_ID.in_sub(full))
        // Admin chỉ đủ điều kiện không tính: có thể không ai còn quyền để duyệt lần kích hoạt.
        .filter(UserRoleRow::ELIGIBLE.eq(false))
        .filter(UserRoleRow::USER_ID.in_sub(active))
        .filter(!UserRoleRow::USER_ID.in_sub(holders_of_denies))
}

/// Quản trị viên của khách NGAY TRƯỚC một thay đổi có thể làm mất người cuối cùng. Một cách cho mọi đường (gỡ role, đổi
/// membership, khoá, xoá, gỡ yếu tố thứ hai…): [`before`](Self::before) hay
/// [`before_losing_factor`](Self::before_losing_factor), đổi, rồi [`ensure_kept`](Self::ensure_kept) trước khi commit.
/// Khoá role toàn quyền từ lúc xem tới hết transaction, nên các đường nối đuôi nhau, và nối đuôi lệnh bật `requires_mfa`
/// (`update_checked` lấy cùng khoá); lệnh bật `auth.require_mfa` thì nối đuôi ở khoá cài đặt của khách
/// ([`MfaPolicy::all_staff_locked`](crate::mfa::MfaPolicy::all_staff_locked)).
#[must_use]
pub(crate) struct AdminsBefore {
    /// Có người còn hoạt động giữ role toàn quyền.
    active: bool,
    /// Có quản trị viên đủ điều kiện dùng role toàn quyền khi nó đòi MFA ([`admin_with_second_factor`]).
    enrolled: bool,
}

impl AdminsBefore {
    /// Trước một thay đổi role, membership hay tài khoản. Bên gọi đã khoá dòng người dùng (nếu có): thứ tự khoá của
    /// [`lock_admin_roles`].
    pub(crate) async fn before(transaction: &TenantTx) -> Result<Self, Error> {
        lock_admin_roles(transaction).await?;
        // Chỉ chặn khi thay đổi này LẤY ĐI người cuối cùng: lúc mới cài chưa có ai thì không có gì để giữ.
        let active = count_active_admins_unlocked(transaction).await? > 0;
        let enrolled = active && admin_with_second_factor(transaction).await?;
        Ok(AdminsBefore { active, enrolled })
    }

    /// Trước khi gỡ TOTP hay passkey của `user_id`, dòng người dùng ĐÃ khoá. Người không giữ role toàn quyền: không khoá
    /// gì thêm, vì yếu tố của họ không đổi được ai là quản trị viên hợp lệ — khoá dòng người dùng giữ cho membership của
    /// họ đứng yên (mọi đường gán role lấy nó trước).
    pub(crate) async fn before_losing_factor(
        transaction: &TenantTx,
        user_id: Uuid,
    ) -> Result<Self, Error> {
        let full = transaction.sub(RoleRow::ID).filter(RoleRow::ALL_PERMISSIONS.eq(true));
        let holder = transaction
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(user_id))
            .filter(UserRoleRow::ROLE_ID.in_sub(full))
            .exists()
            .await?;
        if !holder {
            return Ok(AdminsBefore { active: false, enrolled: false });
        }
        Self::before(transaction).await
    }

    /// Sau thay đổi, trong cùng `transaction`: lỗi (bên gọi huỷ transaction) khi thay đổi lấy đi quản trị viên cuối cùng, hay
    /// người cuối cùng còn dùng được role toàn quyền đang đòi MFA (`requires_mfa` của nó, hay `auth.require_mfa` của khách theo
    /// `policy`).
    pub(crate) async fn ensure_kept(
        self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        policy: &crate::mfa::MfaPolicy,
    ) -> Result<(), Error> {
        if self.active && count_active_admins_unlocked(transaction).await? == 0 {
            return Err(last_admin());
        }
        // Chỉ khi thay đổi lấy đi người cuối cùng mới hỏi role có đòi MFA không: cài đặt của khách đọc dưới khoá của nó, nên lệnh
        // bật nó chạy song song (kể cả ở máy chủ khác) hoặc đã thấy thay đổi này, hoặc được thấy ở đây.
        if self.enrolled
            && !admin_with_second_factor(transaction).await?
            && (admin_role_requires_mfa(transaction).await?
                || policy.all_staff_locked(transaction, tenant).await?)
        {
            return Err(admins_need_second_factor());
        }
        Ok(())
    }
}

/// Lỗi khi bật `auth.require_mfa` bây giờ là mọi quản trị viên mất quyền: có quản trị viên đang hoạt động, role toàn quyền chưa
/// tự đòi MFA (đòi rồi thì cài đặt không đổi gì với họ), mà không ai trong họ có yếu tố thứ hai. Khách chưa có quản trị viên nào
/// (vừa dựng) thì không có ai để khoá.
pub(crate) async fn refuse_mfa_without_admin(transaction: &TenantTx) -> Result<(), Error> {
    if count_active_admins_unlocked(transaction).await? > 0
        && !admin_role_requires_mfa(transaction).await?
        && !admin_with_second_factor(transaction).await?
    {
        return Err(admins_need_second_factor());
    }
    Ok(())
}

/// Role toàn quyền có bật `requires_mfa` không.
async fn admin_role_requires_mfa(transaction: &TenantTx) -> Result<bool, Error> {
    transaction
        .find::<RoleRow>()
        .filter(RoleRow::ALL_PERMISSIONS.eq(true))
        .filter(RoleRow::REQUIRES_MFA.eq(true))
        .exists()
        .await
}

/// Khoá các role toàn quyền tới hết `transaction` (câu `UPDATE` không đổi gì vẫn giữ khoá dòng): mọi thay đổi có thể
/// làm mất admin, và mọi lần sửa / xoá role, nối đuôi nhau. Thiếu khoá này, trên Postgres hai admin cuối cùng xoá nhau
/// cùng lúc thì mỗi bên vẫn đếm thấy người kia còn và cả hai cùng thành công. SQLite chỉ có một bên ghi nên vốn đã nối
/// đuôi.
///
/// Thứ tự khoá chung của module (tránh deadlock trên Postgres): dòng người dùng → role toàn quyền (hàm
/// này) → dòng role cụ thể → membership, permission của role → lần kích hoạt role. Token một lần của một người (link
/// đăng nhập, xác minh email, đặt lại mật khẩu) khoá SAU dòng người dùng đó: bên tiêu token khoá người dùng trước
/// (xem token bằng `peek`, không khoá, để biết là ai). Việc nào cần nhiều thứ thì khoá theo đúng thứ tự đó; không khoá
/// ngược.
pub(crate) async fn lock_admin_roles(transaction: &TenantTx) -> Result<(), Error> {
    transaction
        .update::<RoleRow>()
        .set_expr(RoleRow::ALL_PERMISSIONS, RoleRow::ALL_PERMISSIONS.expr())
        .filter(RoleRow::ALL_PERMISSIONS.eq(true))
        .exec()
        .await?;
    Ok(())
}

/// Số người dùng CÒN HOẠT ĐỘNG (chưa bị khoá) đang có một role mang mọi permission và không giữ role nào có permission
/// cấm. Không khoá: chỉ đọc, dùng được trên kết nối đọc (vd lệnh `autoxide doctor`). Không dùng một mình để quyết một
/// thay đổi về quyền — đếm này có thể cũ ngay sau đó; dùng [`AdminsBefore`].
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

/// Còn ít nhất một quản trị viên hoạt động đã bật MFA (TOTP hay passkey, như [`has_second_factor`]). Người giữ role `admin`
/// kèm điều kiện (dải IP, khung giờ) không tính: ngoài điều kiện đó họ không có quyền nào.
pub(crate) async fn admin_with_second_factor(transaction: &TenantTx) -> Result<bool, Error> {
    use crate::mfa::entity::TotpRow;
    use crate::passkey::entity::PasskeyRow;
    let totp = transaction.sub(TotpRow::USER_ID).filter(TotpRow::CONFIRMED_AT.is_not_null());
    let passkey = transaction.sub(PasskeyRow::USER_ID);
    let enrolled = Cond::any()
        .with(UserRoleRow::USER_ID.in_sub(totp))
        .with(UserRoleRow::USER_ID.in_sub(passkey));
    active_admins(transaction)
        .filter(UserRoleRow::CONDITIONS.is_null())
        .filter(enrolled)
        .exists()
        .await
}

/// Lỗi khi một thay đổi (bật `requires_mfa` của role `admin` hay `auth.require_mfa`, hay lấy đi người cuối cùng) để role `admin` đòi MFA mà không
/// quản trị viên nào có yếu tố thứ hai.
pub(super) fn admins_need_second_factor() -> Error {
    Error::conflict(
        "auth.admin_needs_second_factor",
        "The `admin` role would require two-step sign-in while no active administrator has it (one \
         whose `admin` membership has conditions does not count), so every administrator would lose \
         their permissions. First turn on two-step sign-in for another administrator, or add a second \
         method to the same account (`POST /api/v1/auth/me/mfa/totp`, or a passkey with \
         `POST /api/v1/auth/me/passkeys/registration`), then try again. An administrator who lost \
         their device needs the server operator: `{program} user reset-mfa` \
         or `{program} user remove-passkeys`.",
    )
}

/// Gieo role `admin` (mọi permission) cho khách mới (`contribute::<dyn TenantSeed>`). Chạy lại
/// được: khách đã có role toàn quyền thì thôi; hai lần gieo cùng lúc thì index unique
/// `(tenant_id, name)` giữ một dòng. Khách mặc định có sẵn role này từ migration (m0003, m0026).
pub(crate) struct AdminRoleSeed;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::tenancy::TenantSeed for AdminRoleSeed {
    async fn seed(&self, tenant: &TenantContext) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let existing = transaction
            .find::<RoleRow>()
            .filter(RoleRow::ALL_PERMISSIONS.eq(true))
            .exists()
            .await?;
        if existing {
            transaction.rollback().await?;
            return Ok(());
        }
        let now = Timestamp::now();
        let row = RoleRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            name: "admin".to_owned(),
            description: ADMIN_DESCRIPTION.to_owned(),
            all_permissions: true,
            // Quản trị viên phải có yếu tố thứ hai (OWASP ASVS 5.0 V6.3.3, NIST 800-63B-4 AAL2): chưa bật MFA thì
            // role chưa cho permission nào, nhưng vẫn đăng nhập, xem mình, bật MFA được (endpoint chỉ cần đăng nhập).
            requires_mfa: true,
            created_at: now,
            updated_at: now,
        };
        transaction
            .insert(row)
            .on_conflict_do_nothing([RoleRow::TENANT_ID.key(), RoleRow::NAME.key()])
            .exec()
            .await?;
        transaction.commit().await
    }
}

/// ID của role tên `name` của khách `tenant` (lệnh CLI nêu role bằng tên).
pub(crate) async fn role_by_name(
    tenant: &TenantContext,
    name: &str,
) -> Result<Option<Uuid>, Error> {
    Ok(tenant
        .db()
        .read()
        .find::<RoleRow>()
        .filter(RoleRow::NAME.eq(name.trim().to_owned()))
        .one()
        .await?
        .map(|row| row.id))
}
