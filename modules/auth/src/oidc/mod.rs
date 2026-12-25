//! Đăng nhập qua nhà cung cấp danh tính: Google, Microsoft Entra, GitHub (OAuth 2.0)
//! và một issuer OpenID Connect bất kỳ, mỗi khách tự khai của mình. Core chỉ có API nên trình
//! duyệt do giao diện điều khiển:
//!
//! 1. `start`: sinh `state` (token một lần của kernel — tra bằng bản băm, không so chuỗi), `nonce`
//!    và PKCE `code_verifier` (S256). `nonce`, `code_verifier`, `redirect_uri` lưu MÃ HOÁ (AEAD)
//!    trong dòng token, không bao giờ ra khỏi máy chủ; giao diện nhận `authorization_url`.
//! 2. Nhà cung cấp quay về `redirect_uri` của giao diện với `code` + `state`.
//! 3. `callback`: dùng `state` một lần, đổi `code` lấy token (gửi `code_verifier`), kiểm `id_token`
//!    bằng JWKS ([`jwt`]); GitHub không có `id_token`: đọc API `/user` và `/user/emails`.
//! 4. Liên kết tài khoản chỉ khi email đã xác minh ở CẢ HAI phía (chặn chiếm tài khoản dựng sẵn);
//!    tài khoản mới chỉ khi nhà cung cấp cho đăng ký và đăng ký đang mở. MFA của Autoxide vẫn áp
//!    dụng: kết quả như `POST /login`.
//!
//! Gọi nhà cung cấp luôn ở NGOÀI transaction ghi; gọi xong mới mở transaction tạo liên kết.

mod client;
mod configurer;
#[cfg(test)]
mod configurer_tests;
mod exchange;
pub(crate) mod identity;
mod jwt;
pub(crate) mod provider;
mod provider_defaults;
mod provider_fields;
#[cfg(test)]
mod registration_tests;
pub(crate) mod source;
#[cfg(test)]
mod source_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod unlink_tests;

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::time::Duration;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Realm;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::secret::{SecretKey, random_token};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::link_token;
use autoxide_kernel::unstable::tokens::OneTimeTokens;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(crate) use self::client::OidcClient;
use self::identity::{External, Identity};
pub(crate) use self::provider::{Kind, Provider, ProviderService};
use self::source::Source;
use crate::events;
use crate::session::{LoginOutcome, SessionService};
use crate::user::{NewUser, UserService};

/// `purpose` của token `state` trong `auth_tokens`.
const PURPOSE: &str = "oidc_state";
/// Mục đích của lớp mã hoá cho dữ liệu của `state`.
const STATE_PURPOSE: &str = "auth.oidc_state";
/// Hạn của một lượt đăng nhập, giây.
pub(crate) const STATE_TTL_SECONDS: u64 = 600;

const GITHUB_WEB: &str = "https://github.com";

fn tokens() -> OneTimeTokens {
    OneTimeTokens::new("auth")
}

/// Dữ liệu của một lượt, lưu mã hoá trong dòng token.
#[derive(Serialize, Deserialize)]
struct StateData {
    nonce: String,
    verifier: String,
    redirect_uri: String,
    /// Lượt liên kết từ phần tài khoản (`/me/identities/{slug}/start`): người đang đăng nhập.
    link_user_id: Option<Uuid>,
    /// Bản băm của `browser_secret` khi giao diện xin gắn lượt vào trình duyệt đang dùng.
    /// Lượt mở trước khi có trường này: vắng.
    #[serde(default)]
    browser: Option<String>,
    /// Nơi phát danh tính lúc mở lượt: nhà cung cấp đổi sang nơi khác thì lượt hết hiệu lực.
    source: Source,
}

/// Lượt vừa mở.
pub(crate) struct Started {
    pub authorization_url: String,
    pub expires_in: u64,
    /// Chỉ khi xin gắn trình duyệt: gửi lại ở callback.
    pub browser_secret: Option<String>,
}

/// Liên kết kèm nhà cung cấp, cho danh sách của người dùng.
pub(crate) struct LinkedIdentity {
    pub identity: Identity,
    pub provider_slug: String,
    pub provider_name: String,
    pub provider_kind: String,
}

