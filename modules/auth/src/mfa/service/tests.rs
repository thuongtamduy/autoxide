//! Test của service MFA: bật, xác nhận, tắt TOTP; mã dùng một lần; giới hạn lần sai.

use std::sync::Arc;

use super::*;
use autoxide_testkit::TestDatabase;

use crate::api::{Accounts, NewAccount};

/// Mã TOTP của `secret` (base32) tại thời điểm `unix` — như ứng dụng authenticator.
pub(crate) fn code_at(secret: &str, unix: u64) -> String {
    let bytes = Secret::try_from_base32(secret).unwrap().as_bytes().to_vec();
    Builder::new().with_secret(bytes).build().unwrap().generate(unix).to_string()
}

async fn setup(test: &TestDatabase) -> (Arc<MfaService>, Uuid, TenantContext) {
    let services = crate::testing::services(test).await;
    let tenant = services.tenant.clone();
    let ada = NewAccount {
        email: "ada@example.com".to_owned(),
        name: "Ada".to_owned(),
        password: None,
        admin: false,
    };
    let ada = Accounts::create(services.users.as_ref(), &tenant, ada).await.unwrap();
    (services.mfa, ada.id, tenant)
}

#[tokio::test]
async fn bat_xac_nhan_roi_tat() {
    TestDatabase::run(async |test| {
        let (mfa, user, tenant) = setup(test).await;

        let setup = mfa.start_totp(&tenant, user, "ada@example.com").await.unwrap();
        assert_eq!(setup.secret.len(), 32);
        assert!(setup.otpauth_url.starts_with("otpauth://totp/Autoxide:ada%40example.com?"));
        assert!(!mfa.status(&tenant, user).await.unwrap().totp_enabled);

        let wrong = mfa.confirm_totp(&tenant, user, "000000", None).await.unwrap_err();
        assert_eq!(wrong.fields()[0].field, "code");
        let code = code_at(&setup.secret, unix_now());
        mfa.confirm_totp(&tenant, user, &code, None).await.unwrap();
        assert!(mfa.status(&tenant, user).await.unwrap().totp_enabled);
        let again = mfa.start_totp(&tenant, user, "ada@example.com").await.unwrap_err();
        assert_eq!(again.code(), "auth.mfa_already_enabled");

        // Mã vừa dùng để xác nhận không tắt được (đã dùng); mã của bước sau thì được.
        let next = code_at(&setup.secret, unix_now() + STEP_SECONDS);
        assert!(mfa.disable_totp(&tenant, user, &code).await.is_err());
        mfa.disable_totp(&tenant, user, &next).await.unwrap();
        assert!(!mfa.status(&tenant, user).await.unwrap().totp_enabled);
        let off = mfa.disable_totp(&tenant, user, &next).await.unwrap_err();
        assert_eq!(off.code(), "auth.mfa_not_enabled");
    })
    .await
    .unwrap();
}

