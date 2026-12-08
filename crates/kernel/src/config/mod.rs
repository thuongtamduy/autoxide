//! Configuration: read from environment variables (and the `.env` file), validated at startup.
//!
//! - Each variable is declared once with a [`Setting`], next to the code that uses it.
//! - [`ConfigSource`] collects raw values; [`ConfigReader`] converts types, validates, and collects every
//!   error to report them in one pass.
//! - [`Config`] is the kernel configuration. Modules read their own configuration with the same
//!   [`ConfigReader`], so kernel and module errors show up together in one message.
//!
//! Variable naming convention: the industry-standard name if one exists (`DATABASE_URL`), otherwise the
//! `AUTOXIDE_` prefix (docs/DECISIONS.md).

pub(crate) mod database;
#[cfg_attr(not(feature = "host"), allow(dead_code))]
pub(crate) mod env_example;
pub(crate) mod http;
#[cfg_attr(not(all(feature = "unstable", feature = "host")), allow(dead_code))]
pub(crate) mod kernel;
pub(crate) mod log;
#[cfg_attr(not(feature = "host"), allow(dead_code))]
pub(crate) mod manifest;
mod process;
pub(crate) mod reader;
mod setting;
pub(crate) mod source;
pub(crate) mod trace;

// Hạng ổn định: những gì một module cần để khai và đọc biến của mình.
pub use database::DatabaseBackend;
pub use reader::{ConfigReader, Invalid, parse_bool, parse_in_range};
pub use setting::Setting;

// Phần còn lại mở ra ngoài ở `crate::unstable::config` (thử nghiệm: đọc cấu hình của kernel, dựng nguồn biến) và
// `crate::host::config` (chỉ binary dùng: log, trace, in `.env.example`); trong kernel vẫn viết `crate::config::X`.
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use database::{DatabaseConfig, DatabaseUrl};
pub(crate) use http::{CorsOrigins, HttpConfig, IpRange, RateLimit, RateLimitStore};
pub(crate) use http::{RequestLogReads, SecurityHeaders};
// Trong kernel chỉ test dựng cấu hình kernel (binary dựng qua `unstable::config`).
#[cfg(test)]
pub(crate) use kernel::Config;
pub(crate) use process::ProcessConfig;
#[cfg_attr(not(feature = "unstable"), allow(unused_imports))]
pub(crate) use reader::{ConfigError, ConfigErrors, SettingValue};
pub(crate) use source::ConfigSource;
