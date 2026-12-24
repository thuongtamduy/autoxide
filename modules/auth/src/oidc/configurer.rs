//! Vai "người cấu hình" của nhà cung cấp đăng nhập ngoài: người đã đặt nơi phát danh tính của nó (`issuer`, `client_id`) hay
//! xác nhận rõ ràng nơi đó. Nhà cung cấp chỉ tự gộp vào tài khoản có sẵn, mở tài khoản bằng liên kết tự gộp, hay trao role
//! mặc định, trong giới hạn quyền LÂU DÀI hiện tại của người đó.

use autoxide_kernel::access::{Principal, Realm};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgTree, TenantContext};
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
    /// Người cấu hình nhà cung cấp `provider` có mọi quyền của tài khoản `user` không: quyền ở khách này (tính cả role chỉ đủ
    /// điều kiện, role chờ MFA) và quyền vào khách khác (uỷ quyền theo role đang giữ, lần cấp hỗ trợ còn hạn). Người mua không
    /// có permission; tài khoản nhân sự không giữ role nào cho quyền gì thì luôn được.
    pub(super) async fn configurer_covers(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
        user: &crate::api::User,
    ) -> Result<bool, Error> {
        // Người bảo lãnh nơi phát mở tài khoản của chính mình: không ai khác bị ảnh hưởng.
        if user.realm == Realm::EndUser || provider.configured_by == Some(user.id) {
            return Ok(true);
        }
        // Bản vừa commit cho mọi phần đọc dẫn tới quyết định gộp tài khoản hay mở phiên: bản sao trễ có thể chưa thấy
        // role vừa gán cho tài khoản đích, hay phạm vi / role vừa đổi.
        let latest = tenant.db().read_latest();
        use crate::role::entity::UserRoleRow;
        let root = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
        let mut held: Vec<(Uuid, Uuid)> = latest
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(user.id))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.org_id.unwrap_or(root), row.role_id))
            .collect();
        // Lần cấp hỗ trợ trao role của khách nền tảng cho đúng người này, dù họ không giữ role đó.
        if tenant.is_platform() {
            held.extend(
                crate::support::live_roles(&latest, user.id)
                    .await?
                    .into_iter()
                    .map(|id| (root, id)),
            );
        }
        // Role không cấp gì (kể cả role chỉ cấm) thì không có gì để bao. Xét từng role, không xét tổng: role bị role khác cấm
        // hết ở khách này vẫn có thể mở quyền ở khách con.
        let ids: Vec<Uuid> = held.iter().map(|(_, role)| *role).collect();
        let grants = crate::role::role_grants(tenant, &ids).await?;
        held.retain(|(_, role)| {
            grants.get(role).is_some_and(|(all, rules)| *all || !rules.grants.is_empty())
        });
        if held.is_empty() {
            return Ok(true);
        }
        let Some(configured_by) = provider.configured_by else { return Ok(false) };
        let Some((by, lasting)) = self.configurer(tenant, configured_by).await? else {
            return Ok(false);
        };
        // Người cấu hình phải còn hoạt động, là nhân sự và CÒN `auth.oidc.manage` lúc dùng: mất quyền
        // quản lý nhà cung cấp thì nhà cung cấp không tự mở tài khoản có quyền nào. Xét trước rào của khách cấp trên: rào thu
        // cả quyền của tài khoản đích như nhau, và khách bị rào thì không còn ai trong khách xác nhận lại được.
        if !by.is_active()
            || by.realm != Realm::Staff
            || !lasting.has(&crate::permissions::OIDC_MANAGE)
        {
            return Ok(false);
        }
        let actor = self.guardrails.apply(lasting).await?;
        // So cả phạm vi (nút, độ sâu) của từng grant, không chỉ tên permission: người có `orders.read` ở một chi nhánh
        // không "bao" người có nó ở cả khách. Thêm luật "giữ được" của membership như SCIM (`require_creator_covers`):
        // người cấu hình phải cấp được từng (nút, role) tài khoản đang giữ — luật đó còn kiểm role `admin` chỉ người toàn
        // quyền mới cấp được. Lệnh cấm của tài khoản đích chỉ làm nó yếu đi, không cần bao.
        let target = self.roles.principal_on(&latest, tenant, user.id).await?;
        if !crate::role::covers_all(&latest, tenant, self.roles.catalog(), &actor, &target).await? {
            return Ok(false);
        }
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
            // Membership ở nút / role không còn (`unknown`) không cho quyền gì: không cản.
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
    ///
    /// Chưa qua rào quyền của khách cấp trên: bên gọi áp rào ở mỗi lần dùng, như với phiên của người cấu hình — rào đặt sau
    /// khi cấu hình nhà cung cấp vẫn cắt quyền nó trao.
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
        Ok(Some((user, principal)))
    }

    /// Người cấu hình nhà cung cấp `provider` hiện tại còn trao được role mặc định của nó không; không
    /// thì 403 `auth.oidc_default_role_unavailable`.
    pub(super) async fn require_configurer_grants_default(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
    ) -> Result<(), Error> {
        let (Some(role), Some(configured_by)) = (provider.default_role_id, provider.configured_by)
        else {
            return Err(default_role_unavailable());
        };
        let Some((by, lasting)) = self.configurer(tenant, configured_by).await? else {
            return Err(default_role_unavailable());
        };
        let actor = self.guardrails.apply(lasting).await?;
        if !by.is_active()
            || by.realm != Realm::Staff
            || !actor.has(&crate::permissions::OIDC_MANAGE)
        {
            return Err(default_role_unavailable());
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
        // Nút mặc định ngừng hoạt động: không tạo membership ở đó, như khi gán tay.
        let unit = autoxide_kernel::tenancy::OrgId::from_uuid(org);
        match OrgTree::ensure_writable_unlocked(&latest, tenant.id(), unit).await {
            Ok(()) => {}
            Err(error) if error.code() == "org_frozen" => return Err(default_role_unavailable()),
            Err(error) => return Err(error),
        }
        if !problems.is_empty() {
            tracing::info!(provider_id = %provider.id, "sign-up refused: configurer cannot give the default role");
            return Err(default_role_unavailable());
        }
        Ok(())
    }
}

/// Người bảo lãnh không trao được role mặc định, hay nút của nó đã ngừng hoạt động: không tạo tài khoản.
pub(super) fn default_role_unavailable() -> Error {
    Error::forbidden(
        "auth.oidc_default_role_unavailable",
        "This sign-in provider gives new accounts a role that the person who answers for it \
         cannot give now. Ask an administrator to confirm the provider (`confirm_source`).",
    )
}
