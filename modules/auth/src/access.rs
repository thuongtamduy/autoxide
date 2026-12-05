//! Bộ xác thực module `auth` công bố cho cả chương trình (`dyn Authenticator`).
//!
//! Header `Authorization: Bearer <token>` mang một trong hai thứ:
//!
//! - **API key** (bắt đầu bằng `axk1_`, key cũ `axk_`): quyền = permission của key ∩ quyền hiện
//!   tại của chủ key;
//! - **access token** của phiên đăng nhập: quyền = permission các role của người dùng.
//!
//! **Khách lấy từ chính credential (bước 33):** access token mang claim `tid`, API key mang
//! ID khách trong chuỗi (`axk1_<ID khách>_…`); credential cấp trước bước 33 (không mang khách)
//! thuộc khách mặc định. Bộ xác thực tìm khách đó qua sổ database rồi mới tra người dùng / bản băm
//! của key ở database của khách — không cần header `Autoxide-Tenant` hay tên miền. Kernel so khách
//! của credential với header / tên miền của request (`tenant_mismatch`, nhân sự nền tảng).

use std::sync::Arc;

use autoxide_kernel::access::{Authenticator, Principal};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::tenancy::{
    DatabaseRegistry, TenantContext, TenantHint, TenantId, ensure_serving,
};

use crate::api_key::{self, ApiKeyService};
use crate::role::RoleService;
use crate::role::conditions::RequestFacts;
use crate::session::{SessionService, bearer_token};

/// Việc chỉ làm được trong phiên đăng nhập, không bằng API key: key bị lộ không được dùng để chiếm
/// tài khoản hay tạo credential mới (API key, token SCIM, nhà cung cấp đăng nhập). Kiểm ở service
/// layer để REST và MCP cùng chặn.
pub(crate) fn require_session(principal: &Principal) -> Result<(), Error> {
    if !principal.is_session() {
        return Err(Error::forbidden(
            "auth.session_required",
            "This action needs you to be signed in with your password; an API key cannot do it.",
        ));
    }
    Ok(())
}

pub(crate) struct RequestAuthenticator {
    pub sessions: Arc<SessionService>,
    /// Máy chủ uỷ quyền OAuth (`None`: tắt): access token `axo1_…` của client MCP.
    pub oauth: Option<Arc<crate::oauth::OAuthService>>,
    pub roles: Arc<RoleService>,
    pub api_keys: Arc<ApiKeyService>,
    /// Sổ database: tìm khách của credential.
    pub databases: DatabaseRegistry,
    /// Uỷ quyền theo cây khách hàng: vào khách con.
    pub delegations: Arc<crate::delegation::DelegationService>,
    /// Quyền vào hỗ trợ của nhân sự nền tảng.
    pub support: Arc<crate::support::SupportService>,
    /// Rào quyền tối đa khách cấp trên đặt (bước 54): áp cho mọi đường vào.
    pub guardrails: Arc<crate::guardrail::GuardrailService>,
    /// Xác nhận lại cho việc nhạy cảm (bước 54 P5): chỉ phiên đăng nhập.
    pub step_up: crate::step_up::StepUpPolicy,
    /// Token "xem như" (bước 54 P13).
    pub view_as: Arc<crate::view_as::ViewAsService>,
}

