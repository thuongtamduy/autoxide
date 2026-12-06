//! Cấu hình của người vận hành cho module `einvoice_sepay` (tiền tố `AUTOXIDE_EINVOICE_SEPAY_`).
//! Tài khoản SePay eInvoice KHÔNG nằm ở đây — nó là cấu hình theo khách ([`crate::settings`]).

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};

const DEFAULT_API_URL: &str = "https://einvoice-api.sepay.vn";

pub(crate) const API_URL: Setting = Setting::new(
    "AUTOXIDE_EINVOICE_SEPAY_API_URL",
    "Address of the SePay eInvoice API that the `einvoice_sepay` adapter calls, without a \
     trailing `/`, for tenants in the `production` environment (the default). Each \
     tenant's SePay eInvoice account is a tenant setting (`einvoice_sepay.connection.api.*`), \
     not an environment variable. \
    Must be `https://`; `http://` only for localhost, 127.0.0.1 or ::1 (a local mock provider).",
)
.with_default(DEFAULT_API_URL);

const DEFAULT_SANDBOX_API_URL: &str = "https://einvoice-api-sandbox.sepay.vn";

pub(crate) const SANDBOX_API_URL: Setting = Setting::new(
    "AUTOXIDE_EINVOICE_SEPAY_SANDBOX_API_URL",
    "Address of SePay eInvoice's sandbox, used for tenants whose setting \
     `einvoice_sepay.connection.api.environment` is `sandbox`. Without a trailing `/`. \
    Must be `https://`; `http://` only for localhost, 127.0.0.1 or ::1 (a local mock provider).",
)
.with_default(DEFAULT_SANDBOX_API_URL);

#[derive(Debug, Clone)]
pub(crate) struct EInvoiceConfig {
    pub api_url: String,
    /// Địa chỉ sandbox của SePay, cho khách đặt `environment = sandbox`.
    pub sandbox_api_url: String,
}

impl Default for EInvoiceConfig {
    fn default() -> Self {
        EInvoiceConfig {
            api_url: DEFAULT_API_URL.to_owned(),
            sandbox_api_url: DEFAULT_SANDBOX_API_URL.to_owned(),
        }
    }
}

// Chỉ `https://` (`http://` chỉ cho localhost — máy giả lập khi test).
fn address(raw: &str, example: &str) -> Result<String, String> {
    autoxide_kernel::unstable::provider::api_base_url(raw, example)
}

pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<EInvoiceConfig, Invalid> {
    let api_url = reader.get_with(&API_URL, |raw| address(raw, DEFAULT_API_URL));
    // Ví dụ trong lỗi là địa chỉ sandbox, để người sửa không dán nhầm địa chỉ production vào biến sandbox.
    let sandbox_api_url =
        reader.get_with(&SANDBOX_API_URL, |raw| address(raw, DEFAULT_SANDBOX_API_URL));
    Ok(EInvoiceConfig { api_url: api_url?, sandbox_api_url: sandbox_api_url? })
}
