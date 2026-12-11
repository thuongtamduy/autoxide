//! Shared foundation for connectors to real providers: one way
//! to build every connector a module writes (SMS gateway, mail service, partner API…)
//!
//! - **A provider account belongs to each tenant.** A connector declares each account field as a
//!   per-tenant setting in the `connection` group (`<module>.connection.<kind>.<field>`, secret fields
//!   with `.secret()` — see [`crate::tenancy::settings`]). A tenant sets / clears them with
//!   `PUT` / `DELETE /api/v1/kernel/settings/{name}` and tests them with `POST …/settings/{name}/test`
//!   ([`ConnectionProbe`](crate::connections::ConnectionProbe)). No environment variable exists for
//!   anything that belongs to a tenant.
//! - **Read the account at runtime** with [`ProviderAccounts`] (`context.require::<ProviderAccounts>()`):
//!   a required field the tenant has not set → [`not_configured`] (`provider.not_configured`); it never
//!   falls back to another tenant's account or the server's.
//! - **Incoming webhooks**: a connector declares a [`WebhookEndpoint`]; each tenant has its own URL ending in
//!   an unguessable identifier ([`ProviderAccounts::webhook_token`]). The module receiving the webhook finds
//!   the tenant from the identifier ([`ProviderAccounts::resolve_webhook`]) FIRST, then the connector
//!   verifies the signature with that tenant's secret. A tenant sees its URLs at
//!   `GET /api/v1/kernel/connections/webhooks`.
//! - **Outgoing calls** use [`http_client`] (no redirects, with a timeout; a tenant-chosen address
//!   may only be a public IP) and [`send`] (logs contain no secrets, plus metrics).
//!   Not to be called inside a write transaction. A response body larger than
//!   `AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES` is not read ([`read_body`]); the call counts as unreachable.
//! - **Signatures**: [`hmac_sha256`], [`hex`], [`constant_time_eq`].
//! - **API address** setting: [`api_base_url`] (`https://`, or `http://` only on a loopback host).
//!
//! Guide to writing a connector: `docs/guides/provider-adapters.md`.

mod api_url;

pub use api_url::api_base_url;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use crate::http::Validate;
use axum::extract::{Query, State};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::access::Principal;
use crate::error::{Error, ErrorKind};
use crate::mcp::Tool;
use crate::public_url::PublicUrl;
use crate::response::Problem;
use crate::secret::SecretKey;
use crate::tenancy::{
    DatabaseRegistry, SETTINGS_MANAGE, SettingValue, TenantContext, TenantId, TenantSetting,
    TenantSettings, link_token, resolve_link_token,
};

/// Purpose of the derived key for webhook identifiers.
const WEBHOOK_PURPOSE: &str = "kernel.provider_webhook";
/// Number of base64url characters in the raw part of a webhook identifier (32 characters = 192 bits).
const WEBHOOK_TOKEN_LEN: usize = 32;

/// One webhook path of a connector: the tenant pastes its URL into the provider's admin page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebhookEndpoint {
    connection: &'static str,
    path: &'static str,
    description: &'static str,
}

impl WebhookEndpoint {
    /// Webhook of connection `connection` (`<module>.connection.<kind>`) to `path` — the full path
    /// of the receiving route, WITHOUT the trailing identifier (e.g. `/api/v1/mail/delivery-reports/acme`);
    /// `description` (English) tells the tenant where to paste the URL at the provider.
    pub const fn new(
        connection: &'static str,
        path: &'static str,
        description: &'static str,
    ) -> Self {
        WebhookEndpoint { connection, path, description }
    }

    pub fn connection(&self) -> &'static str {
        self.connection
    }

    pub fn path(&self) -> &'static str {
        self.path
    }
}

/// The response the provider expects once the webhook is received (e.g. some want `{"success": true}`).
/// A connector returns it through the trait's `webhook_ack`; if not declared, the receiving module returns
/// the standard envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WebhookAck {
    /// HTTP status (200…299).
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

