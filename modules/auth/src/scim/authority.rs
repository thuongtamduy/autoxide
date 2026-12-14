//! Quyền mà dữ liệu SCIM được dùng: quyền LÚC NÀY của người tạo token, người duyệt thành viên hay người bảo lãnh liên
//! kết — kèm điều kiện membership của họ khi có request.

use autoxide_kernel::access::Realm;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::error::ScimError;
use super::{ScimCaller, ScimService};

impl ScimService {
    /// Quyền mà token SCIM của `caller` được dùng: quyền của người tạo token **lúc này** (không
    /// phải lúc tạo token) — người tạo bị hạ quyền thì token hạ theo; bị khoá, bị xoá hay không còn
    /// là nhân sự thì token không cấp, giữ hay gỡ được gì.
    pub(super) async fn authority(
        &self,
        caller: &ScimCaller,
    ) -> Result<autoxide_kernel::access::Principal, ScimError> {
        let (tenant, facts) = (&caller.tenant, Some(&caller.facts));
        Ok(self.authority_at(tenant, Some(caller.created_by), facts, Some(&caller.rail)).await?)
    }

    /// Quyền của người `user_id` khi chịu trách nhiệm cho dữ liệu SCIM (tạo token, đưa người vào nhóm, tạo liên
    /// kết): quyền **lúc này** khi còn hoạt động, là nhân sự và CÒN `auth.scim.manage`; còn lại — kể cả không biết
    /// ai (`None`, dòng trước m0049) — không cấp, giữ hay gỡ được gì (`creator_status = missing_permission`).
    pub(crate) async fn authority_of(
        &self,
        tenant: &TenantContext,
        user_id: Option<Uuid>,
    ) -> Result<autoxide_kernel::access::Principal, autoxide_kernel::error::Error> {
        self.authority_at(tenant, user_id, None, None).await
    }

    /// Như [`Self::authority_of`], trong request có địa chỉ và giờ `facts`: điều kiện membership của người đó áp.
    /// `rail`: rào của khách đã đọc trước (request SCIM, ngoài transaction ghi); `None`: đọc qua cache của rào.
    pub(crate) async fn authority_at(
        &self,
        tenant: &TenantContext,
        user_id: Option<Uuid>,
        facts: Option<&crate::role::conditions::RequestFacts>,
        rail: Option<&crate::guardrail::Allowed>,
    ) -> Result<autoxide_kernel::access::Principal, autoxide_kernel::error::Error> {
        let nobody =
            |id: Uuid| autoxide_kernel::access::Principal::new(id, []).in_tenant(tenant.id());
        let Some(user_id) = user_id else { return Ok(nobody(Uuid::nil())) };
        // Bản vừa commit (`user_principal_for` đọc `read_latest`): gỡ quyền hay khoá người tạo có hiệu lực ngay với
        // request kế tiếp của token.
        let found = self.roles.user_principal_for(tenant, user_id, facts).await?;
        let Some((user, principal)) = found else { return Ok(nobody(user_id)) };
        if !user.is_active() || user.realm != Realm::Staff {
            return Ok(nobody(user_id));
        }
        // Rào quyền của khách cấp trên áp như với phiên của chính người đó, ở MỌI lần dùng: rào đặt hay thu hẹp sau khi
        // tạo token có hiệu lực ngay với request kế tiếp của token (rào chỉ cache vài chục giây, như mọi đường vào).
        let principal = match rail {
            Some(rail) => principal.within(rail.as_deref(), self.roles.catalog()),
            None => self.guardrails.apply(principal).await?,
        };
        Ok(if principal.has(&crate::permissions::SCIM_MANAGE) {
            principal
        } else {
            nobody(user_id)
        })
    }
}
