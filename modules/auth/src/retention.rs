//! Thời hạn lưu dữ liệu cá nhân của module `auth`, đọc từ cấu hình đang có (`Module::retention`).

use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};

use crate::config::{self, AuthConfig};

pub(crate) fn policies(config: &AuthConfig) -> Vec<RetentionPolicy> {
    let days = u32::try_from(config.refresh_token_ttl.as_secs() / 86_400).unwrap_or(u32::MAX);
    vec![
        RetentionPolicy::new(
            "auth.accounts",
            "Accounts (email, name, password hash); kept until the account is deleted.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
        RetentionPolicy::new(
            "auth.sessions",
            "Sign-in sessions and refresh tokens (hashed).",
            DataCategory::Security,
            Keep::Days(days.max(1)),
        )
        .setting(config::SESSION_IDLE_MINUTES.name),
        RetentionPolicy::new(
            "auth.phones",
            "Verified phone number of an account and the number waiting for its code (the code only hashed); \
             kept until the owner removes it or the account is deleted.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
        RetentionPolicy::new(
            "auth.identity_verifications",
            "How the identity of an account was verified (method, provider, time, kind of document, the staff member who \
             checked it, the provider's reference only hashed), never who the person is; kept until it is removed or \
             the account is deleted.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
    ]
}