pub(crate) struct OidcService {
    /// `AUTOXIDE_AUTH_OIDC`: tắt thì mọi endpoint đăng nhập trả `auth.oidc_disabled`.
    pub enabled: bool,
    pub providers: ProviderService,
    pub client: OidcClient,
    pub users: Arc<UserService>,
    /// Quyền của người cấu hình nhà cung cấp, so với tài khoản trước khi tự liên kết theo email.
    pub roles: Arc<crate::role::RoleService>,
    /// Rào quyền khách cấp trên đặt: áp cho quyền của người cấu hình ở mỗi lần dùng.
    pub guardrails: Arc<crate::guardrail::GuardrailService>,
    pub sessions: Arc<SessionService>,
    pub outbox: Outbox,
    pub secrets: SecretKey,
    pub tenants: TenantDirectory,
    pub orgs: Option<Arc<dyn autoxide_organizations::api::OrgDirectory>>,
    pub entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    /// `AUTOXIDE_AUTH_SELF_REGISTRATION`.
    pub self_registration: bool,
}

impl OidcService {
    pub(crate) fn require_enabled(&self) -> Result<(), Error> {
        if self.enabled {
            Ok(())
        } else {
            Err(Error::not_found(
                "auth.oidc_disabled",
                "Signing in with an outside provider is not turned on on this server \
                 (AUTOXIDE_AUTH_OIDC).",
            ))
        }
    }

    /// Nhà cung cấp đang bật của khách, cho nút "Đăng nhập bằng …" của giao diện.
    pub(crate) async fn public_providers(
        &self,
        tenant: &TenantContext,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<Provider>, Error> {
        self.require_enabled()?;
        self.providers.page(tenant, true, page).await
    }

    /// Mở lượt đăng nhập (hay liên kết, khi `link_user_id`) với nhà cung cấp `slug`. `bind_browser` (mặc định bật ở
    /// REST): sinh `browser_secret` mà callback phải gửi lại — `state` và `code` lộ ra ngoài (log, lịch sử trình duyệt)
    /// không đủ để kết thúc lượt ở nơi khác.
    pub(crate) async fn start(
        &self,
        tenant: &TenantContext,
        slug: &str,
        redirect_uri: &str,
        link_user_id: Option<Uuid>,
        bind_browser: bool,
    ) -> Result<Started, Error> {
        self.require_enabled()?;
        let provider = self.providers.enabled_by_slug(tenant, slug).await?;
        // So khớp đúng từng ký tự: không so tiền tố (`https://app.example.com.evil.com`).
        if !provider.redirect_uris().iter().any(|allowed| allowed == redirect_uri) {
            return Err(Error::new(
                autoxide_kernel::error::ErrorKind::Validation,
                "auth.oidc_redirect_not_allowed",
                "The return address `{redirect_uri}` is not in the list of this provider.",
            )
            .with_param("redirect_uri", redirect_uri));
        }
        let authorize = match (provider.kind(), provider.issuer.as_deref()) {
            (Kind::Github, base) => format!("{}/login/oauth/authorize", github_web(base)),
            (_, Some(issuer)) => {
                self.client.discovery(issuer).await?.authorization_endpoint.clone()
            }
            (_, None) => return Err(Error::internal("an OIDC provider has no issuer")),
        };
        let mut url = self.client.check_url(&authorize).map_err(|problem| {
            tracing::warn!(provider_id = %provider.id, why = ?problem, "authorization endpoint refused");
            client::unavailable()
        })?;
        let browser_secret = if bind_browser { Some(random_token(32)?) } else { None };
        let data = StateData {
            nonce: random_token(32)?,
            verifier: random_token(32)?,
            redirect_uri: redirect_uri.to_owned(),
            link_user_id,
            browser: browser_secret.as_deref().map(autoxide_kernel::secret::sha256),
            source: Source::of(&provider),
        };
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(data.verifier.as_bytes()));
        let plain = serde_json::to_string(&data).map_err(Error::internal)?;
        let sealer = self.secrets.sealer().await?;
        let row = provider.id.to_string();
        let sealed = sealer.seal(tenant.id(), STATE_PURPOSE, &row, plain.as_bytes())?;
        let ttl = Duration::from_secs(i64::try_from(STATE_TTL_SECONDS).unwrap_or(600));
        let transaction = tenant.db().begin_write().await?;
        let issued =
            tokens().issue(&transaction, tenant, PURPOSE, &row, Some(&sealed), ttl).await?;
        transaction.commit().await?;
        let state = link_token(tenant, &issued.token);
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &provider.client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", &provider.scopes)
            .append_pair("state", &state)
            .append_pair("nonce", &data.nonce)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(Started {
            authorization_url: url.to_string(),
            expires_in: STATE_TTL_SECONDS,
            browser_secret,
        })
    }

