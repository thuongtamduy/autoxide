//! Bộ xác thực module `auth` công bố cho cả chương trình (`dyn Authenticator`).
//!
//! Header `Authorization: Bearer <token>` mang một trong hai thứ:
//!
//! - **API key** (bắt đầu bằng `axk1_`): quyền = permission của key ∩ quyền hiện
//!   tại của chủ key;
//! - **access token** của phiên đăng nhập: quyền = permission các role của người dùng.
//!
//! **Khách lấy từ chính credential:** access token mang claim `tid`, API key mang
//! ID khách trong chuỗi (`axk1_<ID khách>_…`). Bộ xác thực tìm khách đó qua sổ database rồi mới tra
//! người dùng / bản băm của key ở database của khách — không cần header `Autoxide-Tenant` hay tên
//! miền. Kernel so khách của credential với header / tên miền của request (`tenant_mismatch`, nhân
//! sự nền tảng).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::tenancy::{TenantHint, ensure_serving};

use crate::api_key::{self, ApiKeyService};
use crate::role::RoleService;
use crate::role::conditions::RequestFacts;
use crate::session::{SessionService, bearer_token};

/// Việc chỉ làm được trong phiên đăng nhập, không bằng API key: key bị lộ không được dùng để chiếm
/// tài khoản hay tạo credential mới (API key, token SCIM, nhà cung cấp đăng nhập). Kiểm ở service
/// layer để REST và MCP cùng chặn.
pub(crate) fn require_session(principal: &Principal) -> Result<(), Error> {
    if !principal.is_session() {
        return Err(session_required());
    }
    Ok(())
}

pub(crate) fn session_required() -> Error {
    Error::forbidden(
        "auth.session_required",
        "This action needs you to be signed in with your password; an API key cannot do it.",
    )
}

/// Việc tạo ra thứ sống bằng quyền LÚC NÀY của chính người làm ở khách này (token SCIM, lời mời, bảo lãnh thành viên
/// SCIM): người vào khách bằng uỷ quyền của khách cha hay lần cấp hỗ trợ không có tài khoản ở đây, nên thứ họ tạo không
/// bao giờ dùng được — từ chối ngay với lý do rõ. Lệnh của agent: người duyệt cũng phải là người của khách này. Kiểm ở
/// service layer để REST và MCP cùng chặn.
pub(crate) fn require_home_account(principal: &Principal) -> Result<(), Error> {
    principal.each_behind(|who| {
        if is_home(who) {
            return Ok(());
        }
        Err(Error::forbidden(
            "auth.home_account_required",
            "Only a staff account of this tenant can do this; you entered it through a delegation or support \
             access. Sign in with an account of this tenant.",
        ))
    })
}

/// Người của chính khách này, vào thẳng (không qua uỷ quyền, hỗ trợ hay "vào khách" của nhân sự nền tảng).
pub(crate) fn is_home(principal: &Principal) -> bool {
    principal.access() == autoxide_kernel::access::AccessPath::Direct
        && principal.operator_from().is_none()
}

