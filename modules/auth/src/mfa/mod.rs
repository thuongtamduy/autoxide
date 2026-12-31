//! MFA (xác thực nhiều lớp): TOTP — mã 6 chữ số đổi mỗi 30 giây trong ứng dụng
//! authenticator trên điện thoại (RFC 6238) — và recovery code dùng một lần khi mất
//! thiết bị.

mod cascade;
pub(crate) mod entity;
mod guard;
mod policy;
mod recovery;
pub(crate) mod service;

pub(crate) use cascade::{remove_in, totp_enabled_in};
pub(crate) use policy::{MfaPolicy, REQUIRE_MFA, RequireMfaGuard};
#[cfg(test)]
pub(crate) use recovery::replace as replace_recovery_codes;
pub(crate) use service::{MfaService, MfaStatus, Remover, TotpSetup};

#[cfg(test)]
mod guard_tests;
