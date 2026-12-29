//! API key: cách xác thực cho máy và AI agent, không cần đăng nhập bằng mật khẩu.

mod approval;
mod authenticate;
pub(crate) mod entity;
mod figures;
mod listing;
#[cfg(test)]
mod records_tests;
mod rotate;
pub(crate) mod rules;
mod service;

pub(crate) use approval::{ACTIVE, REQUIRE_APPROVAL};
pub(crate) use authenticate::{invalid_api_key, tenant_of};
pub(crate) use figures::PendingKeys;
pub(crate) use rotate::Rotation;
pub(crate) use rules::exists;
pub(crate) use service::{
    ApiKey, ApiKeyService, CreatedApiKey, KeyKind, KeyOwner, NewApiKey, Reauth, revoke_all_in,
};