impl WebhookAck {
    /// Returns `status` with JSON body `body`.
    pub fn json(status: u16, body: impl Into<String>) -> Self {
        WebhookAck { status, content_type: "application/json", body: body.into() }
    }

    /// Returns `204 No Content`.
    pub fn no_content() -> Self {
        WebhookAck { status: 204, content_type: "text/plain", body: String::new() }
    }
}

impl axum::response::IntoResponse for WebhookAck {
    fn into_response(self) -> axum::response::Response {
        let status = axum::http::StatusCode::from_u16(self.status)
            .ok()
            .filter(axum::http::StatusCode::is_success)
            .unwrap_or(axum::http::StatusCode::OK);
        if status == axum::http::StatusCode::NO_CONTENT {
            return status.into_response();
        }
        (status, [(axum::http::header::CONTENT_TYPE, self.content_type)], self.body).into_response()
    }
}

/// What a webhook receiver answers: the provider's own acknowledgement when it declares one
/// ([`WebhookAck`], from the trait's `webhook_ack`), otherwise the standard `{"data": …}` envelope with `data`.
///
/// ```ignore
/// Ok(WebhookReply::new(feed.webhook_ack(), Receipt { stored }))
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WebhookReply<T> {
    /// The provider's expected answer.
    Ack(WebhookAck),
    /// `200` with `{"data": …}`.
    Data(T),
}

impl<T> WebhookReply<T> {
    /// `ack` when the provider declares one, else `data` in the standard envelope.
    pub fn new(ack: Option<WebhookAck>, data: T) -> Self {
        match ack {
            Some(ack) => WebhookReply::Ack(ack),
            None => WebhookReply::Data(data),
        }
    }
}

impl<T: serde::Serialize> axum::response::IntoResponse for WebhookReply<T> {
    fn into_response(self) -> axum::response::Response {
        match self {
            WebhookReply::Ack(ack) => ack.into_response(),
            WebhookReply::Data(data) => crate::response::Data { data }.into_response(),
        }
    }
}

#[cfg(test)]
mod webhook_reply_tests {
    use super::*;
    use axum::response::IntoResponse as _;

