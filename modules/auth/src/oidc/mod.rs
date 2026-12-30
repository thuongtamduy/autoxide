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

mod accounts;
mod client;
mod configurer;
#[cfg(test)]
mod configurer_tests;
mod exchange;
pub(crate) mod identity;
mod jwt;
mod links;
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

pub(crate) fn token_invalid(reason: &'static str) -> Error {
    Error::unauthenticated(
        "auth.oidc_token_invalid",
        "The sign-in provider sent back sign-in details that are not valid ({reason}). Try again.",
    )
    .with_param("reason", reason)
    .with_reason(reason)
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
