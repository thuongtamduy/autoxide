//! Vai "người cấu hình" của nhà cung cấp đăng nhập ngoài: nhà cung cấp chỉ tự gộp vào tài khoản có sẵn, hay trao role
//! mặc định, trong giới hạn quyền LÂU DÀI hiện tại của người đã cấu hình nó.

use autoxide_kernel::access::{Principal, Realm};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::OidcService;
use super::provider::Provider;

/// Khoá dòng người sắp thành người cấu hình (`principal`) tới hết `transaction`, trước dòng nhà cung cấp: khoá tài khoản hay đặt
/// lại mật khẩu xong trước thì không lưu; xong sau thì thấy vai vừa ghi và bỏ nó (`forget_configurer_in`).
pub(super) async fn lock_configurer(
    transaction: &TenantTx,
    principal: &Principal,
) -> Result<(), Error> {
    if !crate::session::lock_grant(transaction, principal.user_id(), None).await?
        || (principal.session_id().is_some()
            && !crate::session::session_live_in(transaction, principal).await?)
    {
        return Err(crate::token::session_ended());
    }
    Ok(())
}

impl OidcService {
    /// Người cấu hình nhà cung cấp `provider` có mọi permission của tài khoản `user` không. Người
    /// mua không có permission; tài khoản nhân sự không có permission nào thì luôn được.
    pub(super) async fn configurer_covers(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
        user: &crate::api::User,
    ) -> Result<bool, Error> {
        if user.realm == Realm::EndUser {
            return Ok(true);
        }
        // Bản vừa commit cho mọi phần đọc dẫn tới quyết định gộp tài khoản (một lần ghi): bản sao trễ có thể chưa thấy
        // role vừa gán cho tài khoản đích, hay phạm vi / role vừa đổi.
        let latest = tenant.db().read_latest();
        let target = self.roles.principal_on(&latest, tenant, user.id).await?;
        if !target.has_all_permissions() && target.permissions().is_empty() {
            return Ok(true);
        }
        let Some(configured_by) = provider.configured_by else { return Ok(false) };
        let Some((by, actor)) = self.configurer(tenant, configured_by).await? else {
            return Ok(false);
        };
        // Người cấu hình phải còn hoạt động, là nhân sự và CÒN `auth.oidc.manage` lúc dùng: mất quyền
        // quản lý nhà cung cấp thì nhà cung cấp không tự gộp vào tài khoản có quyền nào.
        if !by.is_active()
            || by.realm != Realm::Staff
            || !actor.has(&crate::permissions::OIDC_MANAGE)
        {
            return Ok(false);
        }
        // So cả phạm vi (nút, độ sâu) của từng grant, không chỉ tên permission: người có `orders.read` ở một chi nhánh
        // không "bao" người có nó ở cả khách. Thêm luật "giữ được" của membership như SCIM (`require_creator_covers`):
        // người cấu hình phải cấp được từng (nút, role) tài khoản đang giữ — luật đó còn kiểm role `admin` chỉ người toàn
        // quyền mới cấp được. Lệnh cấm của tài khoản đích chỉ làm nó yếu đi, không cần bao.
        if !crate::role::covers_all(&latest, tenant, self.roles.catalog(), &actor, &target).await? {
            return Ok(false);
        }
        use crate::role::entity::UserRoleRow;
        let root = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
        let held: Vec<(Uuid, Uuid)> = latest
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(user.id))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.org_id.unwrap_or(root), row.role_id))
            .collect();
        for (org_id, role_id) in held {
            let roles = std::collections::BTreeSet::from([role_id]);
            let problems = crate::role::grant_problems(
                &latest,
                tenant,
                self.roles.catalog(),
                &actor,
                "",
                org_id,
                &roles,
            )
            .await?;
            // Membership ở nút / role không còn (`unknown`) không cho quyền gì: không cản việc gộp.
            if problems.iter().any(|problem| problem.code != "unknown") {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Người cấu hình `user_id` và quyền LÂU DÀI của họ (bỏ role đủ điều kiện, kể cả đang kích hoạt): nhà cung cấp
    /// đăng nhập gộp tài khoản và trao role mặc định mãi về sau, nên không dựa trên quyền tạm của người cấu hình
    /// (như luật nhóm SCIM). Đọc bản vừa commit: quyết định dẫn tới lần ghi (gộp tài khoản, trao role) không dựa trên
    /// bản sao còn thấy người cấu hình giữ quyền vừa bị gỡ hay chưa bị khoá. Phần so phạm vi role ở bên gọi
    /// (`covers_all`, `grant_problems`) cũng đọc `read_latest()`.
    async fn configurer(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<(crate::api::User, autoxide_kernel::access::Principal)>, Error> {
        let Some((user, _)) = self.roles.user_principal_for(tenant, user_id, None).await? else {
            return Ok(None);
        };
        let latest = tenant.db().read_latest();
        let principal = self.roles.lasting_principal_on(&latest, tenant, user_id).await?;
        // Rào quyền của khách cấp trên áp ở mỗi lần dùng, như với phiên của người cấu hình: rào đặt sau khi cấu hình nhà
        // cung cấp vẫn cắt quyền nó trao.
        let principal = self.guardrails.apply(principal).await?;
        Ok(Some((user, principal)))
    }

    /// Người cấu hình nhà cung cấp `provider` hiện tại còn trao được role mặc định của nó không; không
    /// thì 403 `auth.oidc_default_role_unavailable`.
    pub(super) async fn require_configurer_grants_default(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
    ) -> Result<(), Error> {
        let refused = || {
            Error::forbidden(
                "auth.oidc_default_role_unavailable",
                "This sign-in provider gives new accounts a role that the person who configured it \
                 cannot give now. Ask an administrator to save the sign-in provider's settings again.",
            )
        };
        let (Some(role), Some(configured_by)) = (provider.default_role_id, provider.configured_by)
        else {
            return Err(refused());
        };
        let Some((by, actor)) = self.configurer(tenant, configured_by).await? else {
            return Err(refused());
        };
        if !by.is_active()
            || by.realm != Realm::Staff
            || !actor.has(&crate::permissions::OIDC_MANAGE)
        {
            return Err(refused());
        }
        let org = provider
            .default_org_id
            .unwrap_or_else(|| autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid());
        let roles = std::collections::BTreeSet::from([role]);
        let latest = tenant.db().read_latest();
        let problems = crate::role::grant_problems(
            &latest,
            tenant,
            self.roles.catalog(),
            &actor,
            "",
            org,
            &roles,
        )
        .await?;
        if !problems.is_empty() {
            tracing::info!(provider_id = %provider.id, "sign-up refused: configurer cannot give the default role");
            return Err(refused());
        }
        Ok(())
    }
}
