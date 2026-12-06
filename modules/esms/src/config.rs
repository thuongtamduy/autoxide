//! Cấu hình của người vận hành cho module `esms`. Tài khoản eSMS KHÔNG ở đây: nó là cấu hình của
//! từng khách (`crate::account`).

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};

pub(crate) const API_URL: Setting = Setting::new(
    "AUTOXIDE_ESMS_API_URL",
    "Address of the eSMS API. Change it only to point at a test server; every tenant's eSMS \
     account (API key, secret key, brandname) is a tenant setting, not an environment variable. \
    Must be `https://`; `http://` only for localhost, 127.0.0.1 or ::1 (a local mock provider).",
)
.with_default("https://rest.esms.vn");

#[derive(Debug, Clone)]
pub(crate) struct EsmsConfig {
    /// Không có `/` cuối.
    pub api_url: String,
}

impl EsmsConfig {
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        // Chỉ `https://` (`http://` chỉ cho localhost — máy giả lập khi test).
        let api_url = reader.get_with(&API_URL, |raw| {
            autoxide_kernel::unstable::provider::api_base_url(raw, "https://rest.esms.vn")
        });
        Ok(EsmsConfig { api_url: api_url? })
    }
}