#[autoxide_kernel::async_trait]
impl Authenticator for RequestAuthenticator {
    // `hint` (tên miền, header) không dùng để định tuyến: khách lấy từ credential; kernel tự so
    // nó với khách của credential sau bước này. Chỉ lấy địa chỉ của request từ nó.
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        hint: &TenantHint,
    ) -> Result<Principal, Error> {
        let token = bearer_token(authorization)?;
        // Địa chỉ và giờ của request: điều kiện trên membership (bước 54 P5).
        let facts = RequestFacts::new(hint.client());
        // Access token OAuth của client MCP: phân luồng theo tiền tố, không bao giờ lẫn với
        // API key hay access token của phiên.
        if token.starts_with(crate::oauth::ACCESS_PREFIX) {
            return match &self.oauth {
                Some(oauth) => oauth.authenticate(token, &self.step_up, &facts).await,
                None => Err(crate::token::invalid_token()),
            };
        }
        if let Some(tenant) = api_key::tenant_of(token)? {
            let tenant = self.tenant(tenant, api_key::invalid_api_key).await?;
            let principal = self.api_keys.authenticate(&tenant, token, &facts).await?;
            return self.guardrails.apply(principal).await;
        }
        // Chữ ký kiểm bằng khoá của khách ghi trong token TRƯỚC khi tra khách: `tid` giả không
        // dò được khách nào tồn tại.
        let verified = self.sessions.verify_access(token)?;
        let (tenant, user_id) = (verified.tenant, verified.user);
        let tenant = self.tenant(tenant, crate::token::invalid_token).await?;
        // Token "xem như": quyền của người bị xem, chỉ đọc, mang người xem — không bao giờ đi đường phiên thường.
        if let Some(claim) = verified.view_as {
            let principal = self.view_as.authenticate(&tenant, user_id, claim, &facts).await?;
            return self.guardrails.apply(principal).await;
        }
        // Dòng người dùng, quyền và phiên còn sống đọc trong một câu. Token cũ không mang phiên (`sid`) thì chỉ kiểm
        // người dùng, như trước.
        let (user, principal, live) = match verified.session {
            Some(session) => self
                .roles
                .session_principal(&tenant, user_id, session, &facts)
                .await?
                .ok_or_else(crate::token::invalid_token)?,
            None => {
                let (user, principal) = self
                    .roles
                    .user_principal_at(&tenant, user_id, &facts)
                    .await?
                    .ok_or_else(crate::token::invalid_token)?;
                (user, principal, true)
            }
        };
        // Tài khoản bị khoá báo `user_disabled` trước: khoá cũng thu hồi mọi phiên, nhưng lý do
        // đúng cho client là "bị khoá", không phải "phiên đã kết thúc".
        if !user.is_active() {
            return Err(crate::user::user_disabled());
        }
        if !live {
            return Err(crate::token::session_ended());
        }
        // Người mua: chỉ là tài khoản của khách, không permission nào.
        if user.realm == autoxide_kernel::access::Realm::Customer {
            return Ok(Principal::customer(user.id).in_tenant(tenant.id()));
        }
        let principal = self
            .step_up
            .apply(&tenant, principal, verified.authenticated_at, verified.multi_factor)
            .await?;
        self.guardrails.apply(principal).await
    }

    async fn enter(
        &self,
        principal: &Principal,
        target: &TenantContext,
        hint: &TenantHint,
    ) -> Result<Option<Principal>, Error> {
        // Phiên "xem như" chỉ ở đúng khách của nó: không đi tiếp sang khách khác bằng quyền của người bị xem.
        if principal.viewer().is_some() {
            return Ok(None);
        }
        let facts = RequestFacts::new(hint.client());
        // Người từ khách khác vào cũng bị rào của khách được vào.
        let entered = match self.delegations.enter(principal, target, &facts).await? {
            Some(entered) => Some(entered),
            None => self.support.enter(principal, target, &facts).await?,
        };
        // Lần xác thực của phiên đi theo người vào khách khác; chính sách step-up là bản CHẶT HƠN của khách nhà và
        // khách được vào — không bên nào hạ được mức bảo vệ bên kia đặt.
        let entered = match (entered, principal.step_up()) {
            (Some(entered), Some(home)) => {
                let entered = self
                    .step_up
                    .apply(target, entered, home.authenticated_at, home.multi_factor)
                    .await?;
                let policy =
                    entered.step_up().map_or_else(|| home.clone(), |there| there.strictest(&home));
                Some(entered.with_step_up(policy))
            }
            (entered, _) => entered,
        };
        match entered {
            Some(entered) => Ok(Some(self.guardrails.apply(entered).await?)),
            None => Ok(None),
        }
    }

    // Nhân sự nền tảng chỉ vào dữ liệu khách bằng lần cấp có thời hạn.
    fn decides_entry(&self) -> bool {
        true
    }

    // Người dùng bị khoá, người mua (không permission) hay không có: `None`.
    async fn principal_of(
        &self,
        tenant: &TenantContext,
        user_id: uuid::Uuid,
    ) -> Result<Option<Principal>, Error> {
        self.background_principal(tenant, user_id, None).await
    }

    // Luật tự động chạy thay người dùng: khung giờ của membership có điều kiện xét theo lúc chạy (dải IP không — việc
    // chạy ngầm không có địa chỉ máy khách); ngoài giờ thì không có permission của nút đó.
    async fn acting_principal_of(
        &self,
        tenant: &TenantContext,
        user_id: uuid::Uuid,
    ) -> Result<Option<Principal>, Error> {
        self.background_principal(tenant, user_id, Some(&RequestFacts::background())).await
    }

    // API key thu hồi thì dòng bị xoá: còn dòng key là chưa thu hồi; không thấy thì xem bảng grant OAuth; không thấy
    // cả hai: đã thu hồi. Hết hạn không tính là thu hồi (như luật tự động hoá vẫn chạy khi grant chỉ hết hạn).
    async fn credential_active(
        &self,
        tenant: &TenantContext,
        credential: uuid::Uuid,
    ) -> Result<bool, Error> {
        if api_key::exists(tenant, credential).await? {
            return Ok(true);
        }
        Ok(crate::oauth::grant_active(tenant, credential).await?.unwrap_or(false))
    }

    // Role của khách: đọc qua handle của khách (tự lọc `tenant_id`), nên ID bịa hay role của khách khác là `false`.
    async fn role_exists(
        &self,
        tenant: &TenantContext,
        role: uuid::Uuid,
    ) -> Result<Option<bool>, Error> {
        Ok(Some(crate::role::role_grants(tenant, &[role]).await?.contains_key(&role)))
    }
}

