//! Cấu hình của người vận hành cho module `sepay` (tiền tố `AUTOXIDE_SEPAY_`). Tài khoản SePay
//! KHÔNG nằm ở đây — nó là cấu hình theo khách ([`crate::settings`]).

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};

pub(crate) const API_URL: Setting = Setting::new(
    "AUTOXIDE_SEPAY_API_URL",
    "Address of the SePay API (v2) that the `sepay` adapter calls, without a trailing `/`. \
     Change it only to point at a SePay sandbox or a test server; each tenant's SePay account is \
     a tenant setting (`sepay.connection.bank.*`), not an environment variable. \
    Must be `https://`; `http://` only for localhost, 127.0.0.1 or ::1 (a local mock provider).",
)
.with_default("https://userapi.sepay.vn/v2");

#[derive(Debug, Clone)]
pub(crate) struct SepayConfig {
    pub api_url: String,
}

impl Default for SepayConfig {
    fn default() -> Self {
        SepayConfig { api_url: "https://userapi.sepay.vn/v2".to_owned() }
    }
}

pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<SepayConfig, Invalid> {
    // Chỉ `https://` (`http://` chỉ cho localhost — máy giả lập khi test).
    let api_url = reader.get_with(&API_URL, |raw| {
        autoxide_kernel::unstable::provider::api_base_url(raw, "https://userapi.sepay.vn/v2")
    })?;
    Ok(SepayConfig { api_url })
}