/// Đoán mã để tắt TOTP: sau 5 lần sai thì bị khoá, kể cả khi gửi mã đúng.
#[tokio::test]
async fn doan_ma_tat_totp_bi_khoa() {
    TestDatabase::run(async |test| {
        let (mfa, user, tenant) = setup(test).await;
        let setup = mfa.start_totp(&tenant, user, "ada@example.com").await.unwrap();
        let start = unix_now();
        mfa.confirm_totp(&tenant, user, &code_at(&setup.secret, start), None).await.unwrap();

        for _ in 0..5 {
            let wrong = mfa.disable_totp(&tenant, user, "000000").await.unwrap_err();
            assert_eq!(wrong.fields()[0].field, "code");
        }
        let right = code_at(&setup.secret, start + STEP_SECONDS);
        let locked = mfa.disable_totp(&tenant, user, &right).await.unwrap_err();
        assert_eq!(locked.code(), "auth.mfa_locked");
        let locked = mfa.regenerate_recovery_codes(&tenant, user, &right).await.unwrap_err();
        assert_eq!(locked.code(), "auth.mfa_locked");
        assert!(mfa.status(&tenant, user).await.unwrap().totp_enabled);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn moi_ma_chi_dung_mot_lan_va_lech_toi_mot_buoc() {
    TestDatabase::run(async |test| {
        let (mfa, user, tenant) = setup(test).await;
        let setup = mfa.start_totp(&tenant, user, "ada@example.com").await.unwrap();
        let start = unix_now();
        mfa.confirm_totp(&tenant, user, &code_at(&setup.secret, start), None).await.unwrap();
        let later = start + 10 * STEP_SECONDS;

        let current = code_at(&setup.secret, later);
        assert!(mfa.verify_totp_at(&tenant, user, &current, later).await.unwrap());
        assert!(!mfa.verify_totp_at(&tenant, user, &current, later).await.unwrap());
        // Mã cũ hơn mã vừa dùng cũng bị từ chối.
        let older = code_at(&setup.secret, later - STEP_SECONDS);
        assert!(!mfa.verify_totp_at(&tenant, user, &older, later).await.unwrap());
        // Mã của bước kế được nhận (đồng hồ điện thoại nhanh 30 giây).
        let ahead = code_at(&setup.secret, later + STEP_SECONDS);
        assert!(mfa.verify_totp_at(&tenant, user, &ahead, later).await.unwrap());
        // Lệch quá một bước thì không.
        let far = code_at(&setup.secret, later + 3 * STEP_SECONDS);
        assert!(!mfa.verify_totp_at(&tenant, user, &far, later).await.unwrap());
        assert!(!mfa.verify_totp_at(&tenant, user, "12345", later).await.unwrap());
    })
    .await
    .unwrap();
}

/// Nhiều request gửi CÙNG một mã cùng lúc: đúng một bên được nhận — trên cả hai
/// database.
#[tokio::test]
async fn gui_cung_ma_dong_thoi_chi_mot_ben_duoc_nhan() {
    TestDatabase::run(async |test| {
        let (mfa, user, tenant) = setup(test).await;
        let setup = mfa.start_totp(&tenant, user, "ada@example.com").await.unwrap();
        let start = unix_now();
        mfa.confirm_totp(&tenant, user, &code_at(&setup.secret, start), None).await.unwrap();
        let later = start + 10 * STEP_SECONDS;
        let code = code_at(&setup.secret, later);

        let attempts: Vec<_> = (0..6)
            .map(|_| {
                let mfa = mfa.clone();
                let code = code.clone();
                let tenant = tenant.clone();
                tokio::spawn(async move { mfa.verify_totp_at(&tenant, user, &code, later).await })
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

/// Bắt đầu lại TOTP cùng lúc với lần xác nhận: lần xác nhận thành công thì MFA vẫn bật (lần bắt đầu lại không xoá
/// dòng đã xác nhận mà trả `auth.mfa_already_enabled`); hai việc không cùng thành công — trên cả hai database.
#[tokio::test]
async fn bat_dau_lai_cung_luc_xac_nhan_khong_xoa_ban_da_xac_nhan() {
    TestDatabase::run(async |test| {
        let (mfa, user, tenant) = setup(test).await;
        for _ in 0..5 {
            let setup = mfa.start_totp(&tenant, user, "ada@example.com").await.unwrap();
            let code = code_at(&setup.secret, unix_now());
            let (confirmed, restarted) = tokio::join!(
                mfa.confirm_totp(&tenant, user, &code, None),
                mfa.start_totp(&tenant, user, "ada@example.com"),
            );
            let enabled = mfa.status(&tenant, user).await.unwrap().totp_enabled;
            assert_eq!(enabled, confirmed.is_ok(), "{confirmed:?} {restarted:?}");
            assert!(!(confirmed.is_ok() && restarted.is_ok()));
            if let Err(error) = &restarted {
                assert_eq!(error.code(), "auth.mfa_already_enabled");
            }
            mfa.reset(&tenant, Actor::system(), user).await.unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quan_tri_vien_xoa_mfa() {
    TestDatabase::run(async |test| {
        let (mfa, user, tenant) = setup(test).await;
        let setup = mfa.start_totp(&tenant, user, "ada@example.com").await.unwrap();
        mfa.confirm_totp(&tenant, user, &code_at(&setup.secret, unix_now()), None).await.unwrap();

        mfa.reset(&tenant, Actor::system(), user).await.unwrap();
        mfa.reset(&tenant, Actor::system(), user).await.unwrap();

        assert!(!mfa.status(&tenant, user).await.unwrap().totp_enabled);
    })
    .await
    .unwrap();
}