    #[test]
    fn tra_loi_theo_doi_tac_hay_phong_bi_chuan() {
        let ack = WebhookReply::new(Some(WebhookAck::no_content()), 1).into_response();
        assert_eq!(ack.status().as_u16(), 204);
        let data = WebhookReply::<i32>::new(None, 7).into_response();
        assert_eq!(data.status().as_u16(), 200);
        let partner = WebhookReply::new(Some(WebhookAck::json(200, r#"{"success":true}"#)), 1)
            .into_response();
        assert_eq!(
            partner.headers().get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
    }
}

struct Inner {
    settings: Arc<dyn TenantSettings>,
    registry: DatabaseRegistry,
    secret: SecretKey,
    public_url: PublicUrl,
    webhooks: RwLock<Vec<WebhookEndpoint>>,
}

/// Per-tenant provider accounts: reads a tenant's connection settings and routes webhooks
/// back to the right tenant. Published by the kernel; connectors get it with
/// `context.require::<ProviderAccounts>()`. Cheap to clone.
#[derive(Clone)]
pub struct ProviderAccounts(Arc<Inner>);

impl ProviderAccounts {
    pub fn new(
        settings: Arc<dyn TenantSettings>,
        registry: DatabaseRegistry,
        secret: SecretKey,
        public_url: PublicUrl,
    ) -> Self {
        ProviderAccounts(Arc::new(Inner {
            settings,
            registry,
            secret,
            public_url,
            webhooks: RwLock::default(),
        }))
    }

    /// Context of tenant `id` — a connector's trait receives `TenantId`, and settings are read in that context.
    pub async fn tenant(&self, id: TenantId) -> Result<TenantContext, Error> {
        self.0.registry.tenant(id).await
    }

    /// The tenant's value of `setting`; `None` when the tenant has not set it (optional field).
    pub async fn get(
        &self,
        tenant: &TenantContext,
        setting: &TenantSetting,
    ) -> Result<Option<SettingValue>, Error> {
        self.0.settings.get(tenant, setting).await
    }

    /// The tenant's value of `setting`; the tenant has not set it → [`not_configured`]. Never replaced by
    /// another tenant's value or the server's.
    pub async fn require(
        &self,
        tenant: &TenantContext,
        setting: &TenantSetting,
    ) -> Result<SettingValue, Error> {
        self.get(tenant, setting).await?.ok_or_else(|| not_configured(setting.name()))
    }

    /// Declares a webhook path (call in the connector's `Module::start`). Declaring the same path again is ignored.
    pub fn register_webhook(&self, endpoint: WebhookEndpoint) {
        let mut known = self.0.webhooks.write().unwrap_or_else(PoisonError::into_inner);
        if !known.iter().any(|found| found.path == endpoint.path) {
            known.push(endpoint);
        }
    }

    fn endpoints(&self) -> Vec<WebhookEndpoint> {
        self.0.webhooks.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Raw part of the identifier: HMAC-SHA256 of `path` with the tenant's own derived key. Stored
    /// nowhere; the same tenant and path always yield the same identifier.
    async fn raw_token(&self, tenant: TenantId, path: &str) -> Result<String, Error> {
        let key = self.0.secret.derive_for(tenant, WEBHOOK_PURPOSE).await?;
        Ok(token_under(&key, path))
    }

    /// Webhook identifier of tenant `tenant` for path `path` (see [`WebhookEndpoint::new`]): the last segment
    /// of the URL the tenant pastes into the provider's page. Carries the tenant ID (except for the default
    /// tenant) in the form of [`link_token`], so the tenant can be found without any table lookup.
    pub async fn webhook_token(&self, tenant: &TenantContext, path: &str) -> Result<String, Error> {
        Ok(link_token(tenant, &self.raw_token(tenant.id(), path).await?))
    }

    /// Full webhook URL of tenant `tenant` for path `path` — for connectors that must send the notification URL
    /// in each request (e.g. `ipnUrl`, `CallbackUrl`). Built from `AUTOXIDE_HTTP_PUBLIC_URL`;
    /// if unset → `public_url_missing` (503). Never guessed from the request's `Host` header.
    pub async fn webhook_url(&self, tenant: &TenantContext, path: &str) -> Result<String, Error> {
        let token = self.webhook_token(tenant, path).await?;
        self.0.public_url.link(&format!("{path}/{token}"))
    }

    /// The tenant of a webhook to path `path` with identifier `token`. A wrong identifier, a missing tenant
    /// or one that cannot be served → [`webhook_unknown`] (the same error in every case). After this step the
    /// connector MUST still verify the signature with the secret of the tenant it found: the identifier is
    /// only for routing.
    pub async fn resolve_webhook(&self, path: &str, token: &str) -> Result<TenantContext, Error> {
        let Some((tenant, raw)) = resolve_link_token(&self.0.registry, None, token).await? else {
            return Err(webhook_unknown());
        };
        // Mọi khoá còn kiểm được (khoá gốc cũ khi đang xoay): URL đã dán ở trang nhà cung cấp vẫn dùng được tới khi
        // khoá cũ bị bỏ.
        let keys = self.0.secret.verification_keys_for(tenant.id(), WEBHOOK_PURPOSE).await?;
        if !keys
            .iter()
            .any(|key| constant_time_eq(token_under(key, path).as_bytes(), raw.as_bytes()))
        {
            return Err(webhook_unknown());
        }
        // Webhook ghi dữ liệu: khách chỉ đọc từ chối (nhà cung cấp gửi lại sau), như mọi request ghi.
        if tenant.read_only() {
            return Err(crate::tenancy::errors::tenant_read_only());
        }
        Ok(tenant)
    }

    /// Every declared webhook path, with the URL of tenant `tenant`.
    async fn webhooks_of(&self, tenant: &TenantContext) -> Result<Vec<ConnectionWebhook>, Error> {
        let mut found = Vec::new();
        for endpoint in self.endpoints() {
            let token = self.webhook_token(tenant, endpoint.path).await?;
            let path = format!("{}/{token}", endpoint.path);
            found.push(ConnectionWebhook {
                connection: endpoint.connection.to_owned(),
                description: endpoint.description.to_owned(),
                url: self.0.public_url.link(&path).ok(),
                path,
            });
        }
        found.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(found)
    }

    /// One page of [`webhooks_of`](Self::webhooks_of), by path. The webhooks are declared in code by the
    /// enabled connectors (a fixed set per build), so the page is cut in memory;
    /// the path is unique (it ends with the endpoint's token).
    async fn webhook_page(
        &self,
        tenant: &TenantContext,
        page: &crate::pagination::PageRequest,
    ) -> Result<crate::pagination::Page<ConnectionWebhook>, Error> {
        crate::pagination::page_of(self.webhooks_of(tenant).await?, |hook| hook.path.clone(), page)
    }
}

// ---- Môi trường thử theo khách ----------------------------------------------------------------------

/// Environment of a tenant's provider account: a test account only runs
/// against the provider's sandbox host. A connector with a sandbox host declares the tenant setting
/// `<module>.connection.<kind>.environment` with `.checked(Environment::check)`, reads it with
/// [`Environment::parse`], then chooses between TWO fixed operator-set addresses (`AUTOXIDE_<NAME>_API_URL`,
/// `AUTOXIDE_<NAME>_SANDBOX_API_URL`) — a tenant never types an address itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Environment {
    /// Default when the tenant does not set one.
    #[default]
    Production,
    Sandbox,
}

impl Environment {
    /// The value the tenant sets: `production` or `sandbox`; unset is `Production`. Any other value → `None`.
    pub fn parse(raw: Option<&str>) -> Option<Self> {
        match raw.map(str::trim) {
            None | Some("production") => Some(Environment::Production),
            Some("sandbox") => Some(Environment::Sandbox),
            Some(_) => None,
        }
    }

    /// Validator for `TenantSetting::checked`.
    pub fn check(raw: &str) -> Result<(), crate::error::FieldError> {
        Environment::parse(Some(raw)).map(|_| ()).ok_or_else(|| {
            crate::error::FieldError::new("value", "invalid", "must be `production` or `sandbox`")
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Environment::Production => "production",
            Environment::Sandbox => "sandbox",
        }
    }

    /// Picks the address by environment.
    pub fn pick<'a>(self, production: &'a str, sandbox: &'a str) -> &'a str {
        match self {
            Environment::Production => production,
            Environment::Sandbox => sandbox,
        }
    }
}

// ---- Lỗi -----------------------------------------------------------------------------------------

/// `provider.not_configured` (422): the tenant has not set field `setting` of the provider account.
pub fn not_configured(setting: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "provider.not_configured",
        "This tenant has not set `{setting}`. Set it with `PUT /api/v1/kernel/settings/{setting}`; \
         `GET /api/v1/kernel/settings?group=connection` lists what a connection needs.",
    )
    .with_param("setting", setting)
}

/// Raw webhook identifier of `path` under `key`: HMAC-SHA256, base64url, cut to `WEBHOOK_TOKEN_LEN`.
fn token_under(key: &[u8; 32], path: &str) -> String {
    let mut encoded = URL_SAFE_NO_PAD.encode(hmac_sha256(key, path.as_bytes()));
    encoded.truncate(WEBHOOK_TOKEN_LEN);
    encoded
}

/// `provider.webhook_unknown` (404): the identifier in the webhook URL belongs to no tenant.
pub fn webhook_unknown() -> Error {
    Error::not_found(
        "provider.webhook_unknown",
        "This webhook address is not known. Copy it again from \
         `GET /api/v1/kernel/connections/webhooks`.",
    )
}

// ---- Gọi ra ngoài --------------------------------------------------------------------------------

/// The address the connector's HTTP client calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Target {
    /// A provider address set by the connector / operator (not chosen by the tenant).
    Fixed,
    /// An address chosen by the tenant (tenant setting): connects only to public IPs, unless the operator
    /// allows private networks (`allow_private`). That setting must also be `.checked(…)` with
    /// [`check_target_url`](crate::net::check_target_url) when saved.
    TenantChosen { allow_private: bool },
}

/// HTTP client for connectors: has a timeout and does not follow redirects (sending a secret to an address
/// other than the configured one is a risk), with Autoxide's `User-Agent`.
pub fn http_client(timeout: Duration, target: Target) -> Result<reqwest::Client, Error> {
    crate::tls::install_crypto_provider();
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Autoxide/", env!("CARGO_PKG_VERSION")));
    if target == (Target::TenantChosen { allow_private: false }) {
        // Proxy của hệ thống (`HTTPS_PROXY`) tự phân giải tên, vượt qua bộ lọc IP: tắt cho địa chỉ khách
        // chọn, như webhook và OIDC (rà soát bảo mật 2026-11).
        builder = builder.dns_resolver(crate::net::PublicOnly).no_proxy();
        // Resolver không chạy khi host là IP viết thẳng (`http://127.0.0.1/`, `http://[::ffff:7f00:1]/`,
        // `http://2130706433/`): kiểm thêm địa chỉ thật của kết nối, trước khi gửi byte nào của request —
        // không chỉ dựa vào lần kiểm lúc lưu cấu hình.
        builder = builder.connector_layer(crate::net::PublicPeer);
    }
    builder.build().map_err(|error| Error::internal(format!("provider HTTP client: {error}")))
}

/// Largest response body read from a provider (connectors and the `ai` module), so a provider
/// cannot exhaust the server's memory with a huge answer.
pub(crate) const MAX_RESPONSE_BYTES: crate::config::Setting = crate::config::Setting::new(
    "AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES",
    "Largest response body, in bytes, read from an outside provider (SMS gateway, partner API of a \
     module). A larger answer is dropped and the call fails as if the provider were unreachable, \
     so a broken or hostile provider cannot fill the server's memory. Raise it only if a provider \
     legitimately answers more (for example large embedding batches).",
)
.with_default("16777216");

// Giá trị mặc định của MAX_RESPONSE_BYTES (16 MiB).
const DEFAULT_MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

// Giới hạn đang dùng của cả process. Một biến toàn cục (atomic) thay vì truyền qua tham số: `send` và
// `http_client` là hàm tự do mà bộ nối gọi thẳng, không cầm cấu hình; cấu hình đọc một lần lúc khởi
// động (module nền của kernel, `read_setting`) rồi chỉ đọc lại. `Relaxed` đủ: chỉ là một con số, không
// đồng bộ dữ liệu nào khác theo nó.
static MAX_RESPONSE: AtomicUsize = AtomicUsize::new(DEFAULT_MAX_RESPONSE_BYTES);

/// The limit currently applied by [`send`] and [`read_body`] (`AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES`).
pub fn max_response_bytes() -> usize {
    MAX_RESPONSE.load(Ordering::Relaxed)
}

// Đọc `AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES` (từ 64 KiB tới 1 GiB) và áp cho cả process.
pub(crate) fn read_setting(
    reader: &mut crate::config::ConfigReader<'_>,
) -> Result<usize, crate::config::Invalid> {
    reader.get_with(&MAX_RESPONSE_BYTES, |raw| {
        crate::config::parse_in_range(raw, 64 * 1024usize, 1024 * 1024 * 1024)
    })
}

pub(crate) fn set_max_response_bytes(bytes: usize) {
    MAX_RESPONSE.store(bytes, Ordering::Relaxed);
}

/// Why a provider's response body could not be read.
#[derive(Debug)]
#[non_exhaustive]
pub enum BodyError {
    /// The connection broke or timed out while reading.
    CutOff(reqwest::Error),
    /// The body is larger than the limit; reading stopped there.
    TooLarge,
}

/// Reads a provider's response body, but no more than `max_bytes` (normally [`max_response_bytes`]): a
/// declared `Content-Length` over the limit is refused before reading, and reading stops as soon as the
/// limit is passed - a provider (or anyone in between) cannot make the server buffer an endless answer.
pub async fn read_body(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<bytes::Bytes, BodyError> {
    if response.content_length().is_some_and(|length| length > max_bytes as u64) {
        return Err(BodyError::TooLarge);
    }
    let mut body = bytes::BytesMut::new();
    while let Some(chunk) = response.chunk().await.map_err(BodyError::CutOff)? {
        if body.len() + chunk.len() > max_bytes {
            return Err(BodyError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body.freeze())
}

/// The provider's response: HTTP status and raw body.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ProviderReply {
    pub status: u16,
    pub body: bytes::Bytes,
}

impl ProviderReply {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Body read as JSON; `None` when it is not JSON.
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// The provider could not be reached (network error, timeout, truncated body): temporary, can be retried. A
/// connector converts it to the `…provider_unavailable` error of the contract it implements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreachable;

/// Sends `request` to provider `provider` (the connector's stable name) for task `purpose` (a fixed label,
/// e.g. `send_message`). Logs (no URL with parameters, no headers, no body — only the purpose and HTTP
/// status) and records the metric `kernel_provider_calls_total`. A status outside 2xx is still `Ok`: the
/// connector reads the error itself according to the provider's documentation.
pub async fn send(
    request: reqwest::RequestBuilder,
    provider: &'static str,
    purpose: &'static str,
) -> Result<ProviderReply, Unreachable> {
    // Span client theo semantic conventions của OpenTelemetry (HTTP client): tên là phương thức, máy chủ gọi tới là
    // `server.address` (không ghi URL: có thể mang tham số nhạy cảm). `traceparent` gửi đi là của span này, nên
    // span của nhà cung cấp (nếu họ ghi trace) nối vào đây.
    let (method, host) = request
        .try_clone()
        .and_then(|clone| clone.build().ok())
        .map(|built| {
            (
                built.method().as_str().to_owned(),
                built.url().host_str().unwrap_or_default().to_owned(),
            )
        })
        // Không đọc được (thân dạng stream): quy ước đặt tên span là `HTTP`.
        .unwrap_or_else(|| ("HTTP".to_owned(), String::new()));
    let span = tracing::info_span!(
        "provider_call",
        "otel.name" = method.as_str(),
        "otel.status_code" = tracing::field::Empty,
        "otel.kind" = "client",
        "http.request.method" = method.as_str(),
        "server.address" = host.as_str(),
        "http.response.status_code" = tracing::field::Empty,
        "error.type" = tracing::field::Empty,
        provider,
        purpose,
    );
    let request = span.in_scope(|| crate::telemetry::propagate(request));
    let outcome = tracing::Instrument::instrument(
        async {
            let response = request.send().await.map_err(BodyError::CutOff)?;
            let status = response.status().as_u16();
            let body = read_body(response, max_response_bytes()).await?;
            Ok::<_, BodyError>(ProviderReply { status, body })
        },
        span.clone(),
    )
    .await;
    // Quy ước HTTP client: 4xx / 5xx và lỗi đường truyền đều là lỗi của span.
    let error_type = match &outcome {
        Ok(reply) => {
            span.record("http.response.status_code", reply.status);
            (reply.status >= 400).then(|| reply.status.to_string())
        }
        Err(BodyError::CutOff(error)) if error.is_timeout() => Some("timeout".to_owned()),
        Err(BodyError::CutOff(_)) => Some("unreachable".to_owned()),
        Err(BodyError::TooLarge) => Some("response_too_large".to_owned()),
    };
    if let Some(error_type) = error_type {
        span.record("error.type", error_type);
        span.record("otel.status_code", "ERROR");
    }
    match outcome {
        Ok(reply) => {
            let class = if reply.is_success() { "ok" } else { "refused" };
            metrics::counter!("kernel_provider_calls_total", "provider" => provider, "outcome" => class)
                .increment(1);
            if !reply.is_success() {
                tracing::warn!(provider, purpose, status = reply.status, "provider refused a call");
            }
            Ok(reply)
        }
        Err(error) => {
            metrics::counter!("kernel_provider_calls_total", "provider" => provider, "outcome" => "unreachable")
                .increment(1);
            match error {
                // `without_url`: URL có thể mang tham số nhạy cảm.
                BodyError::CutOff(error) => {
                    tracing::warn!(provider, purpose, error = %error.without_url(), "provider unreachable");
                }
                BodyError::TooLarge => tracing::warn!(
                    provider,
                    purpose,
                    max_bytes = max_response_bytes(),
                    "provider answer larger than AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES; dropped"
                ),
            }
            Err(Unreachable)
        }
    }
}

// ---- Chữ ký --------------------------------------------------------------------------------------

/// HMAC-SHA256 of `data` with `key`.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    // HMAC nhận khoá dài bất kỳ: `new_from_slice` không lỗi được; nhánh lỗi trả chữ ký của khoá rỗng
    // để không cần `unwrap`.
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .unwrap_or_else(|_| <Hmac<Sha256> as KeyInit>::new(&Default::default()));
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// `bytes` as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// Compares two byte strings in time independent of the position of the first difference (for signatures, API keys).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---- API: URL webhook của khách ------------------------------------------------------------------

/// A webhook address of this tenant at a partner connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct ConnectionWebhook {
    /// The connection, `<module>.connection.<kind>`.
    #[schema(example = "mail.connection.smtp")]
    connection: String,
    /// Where to paste the address at the partner.
    description: String,
    /// Path of the address; its last part identifies this tenant and cannot be guessed.
    #[schema(example = "/api/v1/mail/delivery-reports/acme/Zk3v…")]
    path: String,
    /// Full address, when the server has `AUTOXIDE_HTTP_PUBLIC_URL`; otherwise put the server's
    /// public address in front of `path`.
    url: Option<String>,
}

/// List the webhook addresses of this tenant.
///
/// Requires `kernel.settings.manage`. One line per webhook an installed partner connection
/// receives (delivery reports, status updates…), by path (`order=desc`
/// reverses it); paged with `limit` / `cursor`. Each address is this tenant's own: paste it into
/// the partner's settings page. The partner's notifications are still checked with this tenant's
/// secret (signature or API key) before anything is stored.
#[utoipa::path(
    get,
    path = "/connections/webhooks",
    extensions(("x-permissions" = json!(["kernel.settings.manage"]))),
    operation_id = "list_connection_webhooks",
    security(("bearer" = [])),
    params(crate::pagination::NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of webhook addresses, by path.", body = crate::pagination::Page<ConnectionWebhook>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.settings.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_connection_webhooks(
    State(accounts): State<ProviderAccounts>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<crate::pagination::NaturalOrderPageQuery>,
) -> Result<crate::pagination::Page<ConnectionWebhook>, Error> {
    principal.require(&SETTINGS_MANAGE)?;
    let page = crate::pagination::PageRequest::try_from(page)?;
    accounts.webhook_page(&tenant, &page).await
}

pub(crate) fn routes(accounts: ProviderAccounts) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(list_connection_webhooks)).with_state(accounts)
}

/// Which page of webhook addresses.
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListConnectionWebhooks {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (by path, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of items) on the first page.
    count: Option<bool>,
}

pub(crate) fn tools(accounts: ProviderAccounts) -> Vec<Tool> {
    vec![
        Tool::new(
            "list_connection_webhooks",
            "List the webhook addresses of the current tenant: one per webhook an installed \
             partner connection receives (delivery reports, status \
             updates…), to paste into the partner's settings page.",
            move |tenant: TenantContext, _principal: Principal, input: ListConnectionWebhooks| {
                let accounts = accounts.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST.
                    let page = crate::mcp::PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .natural_page()?;
                    accounts.webhook_page(&tenant, &page).await
                }
            },
        )
        .requires(SETTINGS_MANAGE)
        .read_only(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Máy chủ giả trả `head` rồi `body_len` byte `x` (chia mảnh 64 KiB), cho mỗi kết nối.
    async fn answering(head: String, body_len: usize) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let head = head.clone();
                tokio::spawn(async move {
                    let mut request = [0u8; 4096];
                    let _ = stream.read(&mut request).await;
                    let _ = stream.write_all(head.as_bytes()).await;
                    let chunk = vec![b'x'; 64 * 1024];
                    let mut left = body_len;
                    while left > 0 {
                        let size = left.min(chunk.len());
                        if stream.write_all(&chunk[..size]).await.is_err() {
                            return;
                        }
                        left -= size;
                    }
                });
            }
        });
        format!("http://{address}/")
    }

