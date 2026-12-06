//! API key: cách xác thực cho máy và AI agent, không cần đăng nhập bằng mật khẩu.

mod approval;
pub(crate) mod entity;
mod listing;
#[cfg(test)]
mod records_tests;
mod rotate;
mod rules;
mod service;

pub(crate) use approval::REQUIRE_APPROVAL;
pub(crate) use rotate::Rotation;
pub(crate) use rules::exists;
pub(crate) use service::{
    ApiKey, ApiKeyService, CreatedApiKey, KeyKind, NewApiKey, Reauth, invalid_api_key,
    revoke_all_in, tenant_of,
};

/// Tính năng theo gói (bước 35): tạo API key — khách bị gói giới hạn cần tính năng này.
pub(crate) const API_KEYS_FEATURE: autoxide_kernel::unstable::entitlement::Feature =
    autoxide_kernel::unstable::entitlement::Feature::new(
        "auth.api_keys",
        "Create API keys, so machines and AI agents can call the API without signing in.",
    );
