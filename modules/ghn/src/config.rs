//! Cấu hình của người vận hành cho bộ nối GHN: chỉ có địa chỉ API (để trỏ về máy chủ giả khi
//! test). Tài khoản GHN là của từng khách, nằm trong tài khoản hãng của `shipping`.

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};

pub(crate) const API_URL: Setting = Setting::new(
    "AUTOXIDE_GHN_API_URL",
    "Address of the Giao Hang Nhanh API for live carrier accounts. Change it only to point at a \
     test double. \
    Must be `https://`; `http://` only for localhost, 127.0.0.1 or ::1 (a local mock provider).",
)
.with_default("https://online-gateway.ghn.vn");

pub(crate) const SANDBOX_API_URL: Setting = Setting::new(
    "AUTOXIDE_GHN_SANDBOX_API_URL",
    "Address of the Giao Hang Nhanh staging API, used by carrier accounts marked `sandbox`. \
    Must be `https://`; `http://` only for localhost, 127.0.0.1 or ::1 (a local mock provider).",
)
.with_default("https://dev-online-gateway.ghn.vn");

/// Cấu hình đã đọc. Địa chỉ không có `/` cuối.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GhnConfig {
    pub api_url: String,
    pub sandbox_api_url: String,
}

impl Default for GhnConfig {
    fn default() -> Self {
        GhnConfig {
            api_url: "https://online-gateway.ghn.vn".to_owned(),
            sandbox_api_url: "https://dev-online-gateway.ghn.vn".to_owned(),
        }
    }
}

// Chỉ `https://` (`http://` chỉ cho localhost — máy giả lập khi test).
fn base(raw: &str, example: &str) -> Result<String, String> {
    autoxide_kernel::unstable::provider::api_base_url(raw, example)
}

pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<GhnConfig, Invalid> {
    let live = reader.get_with(&API_URL, |raw| base(raw, "https://online-gateway.ghn.vn"));
    // Ví dụ trong lỗi là địa chỉ sandbox, để người sửa không dán nhầm địa chỉ production vào biến sandbox.
    let sandbox =
        reader.get_with(&SANDBOX_API_URL, |raw| base(raw, "https://dev-online-gateway.ghn.vn"));
    Ok(GhnConfig { api_url: live?, sandbox_api_url: sandbox? })
}
