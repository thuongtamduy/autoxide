//! Recovery code: mỗi mã dùng một lần, sinh lại thì mã cũ hết, dùng đồng thời chỉ một bên được.

use std::sync::Arc;

use super::tests::code_at;
use super::*;
use autoxide_testkit::TestDatabase;

use crate::api::{Accounts, NewAccount};

/// Người dùng đã bật MFA; trả về service, ID, secret và bộ recovery code.
async fn enabled(
    test: &TestDatabase,
) -> (Arc<MfaService>, Uuid, String, Vec<String>, TenantContext) {
    let services = crate::testing::services(test).await;
    let tenant = services.tenant.clone();
    let ada = NewAccount {
        email: "ada@example.com".to_owned(),
        name: "Ada".to_owned(),
        password: None,
        admin: false,
    };
    let ada = Accounts::create(services.users.as_ref(), &tenant, ada).await.unwrap();
    let setup = services.mfa.start_totp(&tenant, ada.id, "ada@example.com").await.unwrap();
    let codes = services
        .mfa
        .confirm_totp(&tenant, ada.id, &code_at(&setup.secret, unix_now()), None)
        .await
        .unwrap();
    (services.mfa, ada.id, setup.secret, codes, tenant)
}

#[tokio::test]
async fn moi_recovery_code_dung_mot_lan() {
    TestDatabase::run(async |test| {
        let (mfa, user, _, codes, tenant) = enabled(test).await;
        assert_eq!(codes.len(), recovery::COUNT);

        // Gõ hoa, có khoảng trắng vẫn nhận.
        let typed = format!(" {} ", codes[0].to_uppercase());
        assert!(mfa.verify_second_factor(&tenant, user, &typed).await.unwrap());
        assert!(!mfa.verify_second_factor(&tenant, user, &codes[0]).await.unwrap());
        assert!(!mfa.verify_second_factor(&tenant, user, "aaaa-aaaa-aaaa-aaaa").await.unwrap());
        assert_eq!(mfa.status(&tenant, user).await.unwrap().recovery_codes_remaining, 9);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sinh_lai_thi_ma_cu_het_dung_duoc() {
    TestDatabase::run(async |test| {
        let (mfa, user, secret, old, tenant) = enabled(test).await;
        let next = code_at(&secret, unix_now() + STEP_SECONDS);

        // Recovery code không dùng để sinh lại được.
        let by_recovery = mfa.regenerate_recovery_codes(&tenant, user, &old[0]).await.unwrap_err();
        assert_eq!(by_recovery.code(), "validation_failed");
        let new = mfa.regenerate_recovery_codes(&tenant, user, &next).await.unwrap();

        assert_eq!(new.len(), recovery::COUNT);
        assert!(!mfa.verify_second_factor(&tenant, user, &old[1]).await.unwrap());
        assert!(mfa.verify_second_factor(&tenant, user, &new[1]).await.unwrap());
        mfa.reset(&tenant, Actor::system(), user).await.unwrap();
        assert_eq!(mfa.status(&tenant, user).await.unwrap().recovery_codes_remaining, 0);
    })
    .await
    .unwrap();
}

/// Nhiều request dùng CÙNG một recovery code cùng lúc: đúng một bên được nhận —
/// trên cả hai database.
#[tokio::test]
async fn dung_cung_recovery_code_dong_thoi() {
    TestDatabase::run(async |test| {
        let (mfa, user, _, codes, tenant) = enabled(test).await;

        let attempts: Vec<_> = (0..6)
            .map(|_| {
                let mfa = mfa.clone();
                let code = codes[3].clone();
                let tenant = tenant.clone();
                tokio::spawn(async move { mfa.verify_second_factor(&tenant, user, &code).await })
            })
            .collect();
        let mut accepted = 0;
        for attempt in attempts {
            if attempt.await.unwrap().unwrap() {
                accepted += 1;
            }
        }

        assert_eq!(accepted, 1);
    })
    .await
    .unwrap();
}
