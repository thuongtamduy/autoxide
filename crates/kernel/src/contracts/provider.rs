//! Shared foundation for connectors to real providers: one way
//! to build every connector a module writes (SMS gateway, mail service, partner API…)
//!
//! - **A provider account belongs to each tenant.** A connector declares each account field as a
//!   per-tenant setting in the `connection` group (`<module>.connection.<kind>.<field>`, secret fields
//!   with `.secret()` — see `crate::tenancy::settings`). A tenant sets / clears them with
//!   `PUT` / `DELETE /api/v1/kernel/settings/{name}` and tests them with `POST …/settings/{name}/test`
//!   (`ConnectionProbe`). No environment variable exists for
//!   anything that belongs to a tenant.
//! - **Read the account at runtime** with [`ProviderAccounts`] (`context.require::<ProviderAccounts>()`):
//!   a required field the tenant has not set → [`not_configured`] (`provider.not_configured`); it never
//!   falls back to another tenant's account or the server's.
//! - **Incoming webhooks** are [`crate::inbound`].
//! - **Outgoing calls** use [`http_client`] (no redirects, with a timeout; a tenant-chosen address
//!   may only be a public IP) and [`send`] (logs contain no secrets, plus metrics).
//!   Not to be called inside a write transaction. A response body larger than
//!   `AUTOXIDE_PROVIDER_MAX_RESPONSE_BYTES` is not read ([`read_body`]); the call counts as unreachable.
//! - **Signatures**: `hmac_sha256`, `hex` and `constant_time_eq` of [`crate::secret`].
//! - **API address** setting: [`api_base_url`] (`https://`, or `http://` only on a loopback host).
//!
//! Guide to writing a connector: `docs/guides/provider-adapters.md`.

mod api_url;

#[cfg(feature = "unstable")]
pub use api_url::api_base_url;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::error::{Error, ErrorKind};
use crate::tenancy::{
    DatabaseRegistry, SettingValue, TenantContext, TenantId, TenantSetting, TenantSettings,
};

struct Inner {
    settings: Arc<dyn TenantSettings>,
    registry: DatabaseRegistry,
}

/// Per-tenant provider accounts: reads a tenant's connection settings. Published by the kernel; connectors get it with
/// `context.require::<ProviderAccounts>()`. Cheap to clone.
#[derive(Clone)]
pub struct ProviderAccounts(Arc<Inner>);

impl ProviderAccounts {
    pub fn new(settings: Arc<dyn TenantSettings>, registry: DatabaseRegistry) -> Self {
        ProviderAccounts(Arc::new(Inner { settings, registry }))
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

#[cfg(test)]
mod tests;