pub(crate) struct RequestAuthenticator {
    pub sessions: Arc<SessionService>,
    /// Máy chủ uỷ quyền OAuth (`None`: tắt): access token `axo1_…` của client MCP.
    pub oauth: Option<Arc<crate::oauth::OAuthService>>,
    pub roles: Arc<RoleService>,
    pub api_keys: Arc<ApiKeyService>,
    /// Sổ database: tìm khách của credential.
    pub tenants: TenantDirectory,
    /// Uỷ quyền theo cây khách hàng: vào khách con.
    pub delegations: Arc<crate::delegation::DelegationService>,
    /// Quyền vào hỗ trợ của nhân sự nền tảng.
    pub support: Arc<crate::support::SupportService>,
    /// Rào quyền tối đa khách cấp trên đặt: áp cho mọi đường vào.
    pub guardrails: Arc<crate::guardrail::GuardrailService>,
    /// Xác nhận lại cho việc nhạy cảm: chỉ phiên đăng nhập.
    pub step_up: crate::step_up::StepUpPolicy,
    /// Token "xem như".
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
        // Địa chỉ và giờ của request: điều kiện trên membership.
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
        let verified = self.sessions.verify_access(token).await?;
        let (tenant, user_id) = (verified.tenant, verified.user);
        let tenant = self.tenant(tenant, crate::token::invalid_token).await?;
        // Token "xem như": quyền của người bị xem, chỉ đọc, mang người xem — không bao giờ đi đường phiên thường.
        if let Some(claim) = verified.view_as {
            let principal = self.view_as.authenticate(&tenant, user_id, claim, &facts).await?;
            return self.guardrails.apply(principal).await;
        }
        // Dòng người dùng, quyền và phiên còn sống đọc trong một câu. Token thường luôn mang phiên (`sid`,
        // `token::verify` từ chối token thiếu nó).
        let session = verified.session.ok_or_else(crate::token::invalid_token)?;
        let (user, principal, live) = self
            .roles
            .session_principal(&tenant, user_id, session, &facts)
            .await?
            .ok_or_else(crate::token::invalid_token)?;
        // Tài khoản bị khoá báo `user_disabled` trước: khoá cũng thu hồi mọi phiên, nhưng lý do
        // đúng cho client là "bị khoá", không phải "phiên đã kết thúc".
        if !user.is_active() {
            return Err(crate::user::user_disabled());
        }
        if !live {
            return Err(crate::token::session_ended());
        }
        // Người dùng cuối: chỉ là tài khoản của khách, không permission nào.
        if user.realm == autoxide_kernel::access::Realm::EndUser {
            // Mang phiên như nhân sự: việc trao cửa vào bền (tự liên kết nhà cung cấp đăng nhập) kiểm phiên còn sống.
            return Ok(Principal::end_user(user.id).in_tenant(tenant.id()).with_session(session));
        }
        // Gắn phiên: việc trao quyền bền (duyệt client OAuth) kiểm lại trong transaction ghi rằng phiên chưa bị kết
        // thúc (đổi mật khẩu, đăng xuất) giữa lúc xác thực và lúc ghi.
        let principal = principal.with_session(session);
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

    // Người dùng bị khoá, người dùng cuối (không permission) hay không có: `None`.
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
    // Gói của khách bỏ `auth.api_keys` thì mọi key ngừng như khi xác thực request (`ApiKeyService::authenticate`):
    // thứ chạy thay key cũng dừng; gói có lại thì chạy lại.
    async fn credential_active(
        &self,
        tenant: &TenantContext,
        credential: uuid::Uuid,
    ) -> Result<bool, Error> {
        if api_key::exists(tenant, credential).await? {
            return self
                .roles
                .entitlements()
                .has_feature(tenant.id(), &api_key::API_KEYS_FEATURE)
                .await;
        }
        Ok(crate::oauth::grant_active(tenant, credential).await?.unwrap_or(false))
    }

    // Phiên còn sống với việc chạy nền: họ refresh token còn token chưa dùng, chưa thu hồi. Đăng xuất, "đăng xuất mọi
    // nơi", đổi mật khẩu, khoá tài khoản thu hồi họ → `false`. Chỉ HẾT HẠN thì vẫn `true` (như credential: việc chạy
    // tiếp trong lúc người đó không làm gì). Bản vừa commit: lần đăng xuất vừa ghi dừng việc ở lần kiểm kế tiếp.
    async fn session_active(
        &self,
        tenant: &TenantContext,
        user_id: uuid::Uuid,
        session: uuid::Uuid,
    ) -> Result<bool, Error> {
        crate::session::session_not_ended(tenant, user_id, session).await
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
        let tenant =
            match self.tenants.open_other_tenant(id, &crate::cross_tenant::CREDENTIAL_TENANT).await
            {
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
        // Bản vừa commit: tài khoản bị khoá hay hạ quyền ngay trước lần chạy phải có hiệu lực ở chính lần chạy đó.
        let found = self.roles.user_principal_for(tenant, user_id, facts).await?;
        let principal = found.and_then(|(user, principal)| {
            (user.is_active() && user.realm != autoxide_kernel::access::Realm::EndUser)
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