impl RequestAuthenticator {
    /// Khách `id` ghi trong credential. Không có → `invalid` (như credential sai: không lộ khách
    /// nào tồn tại). Tạm khoá / bảo trì → `tenant_suspended` / `tenant_maintenance` như mọi
    /// request tới khách đó: client giữ credential và thử lại, thay vì tưởng credential hỏng.
    async fn tenant(&self, id: TenantId, invalid: fn() -> Error) -> Result<TenantContext, Error> {
        let tenant = match self.databases.tenant(id).await {
            Ok(tenant) => tenant,
            Err(error) if error.kind() == ErrorKind::NotFound => return Err(invalid()),
            Err(error) => return Err(error),
        };
        ensure_serving(&tenant)?;
        Ok(tenant)
    }
}

impl RequestAuthenticator {
    /// Quyền của người dùng ngoài request: `facts` `None` — quyền thường trực (điều kiện membership coi như thoả);
    /// có `facts` — xét điều kiện theo đó.
    async fn background_principal(
        &self,
        tenant: &TenantContext,
        user_id: uuid::Uuid,
        facts: Option<&RequestFacts>,
    ) -> Result<Option<Principal>, Error> {
        let found = match facts {
            Some(facts) => self.roles.user_principal_at(tenant, user_id, facts).await?,
            None => self.roles.user_principal(tenant, user_id).await?,
        };
        let principal = found.and_then(|(user, principal)| {
            (user.is_active() && user.realm != autoxide_kernel::access::Realm::Customer)
                .then_some(principal)
        });
        match principal {
            Some(principal) => {
                let principal = self.guardrails.apply(principal).await?;
                Ok(Some(self.step_up.marked_only(tenant, principal).await?))
            }
            None => Ok(None),
        }
    }
}