    /// Kết thúc lượt đăng nhập: trả khách (lấy từ `state`) và kết quả như `/login`.
    pub(crate) async fn callback(
        &self,
        request: Option<&TenantContext>,
        slug: &str,
        code: &str,
        state: &str,
        browser_secret: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<(TenantContext, LoginOutcome), Error> {
        self.require_enabled()?;
        let (tenant, provider, data) =
            self.take_state(request, slug, code, state, browser_secret).await?;
        if data.link_user_id.is_some() {
            return Err(state_invalid());
        }
        let external = self.identify(&tenant, &provider, code, &data).await?;
        let user_id = self.resolve_user(&tenant, &provider, &external).await?;
        let outcome = self
            .sessions
            .login_with_identity(&tenant, user_id, data.source, &external.subject, user_agent)
            .await?;
        Ok((tenant, outcome))
    }

    /// Kết thúc lượt liên kết của người đang đăng nhập (`principal`, phiên của họ) ở khách `tenant`.
    pub(crate) async fn link_callback(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        slug: &str,
        code: &str,
        state: &str,
        browser_secret: Option<&str>,
    ) -> Result<LinkedIdentity, Error> {
        self.require_enabled()?;
        let (tenant, provider, data) =
            self.take_state(Some(tenant), slug, code, state, browser_secret).await?;
        let user_id = principal.user_id();
        if data.link_user_id != Some(user_id) {
            return Err(state_invalid());
        }
        let external = self.identify(&tenant, &provider, code, &data).await?;
        self.check_domain(&provider, &external)?;
        let identity = match identity::find(&tenant, &data.source, &external.subject).await? {
            Some(found) if found.user_id == user_id && found.by_owner => found,
            Some(found) if found.user_id != user_id => return Err(identity::taken()),
            // Chưa có, hay có mà do tự gộp: chủ tài khoản vừa tự gắn nó.
            found => {
                let kept = found.map(|found| found.id);
                self.link_as_owner(&tenant, principal, &provider, &external, kept).await?
            }
        };
        Ok(LinkedIdentity {
            identity,
            provider_slug: provider.slug,
            provider_name: provider.name,
            provider_kind: provider.kind,
        })
    }

    /// Một trang liên kết của người dùng `user_id` (mới nhất trước trừ `order=asc`; keyset trên index
    /// (tenant_id, user_id, id)), kèm tên nhà cung cấp.
    pub(crate) async fn identities(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<LinkedIdentity>, Error> {
        let providers = self.providers.list(tenant).await?;
        let found = identity::page_for_user(tenant, user_id, page).await?;
        Ok(found.map(|identity| {
            let provider = providers.iter().find(|provider| provider.id == identity.provider_id);
            LinkedIdentity {
                provider_slug: provider.map(|p| p.slug.clone()).unwrap_or_default(),
                provider_name: provider.map(|p| p.name.clone()).unwrap_or_default(),
                provider_kind: provider.map(|p| p.kind.clone()).unwrap_or_default(),
                identity,
            }
        }))
    }

    /// Gỡ liên kết `id` của người dùng `user_id`. Không gỡ cách đăng nhập cuối cùng (không mật
    /// khẩu, không passkey, không liên kết nào khác): `auth.identity_last_method`.
    ///
    /// Kiểm và gỡ trong CÙNG transaction, sau khi khoá dòng người dùng (`rows::lock_one`):
    /// hai lần gỡ hai liên kết cùng lúc nối đuôi nhau, bên sau đếm lại thấy chỉ còn một cách thì
    /// từ chối. Trước đây kiểm ngoài transaction: trên Postgres cả hai cùng thấy "còn hai liên
    /// kết" và người dùng tự khoá mình ra ngoài (mục 24 của bản rà lỗi đua 11/2026).
    pub(crate) async fn unlink(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        use crate::passkey::entity::PasskeyRow;
        use crate::user::entity::UserRow;

        let closed = self.closed_links(tenant, user_id).await?;
        let only_providers = match self.users.get_latest(tenant, user_id).await? {
            Some(user) => self.users.tenant_policy().sso_only_for(tenant, &user).await?,
            None => false,
        };
        let transaction = tenant.db().begin_write().await?;
        let Some(account) = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .for_update()
            .one()
            .await?
        else {
            transaction.rollback().await?;
            return Err(identity::not_found(id));
        };
        let linked = identity::for_user_in(&transaction, user_id).await?;
        let Some(target) = linked.iter().find(|identity| identity.id == id) else {
            transaction.rollback().await?;
            return Err(identity::not_found(id));
        };
        let has_passkey = transaction
            .find::<PasskeyRow>()
            .filter(PasskeyRow::USER_ID.eq(user_id))
            .exists()
            .await?;
        let another =
            linked.iter().any(|identity| identity.id != id && !closed.contains(&identity.id));
        // Khách chỉ cho vào bằng nhà cung cấp (`auth.sso_only`): mật khẩu, passkey không mở được phiên.
        let otherwise = !only_providers && (account.password_hash.is_some() || has_passkey);
        if !otherwise && !another {
            transaction.rollback().await?;
            return Err(Error::conflict(
                "auth.identity_last_method",
                "This is your last way to sign in, so it cannot be removed. Set a password or \
                 add a passkey first, or link another provider.",
            ));
        }
        if !identity::delete_one(&transaction, user_id, id).await? {
            transaction.rollback().await?;
            return Err(identity::not_found(id));
        }
        let event = events::IdentityUnlinked {
            before: events::IdentityLink { identity_id: id, provider_id: target.provider_id },
        };
        let subject = events::user_subject(user_id);
        self.outbox.record(&transaction, tenant, Actor::user(user_id), subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(%user_id, identity_id = %id, "sign-in link removed");
        Ok(())
    }

    /// Liên kết của `user_id` hiện không mở được tài khoản (nhà cung cấp không còn hay đang tắt, hay [`Self::require_opens`]
    /// từ chối): không tính là một cách đăng nhập.
    async fn closed_links(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        let latest = tenant.db().read_latest();
        let Some(user) = self.users.get_latest(tenant, user_id).await? else {
            return Ok(Vec::new());
        };
        let mut closed = Vec::new();
        for link in identity::for_user_in(&latest, user_id).await? {
            let provider = self.providers.latest(tenant, link.provider_id).await?;
            let opens = match provider.filter(|provider| provider.enabled) {
                Some(_) if link.by_owner => true,
                Some(provider) => self.configurer_covers(tenant, &provider, &user).await?,
                None => false,
            };
            if !opens {
                closed.push(link.id);
            }
        }
        Ok(closed)
    }

    /// Dùng `state` một lần; trả khách, nhà cung cấp và dữ liệu của lượt.
    async fn take_state(
        &self,
        request: Option<&TenantContext>,
        slug: &str,
        code: &str,
        state: &str,
        browser_secret: Option<&str>,
    ) -> Result<(TenantContext, Provider, StateData), Error> {
        let problems: Vec<FieldError> = FieldError::blank("code", code)
            .into_iter()
            .chain(FieldError::blank("state", state))
            .collect();
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let Some((tenant, raw)) = crate::token::resolve(&self.tenants, request, state).await?
        else {
            return Err(state_invalid());
        };
        let provider = self.providers.enabled_by_slug(&tenant, slug).await?;
        let consumed = crate::token::consume_once(&tokens(), &tenant, PURPOSE, raw).await?;
        let Some(consumed) =
            consumed.filter(|consumed| consumed.subject == provider.id.to_string())
        else {
            return Err(state_invalid());
        };
        let sealed = consumed.data.ok_or_else(state_invalid)?;
        let sealer = self.secrets.sealer().await?;
        let row = provider.id.to_string();
        let plain = sealer.open(tenant.id(), STATE_PURPOSE, &row, &sealed)?;
        let data: StateData = serde_json::from_slice(&plain).map_err(|_| state_invalid())?;
        // Lượt gắn trình duyệt: chỉ nơi giữ `browser_secret` kết thúc được (state đã tiêu: lần
        // thử sai làm hỏng lượt, giao diện mở lượt mới).
        if let Some(expected) = &data.browser
            && browser_secret.map(autoxide_kernel::secret::sha256).as_ref() != Some(expected)
        {
            return Err(state_invalid().with_reason("browser"));
        }
        if data.source != Source::of(&provider) {
            return Err(provider_changed());
        }
        Ok((tenant, provider, data))
    }

    fn check_domain(&self, provider: &Provider, external: &External) -> Result<(), Error> {
        let Some(allowed) = provider.allowed_email_domains() else {
            return Ok(());
        };
        let domain = external
            .email
            .as_deref()
            .filter(|_| external.email_verified)
            .and_then(|email| email.rsplit_once('@'))
            .map(|(_, domain)| domain.to_ascii_lowercase());
        let Some(domain) = domain else {
            return Err(email_unverified());
        };
        if allowed.contains(&domain) {
            Ok(())
        } else {
            Err(Error::forbidden(
                "auth.oidc_email_domain_not_allowed",
                "Email addresses at `{domain}` may not sign in with this provider.",
            )
            .with_param("domain", domain))
        }
    }

    /// Tài khoản cho danh tính `external`: liên kết sẵn có, liên kết mới theo email đã xác minh ở
    /// cả hai phía, hay tài khoản mới khi được phép.
    async fn resolve_user(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
        external: &External,
    ) -> Result<Uuid, Error> {
        // `provider` đọc trước các lượt gọi mạng tới nơi phát: người bảo lãnh, tên miền hay trạng thái bật có thể vừa đổi.
        if self.providers.latest(tenant, provider.id).await?.as_ref() != Some(provider) {
            return Err(provider_changed());
        }
        self.check_domain(provider, external)?;
        let source = Source::of(provider);
        if let Some(found) = identity::find(tenant, &source, &external.subject).await? {
            self.require_opens(tenant, provider, &found).await?;
            identity::touch(tenant, &source, found.id, external).await?;
            return Ok(found.user_id);
        }
        let realm = provider.realm();
        let existing = match external.email.as_deref() {
            Some(email) => self.users.find_by_email_in(tenant, realm, email).await?,
            None => None,
        };
        match existing {
            Some(user) => {
                // Một trong hai phía chưa xác minh: không gộp (ai đó dựng sẵn tài khoản bằng email
                // của người khác, hay nhà cung cấp cho đặt email tuỳ ý). Phía tài khoản, `email_verified_at` có nghĩa là
                // người giữ hộp thư đang giữ tài khoản: lần xác minh đầu không kèm phiên của chính tài khoản, link đăng
                // nhập, và đặt lại mật khẩu của tài khoản tự đăng ký, đều gỡ mọi cửa vào đặt trước đó
                // (`pending_registration::claim_unverified_in`); đổi email chỉ xác nhận được khi đang đăng nhập tài khoản đó.
                // Nhà cung cấp do người quyền thấp hơn chủ tài khoản cấu hình: không tự gộp
                // — chủ tài khoản đăng nhập rồi tự liên kết.
                if !external.email_verified
                    || user.email_verified_at.is_none()
                    || !self.configurer_covers(tenant, provider, &user).await?
                {
                    return Err(link_required());
                }
                // Tự liên kết là ghi dữ liệu của khách (liên kết mới): khách chỉ đọc thì không, như tạo tài khoản bên
                // dưới. Đăng nhập bằng liên kết đã có vẫn được.
                self.tenants.ensure_writable(tenant).await?;
                let linked = self.link_by_email(tenant, &user, provider, external).await?;
                // Role của tài khoản hay quyền của người bảo lãnh có thể vừa đổi giữa lần xét trên và lúc ghi liên kết.
                self.require_opens(tenant, provider, &linked).await?;
                Ok(user.id)
            }
            None => {
                let email = external
                    .email
                    .clone()
                    .filter(|_| external.email_verified)
                    .ok_or_else(email_unverified)?;
                // Đăng nhập vẫn được ở khách chỉ đọc; tạo tài khoản mới thì không. Khách lấy từ `state` (request không
                // nêu khách) không qua chốt của kernel: kiểm ở đây.
                self.tenants.ensure_writable(tenant).await?;
                self.signup(tenant, provider, external, realm, email).await
            }
        }
    }

    /// Liên kết `found` mở được tài khoản của nó lúc này không; không thì `auth.oidc_link_required`. Liên kết chủ tự gắn: luôn
    /// được. Liên kết tự gộp (hay tạo cùng tài khoản) chỉ dựa vào lời của nơi phát, nên người bảo lãnh nơi phát phải còn bao
    /// trùm tài khoản LÚC NÀY: tài khoản lên quyền sau khi gộp thì chủ nó đăng nhập cách khác rồi tự liên kết.
    async fn require_opens(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
        found: &Identity,
    ) -> Result<(), Error> {
        if found.by_owner {
            return Ok(());
        }
        let user = self
            .users
            .get_latest(tenant, found.user_id)
            .await?
            .ok_or_else(crate::user::invalid_credentials)?;
        if self.configurer_covers(tenant, provider, &user).await? {
            return Ok(());
        }
        tracing::info!(user_id = %user.id, provider_id = %provider.id, "automatic sign-in link no longer opens the account");
        Err(link_required())
    }

    /// Tự gộp tài khoản `user` với danh tính cùng email, và ghi event. Dưới khoá dòng người dùng (trước dòng nhà cung cấp, thứ
    /// tự khoá chung) tài khoản phải còn, và còn giữ đúng email đã xác minh đó.
    async fn link_by_email(
        &self,
        tenant: &TenantContext,
        user: &crate::api::User,
        provider: &Provider,
        external: &External,
    ) -> Result<Identity, Error> {
        use crate::user::entity::UserRow;

        let user_id = user.id;
        let transaction = tenant.db().begin_write().await?;
        let account = transaction.find::<UserRow>().filter(UserRow::ID.eq(user_id)).for_update();
        let account = account.one().await?;
        if account.is_none_or(|row| row.email != user.email || row.email_verified_at.is_none()) {
            transaction.rollback().await?;
            return Err(link_required());
        }
        if let Err(error) = source::hold_as_read(&transaction, provider).await {
            transaction.rollback().await?;
            return Err(error);
        }
        let row =
            identity::insert(&transaction, tenant, user_id, provider.id, external, false).await?;
        self.record_link(&transaction, tenant, user_id, provider, &row, "verified_email").await?;
        transaction.commit().await?;
        tracing::info!(%user_id, provider_id = %provider.id, "sign-in linked by email");
        Ok(row)
    }

    /// Người đang đăng nhập (`principal`) tự liên kết tài khoản của mình, và ghi event. Liên kết là một cửa vào bền, nên dưới
    /// khoá dòng người dùng phiên của họ phải còn sống (đặt lại mật khẩu, khoá tài khoản chen giữa lúc xác thực và lúc ghi đã
    /// kết thúc phiên và gỡ mọi liên kết: không thêm liên kết mới sau đó). `kept`: liên kết tự gộp đã có với danh tính này,
    /// thành liên kết tự gắn.
    async fn link_as_owner(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        provider: &Provider,
        external: &External,
        kept: Option<Uuid>,
    ) -> Result<Identity, Error> {
        let user_id = principal.user_id();
        let transaction = tenant.db().begin_write().await?;
        let refused = if !crate::session::lock_grant(&transaction, user_id, None).await? {
            Some(crate::user::user_disabled())
        } else if !crate::session::session_live_in(&transaction, principal).await? {
            Some(crate::token::session_ended())
        } else if crate::pending_registration::is_pending_in(&transaction, user_id).await? {
            // Tài khoản tự đăng ký chưa xác minh email: chưa gắn cửa vào bền nào.
            Some(crate::pending_registration::verify_email_first())
        } else {
            // Chủ tài khoản tự chọn nhà cung cấp: chỉ nơi phát danh tính phải còn đúng.
            Source::of(provider).hold(&transaction).await.err()
        };
        if let Some(error) = refused {
            transaction.rollback().await?;
            return Err(error);
        }
        let claimed = match kept {
            Some(id) => identity::claim(&transaction, user_id, id, external).await?,
            None => None,
        };
        let row = match claimed {
            Some(row) => row,
            None => {
                identity::insert(&transaction, tenant, user_id, provider.id, external, true).await?
            }
        };
        self.record_link(&transaction, tenant, user_id, provider, &row, "user").await?;
        transaction.commit().await?;
        tracing::info!(%user_id, provider_id = %provider.id, "sign-in linked by the account owner");
        Ok(row)
    }

    async fn record_link(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        user_id: Uuid,
        provider: &Provider,
        row: &Identity,
        reason: &str,
    ) -> Result<(), Error> {
        let event = events::IdentityLinked {
            after: events::LinkedIdentity {
                identity_id: row.id,
                provider_id: provider.id,
                provider: provider.slug.clone(),
                reason: reason.to_owned(),
            },
        };
        let subject = events::user_subject(user_id);
        self.outbox.record(transaction, tenant, Actor::user(user_id), subject, &event).await
    }

    /// Tài khoản mới cho danh tính chưa ai có (email đã xác minh).
    async fn signup(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
        external: &External,
        realm: Realm,
        email: String,
    ) -> Result<Uuid, Error> {
        let open = match realm {
            Realm::EndUser => {
                crate::settings::enabled(
                    self.orgs.as_ref(),
                    tenant,
                    &crate::settings::END_USER_REGISTRATION,
                )
                .await?
            }
            // Role mặc định nghĩa là quản trị khách chủ động mở cửa cho người của nhà cung cấp
            // này (vd nhân viên trong Entra của công ty) dù đăng ký công khai đóng.
            Realm::Staff => {
                provider.default_role_id.is_some()
                    || crate::settings::enabled_or(
                        self.orgs.as_ref(),
                        tenant,
                        &crate::settings::STAFF_REGISTRATION,
                        self.self_registration,
                    )
                    .await?
            }
        };
        if !provider.allow_signup || !open {
            return Err(Error::forbidden(
                "auth.oidc_signup_closed",
                "There is no account for this sign-in, and creating one yourself is not allowed.",
            ));
        }
        // Role mặc định: kiểm lại người cấu hình LÚC DÙNG, như người mời khi nhận lời mời — còn tồn
        // tại, còn hoạt động, còn `auth.oidc.manage` và hiện tại tự trao được role đó ở nút đó. Không
        // đạt (kể cả nhà cung cấp chưa có người cấu hình) thì không tạo tài khoản.
        if realm == Realm::Staff && provider.default_role_id.is_some() {
            self.require_configurer_grants_default(tenant, provider).await?;
        }
        // Nhà cung cấp hay để `name` = email: tên hiển thị không che, nên không bao giờ là email đầy đủ.
        let name: String =
            crate::user::display_name(external.name.as_deref(), &email).chars().take(100).collect();
        let input = NewUser { email: email.clone(), name, password: None };
        let user = match realm {
            Realm::EndUser => self.users.create_end_user(tenant, Actor::system(), input).await?,
            Realm::Staff => self.users.create(tenant, Actor::system(), input).await?,
        };
        let role = provider.default_role_id;
        let reference = crate::role::member_reference(user.id);
        let limit = &crate::role::MEMBERS_LIMIT;
        // Hạn mức số nhân sự: giữ chỗ ngoài transaction, lỗi thì trả lại.
        let reserved = match role {
            Some(_) => self.entitlements.reserve(tenant.id(), limit, 1, &reference).await,
            None => Ok(()),
        };
        let linked = match reserved {
            Ok(()) => self.finish_signup(tenant, user.id, provider, external, &email).await,
            Err(error) => Err(error),
        };
        if role.is_some() {
            match &linked {
                Ok(()) => self.entitlements.confirm(tenant.id(), limit, &reference).await?,
                Err(_) => {
                    // Trả chỗ lỗi thì chỉ ghi log: vẫn phải xoá tài khoản dở dang và trả LỖI GỐC (vd
                    // `limit_exceeded`); chỗ không ai xác nhận tự hết hạn.
                    if let Err(error) =
                        self.entitlements.release(tenant.id(), limit, &reference).await
                    {
                        tracing::warn!(user_id = %user.id, %error, "could not release a staff seat");
                    }
                }
            }
        }
        if let Err(error) = linked {
            // Tài khoản đã tạo (transaction riêng) mà chưa có liên kết hay role: xoá để không để lại
            // tài khoản mồ côi không ai đăng nhập được (lần đăng nhập sau tạo lại từ đầu).
            if let Err(cleanup) = self.users.delete(tenant, Actor::system(), user.id).await {
                tracing::warn!(user_id = %user.id, error = %cleanup, "could not remove a half-created account");
            }
            return Err(error);
        }
        tracing::info!(user_id = %user.id, provider_id = %provider.id, "account created by sign-in provider");
        Ok(user.id)
    }

    async fn finish_signup(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        provider: &Provider,
        external: &External,
        email: &str,
    ) -> Result<(), Error> {
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        // Nhà cung cấp đã xác minh email: tài khoản mới mang email đã xác minh.
        self.users.apply_verified_email(&transaction, user_id, email, now).await?;
        source::hold_as_read(&transaction, provider).await?;
        let row =
            identity::insert(&transaction, tenant, user_id, provider.id, external, false).await?;
        if let Some(role) = provider.default_role_id {
            let org = provider
                .default_org_id
                .unwrap_or_else(|| autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid());
            // Kiểm ở `signup` chạy ngoài transaction: nút có thể vừa ngừng hoạt động.
            if let Err(error) =
                self.providers.require_default_unit_active(&transaction, tenant, provider).await
            {
                transaction.rollback().await?;
                return Err(if error.code() == "org_frozen" {
                    configurer::default_role_unavailable()
                } else {
                    error
                });
            }
            let roles = std::collections::BTreeSet::from([role]);
            crate::role::add_roles(&transaction, tenant, user_id, org, &roles).await?;
        }
        self.record_link(&transaction, tenant, user_id, provider, &row, "signup").await?;
        transaction.commit().await?;
        Ok(())
    }
}

fn github_web(base: Option<&str>) -> String {
    base.map_or_else(|| GITHUB_WEB.to_owned(), |base| base.trim_end_matches('/').to_owned())
}

fn state_invalid() -> Error {
    Error::bad_request(
        "auth.oidc_state_invalid",
        "This sign-in attempt has expired or was already used. Start again.",
    )
}

/// Nhà cung cấp đổi nơi phát danh tính, bị tắt hay bị xoá trong lúc lượt đang dở.
fn provider_changed() -> Error {
    state_invalid().with_reason("provider_changed")
}

/// Tài khoản có rồi, nhưng nhà cung cấp chưa được tự mở nó.
fn link_required() -> Error {
    Error::conflict(
        "auth.oidc_link_required",
        "This sign-in cannot open the account with this email by itself. Sign in another way, then link \
         this provider from your account settings; if you have no other way, ask an administrator to confirm the provider.",
    )
}

pub(crate) fn token_invalid(reason: &'static str) -> Error {
    Error::unauthenticated(
        "auth.oidc_token_invalid",
        "The sign-in provider sent back sign-in details that are not valid ({reason}). Try again.",
    )
    .with_param("reason", reason)
    .with_reason(reason)
}

fn email_unverified() -> Error {
    Error::forbidden(
        "auth.oidc_email_unverified",
        "The sign-in provider has not verified your email, so it cannot be used to sign in.",
    )
}

#[cfg(test)]
mod state_tests {
    use super::*;

    /// Lượt mở bởi bản cũ không nêu nơi phát danh tính: không đọc được, giao diện bắt đầu lại.
    #[test]
    fn luot_khong_neu_noi_phat_thi_khong_doc_duoc() {
        let old = r#"{"nonce":"n","verifier":"v","redirect_uri":"https://x","link_user_id":null}"#;
        assert!(serde_json::from_str::<StateData>(old).is_err());
        let source = r#""source":{"provider_id":"01941f29-7c00-7000-8000-000000000000","issuer":null,"client_id":"c"}"#;
        let new = old.replace("\"link_user_id\":null", source);
        assert!(serde_json::from_str::<StateData>(&new).is_ok());
    }
}