    async fn read(url: &str, max: usize) -> Result<bytes::Bytes, BodyError> {
        let client = http_client(Duration::from_secs(10), Target::Fixed).unwrap();
        read_body(client.get(url).send().await.unwrap(), max).await
    }

    // Rà soát bảo mật 2026-11: câu trả lời của nhà cung cấp lớn hơn giới hạn không được đọc hết vào
    // bộ nhớ — cả khi khai `Content-Length`, lẫn khi không khai (đọc tới đâu đếm tới đó).
    #[tokio::test]
    async fn cau_tra_loi_qua_lon_bi_bo() {
        let declared =
            answering("HTTP/1.1 200 OK\r\nContent-Length: 5000000\r\n\r\n".to_owned(), 5_000_000)
                .await;
        assert!(matches!(read(&declared, 1024 * 1024).await, Err(BodyError::TooLarge)));
        assert_eq!(read(&declared, 8 * 1024 * 1024).await.unwrap().len(), 5_000_000);

        let undeclared =
            answering("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_owned(), 5_000_000).await;
        assert!(matches!(read(&undeclared, 1024 * 1024).await, Err(BodyError::TooLarge)));
        assert_eq!(read(&undeclared, 5_000_000).await.unwrap().len(), 5_000_000);
    }

    #[test]
    fn gioi_han_mac_dinh_va_cau_hinh() {
        let source = crate::config::ConfigSource::default();
        let mut reader = crate::config::ConfigReader::new(&source);
        let bytes = read_setting(&mut reader);
        assert_eq!(reader.finish(bytes).unwrap().0, DEFAULT_MAX_RESPONSE_BYTES);
        let source = crate::config::ConfigSource::from_pairs([(
            "AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES",
            "1000",
        )]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let bytes = read_setting(&mut reader);
        assert!(reader.finish(bytes).is_err(), "below 64 KiB is refused");
    }

    #[test]
    fn hmac_theo_vector_rfc_4231() {
        // RFC 4231, test case 2.
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(hex(&mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn moi_truong_cua_tai_khoan() {
        assert_eq!(Environment::parse(None), Some(Environment::Production));
        assert_eq!(Environment::parse(Some(" sandbox ")), Some(Environment::Sandbox));
        assert_eq!(Environment::parse(Some("test")), None);
        assert!(Environment::check("production").is_ok() && Environment::check("prod").is_err());
        assert_eq!(Environment::Sandbox.pick("https://a", "https://b"), "https://b");
        assert_eq!(Environment::default().as_str(), "production");
    }

    #[test]
    fn so_sanh_thoi_gian_hang() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }

    #[test]
    fn ack_chi_tra_ma_thanh_cong() {
        use axum::response::IntoResponse;
        assert_eq!(WebhookAck::json(201, "{}").into_response().status(), 201);
        assert_eq!(WebhookAck::json(500, "{}").into_response().status(), 200);
        assert_eq!(WebhookAck::no_content().into_response().status(), 204);
    }
}

// Thử phá hàm so chữ ký.
#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn so_sanh_thoi_gian_hang_giong_so_sanh_thuong(
            a in proptest::collection::vec(any::<u8>(), 0..64),
            b in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            prop_assert_eq!(constant_time_eq(&a, &b), a == b);
            prop_assert!(constant_time_eq(&a, &a.clone()));
        }

        #[test]
        fn hex_dai_gap_doi_va_chi_co_chu_thuong(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
            let text = hex(&bytes);
            prop_assert_eq!(text.len(), bytes.len() * 2);
            prop_assert!(text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
        }
    }
}
