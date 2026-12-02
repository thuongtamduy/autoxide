//! Security: permissions, signing keys, one-time tokens, rate limits, IP hashing, filtering of outbound
//! addresses, idempotency, TLS, anti-spam, keys for data at rest.

pub mod access;
pub mod antispam;
pub mod entitlement;
pub mod idempotency;
pub mod ip_hash;
pub mod net;
// Hạng thử nghiệm: bên ngoài kernel chỉ thấy qua `unstable::security`; tắt feature thì phần chỉ module dùng thành
// "không ai gọi".
#[cfg_attr(not(feature = "unstable"), allow(dead_code, unused_imports))]
pub mod keys;
mod seal;
pub mod secret;
pub mod throttle;
pub mod tls;
pub mod tokens;
