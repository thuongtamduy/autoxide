//! Trần lần sai lớp thứ hai theo tài khoản (`guard`): chung mọi đường, bền qua lượt đăng nhập mới, khoá tăng dần,
//! an toàn đồng thời — trên cả hai database.

use std::sync::Arc;

use autoxide_kernel::error::ErrorKind;
use autoxide_kernel::event::Actor;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use super::service::tests::code_at;
use crate::session::LoginOutcome;
use crate::testing::Services;
use crate::user::NewUser;

const PASSWORD: &str = "correct horse battery staple";

fn unix_now() -> u64 {
    u64::try_from(Timestamp::now().as_unix_seconds()).unwrap()
}

/// Ada có mật khẩu và đã bật TOTP: (service, ID, secret, recovery code).
async fn setup(test: &TestDatabase) -> (Services, Uuid, String, Vec<String>) {
    let services = crate::testing::services(test).await;
    let tenant = &services.tenant;
    let input = NewUser {
        email: "ada@example.com".to_owned(),
        name: "Ada".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    let ada = services.users.create(tenant, Actor::system(), input).await.unwrap();
    let setup = services.mfa.start_totp(tenant, ada.id, &ada.email).await.unwrap();
    let code = code_at(&setup.secret, unix_now());
    let codes = services.mfa.confirm_totp(tenant, ada.id, &code, None).await.unwrap();
    (services, ada.id, setup.secret, codes)
}

/// Một lượt đăng nhập mới (đúng mật khẩu) chờ mã.
async fn challenge(services: &Services) -> String {
    let outcome =
        services.sessions.login(&services.tenant, "ada@example.com", PASSWORD, None).await.unwrap();
    match outcome {
        LoginOutcome::MfaRequired { mfa_token, .. } => mfa_token,
        LoginOutcome::Tokens(_) => panic!("expected an MFA challenge"),
    }
}

/// Cho thời gian trôi: khoá hiện tại đã hết.
async fn lock_expires(services: &Services) {
    let past = Timestamp::now() - Duration::from_secs(1);
    let tx = autoxide_testkit::all_tenants(&services.database).begin_write().await.unwrap();
    tx.sql("UPDATE auth_totp SET locked_until = :past WHERE locked_until IS NOT NULL")
        .bind("past", past)
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn locked_events(services: &Services) -> usize {
    let events = crate::testing::recorded_events(&services.database).await;
    events.iter().filter(|(name, ..)| name == "auth.mfa_locked").count()
}

/// Lần sai ở các đường khác nhau (xác nhận lại, đăng nhập với lượt mới mỗi lần, recovery code khi tắt TOTP) cộng vào
/// CÙNG một bộ đếm: tới ngưỡng thì mọi đường bị khoá, kể cả với mã đúng; chủ tài khoản được báo bằng event.
#[tokio::test]
async fn sai_xen_ke_cac_duong_va_lan_dang_nhap_moi_van_cung_mot_tran() {
    TestDatabase::run(async |test| {
        let (services, ada, secret, _) = setup(test).await;
        let tenant = &services.tenant;
        let mfa = &services.mfa;

        for _ in 0..2 {
            let wrong = mfa.reauthenticate(tenant, ada, "000000").await.unwrap_err();
            assert_eq!(wrong.fields()[0].field, "totp_code");
        }
        for _ in 0..2 {
            let fresh = challenge(&services).await;
            let wrong = services
                .sessions
                .complete_mfa(Some(tenant), &fresh, "000000", None)
                .await
                .unwrap_err();
            assert_eq!(wrong.code(), "auth.invalid_mfa_code");
        }
        let wrong = mfa.disable_totp(tenant, ada, "aaaa-aaaa-aaaa-aaaa").await.unwrap_err();
        assert_eq!(wrong.fields()[0].field, "code");
        assert_eq!(locked_events(&services).await, 1);

        let right = code_at(&secret, unix_now() + 30);
        let fresh = challenge(&services).await;
        let locked =
            services.sessions.complete_mfa(Some(tenant), &fresh, &right, None).await.unwrap_err();
        assert_eq!(locked.kind(), ErrorKind::TooManyRequests);
        assert_eq!(locked.code(), "auth.mfa_locked");
        let wait = locked.retry_after().unwrap();
        assert!((290..=300).contains(&wait), "{wait}");
        let locked = mfa.reauthenticate(tenant, ada, &right).await.unwrap_err();
        assert_eq!(locked.code(), "auth.mfa_locked");
        let locked = mfa.regenerate_recovery_codes(tenant, ada, &right).await.unwrap_err();
        assert_eq!(locked.code(), "auth.mfa_locked");
        assert!(mfa.status(tenant, ada).await.unwrap().totp_enabled);
    })
    .await
    .unwrap();
}

/// Khoá hết thì chỉ thêm MỘT lần thử; sai nữa thì khoá lâu gấp đôi (không quay về đủ lượt như cửa sổ thời gian).
/// Đúng thì bộ đếm về 0.
#[tokio::test]
async fn het_khoa_chi_them_mot_lan_roi_khoa_gap_doi_dung_thi_ve_khong() {
    TestDatabase::run(async |test| {
        let (services, ada, secret, codes) = setup(test).await;
        let tenant = &services.tenant;
        let mfa = &services.mfa;
        for _ in 0..5 {
            assert!(!mfa.check_second_factor(tenant, ada, "000000", true).await.unwrap());
        }
        lock_expires(&services).await;
        assert!(!mfa.check_second_factor(tenant, ada, "000000", true).await.unwrap());
        let locked = mfa.check_second_factor(tenant, ada, "000000", true).await.unwrap_err();
        let wait = locked.retry_after().unwrap();
        assert!((590..=600).contains(&wait), "{wait}");
        // Mỗi lần khoá một event (bắt đầu, rồi dài thêm).
        assert_eq!(locked_events(&services).await, 2);

        lock_expires(&services).await;
        assert!(mfa.check_second_factor(tenant, ada, &codes[0], true).await.unwrap());
        // Về 0: lại đủ năm lần trước khi khoá.
        for _ in 0..4 {
            assert!(!mfa.check_second_factor(tenant, ada, "000000", true).await.unwrap());
        }
        let right = code_at(&secret, unix_now() + 30);
        assert!(mfa.check_second_factor(tenant, ada, &right, false).await.unwrap());
    })
    .await
    .unwrap();
}

/// Quản trị viên xoá MFA (đường khôi phục): bộ đếm và khoá mất theo; bật lại thì kiểm mã như thường.
#[tokio::test]
async fn quan_tri_vien_xoa_mfa_thi_het_khoa() {
    TestDatabase::run(async |test| {
        let (services, ada, _, _) = setup(test).await;
        let tenant = &services.tenant;
        let mfa = &services.mfa;
        for _ in 0..5 {
            assert!(!mfa.check_second_factor(tenant, ada, "000000", true).await.unwrap());
        }
        mfa.reset(tenant, Actor::system(), ada).await.unwrap();
        let setup = mfa.start_totp(tenant, ada, "ada@example.com").await.unwrap();
        let start = unix_now();
        mfa.confirm_totp(tenant, ada, &code_at(&setup.secret, start), None).await.unwrap();
        let right = code_at(&setup.secret, start + 30);
        assert!(mfa.check_second_factor(tenant, ada, &right, false).await.unwrap());
    })
    .await
    .unwrap();
}

/// Nhiều lần đoán bắn cùng lúc (qua cả đường đăng nhập lẫn xác nhận lại): không bao giờ quá ngưỡng lượt được kiểm,
/// và tài khoản bị khoá sau đó — trên cả hai database.
#[tokio::test]
async fn doan_dong_thoi_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let (services, ada, secret, _) = setup(test).await;
        let services = Arc::new(services);
        let mut tokens = Vec::new();
        for _ in 0..8 {
            tokens.push(challenge(&services).await);
        }
        let mut attempts = Vec::new();
        for (index, token) in tokens.into_iter().enumerate() {
            let shared = services.clone();
            attempts.push(tokio::spawn(async move {
                let services = shared;
                let tenant = &services.tenant;
                if index % 2 == 0 {
                    let outcome =
                        services.sessions.complete_mfa(Some(tenant), &token, "000000", None).await;
                    outcome.map(|_| ())
                } else {
                    services.mfa.reauthenticate(tenant, ada, "000000").await
                }
            }));
            let services = services.clone();
            attempts.push(tokio::spawn(async move {
                services
                    .mfa
                    .check_second_factor(&services.tenant, ada, "000000", true)
                    .await
                    .map(|_| ())
            }));
        }
        let mut checked = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                Err(error) if error.code() == "auth.mfa_locked" => {}
                _ => checked += 1,
            }
        }
        assert!(checked <= 5, "{checked} guesses were checked");
        let right = code_at(&secret, unix_now() + 30);
        let locked = services.mfa.reauthenticate(&services.tenant, ada, &right).await.unwrap_err();
        assert_eq!(locked.code(), "auth.mfa_locked");
    })
    .await
    .unwrap();
}

/// Người chỉ biết mật khẩu khoá ô mã TOTP; chủ tài khoản vẫn vào bằng recovery code (không chịu khoá, đúng thì bộ đếm về
/// 0). Recovery code sai lúc khoá vẫn trả lỗi khoá (không lộ đúng / sai); TOTP đúng lúc khoá vẫn bị từ chối.
#[tokio::test]
async fn dang_khoa_van_nhan_recovery_code() {
    TestDatabase::run(async |test| {
        let (services, ada, secret, codes) = setup(test).await;
        let tenant = &services.tenant;
        let mfa = &services.mfa;
        for _ in 0..5 {
            assert!(!mfa.check_second_factor(tenant, ada, "000000", true).await.unwrap());
        }
        let right = code_at(&secret, unix_now() + 30);
        let locked = mfa.check_second_factor(tenant, ada, &right, true).await.unwrap_err();
        assert_eq!(locked.code(), "auth.mfa_locked");
        let wrong = mfa.check_second_factor(tenant, ada, "aaaa-aaaa-aaaa-aaaa", true).await;
        assert_eq!(wrong.unwrap_err().code(), "auth.mfa_locked");
        // Đường không nhận recovery code (xác nhận lại bằng TOTP): vẫn khoá.
        let refused = mfa.check_second_factor(tenant, ada, &codes[1], false).await.unwrap_err();
        assert_eq!(refused.code(), "auth.mfa_locked");

        // Bước hai của đăng nhập bằng recovery code: vào được.
        let fresh = challenge(&services).await;
        services.sessions.complete_mfa(Some(tenant), &fresh, &codes[0], None).await.unwrap();
        // Mã đã dùng không dùng lại; bộ đếm về 0: lại đủ năm lần trước khi khoá.
        for _ in 0..4 {
            assert!(!mfa.check_second_factor(tenant, ada, "000000", true).await.unwrap());
        }
        assert!(mfa.check_second_factor(tenant, ada, &right, false).await.unwrap());
    })
    .await
    .unwrap();
}

/// Mã dự phòng được lọc trước bằng bản vừa commit (`read_latest`, không mở transaction ghi cho mã sai): bản đọc trễ
/// (`freeze_reads`) không thấy bộ mã vừa tạo lại, nhưng mã mới vẫn dùng được, mã cũ và mã đã dùng thì không.
#[tokio::test]
async fn ma_du_phong_vua_tao_lai_dung_duoc_khi_ban_doc_tre() {
    TestDatabase::run(async |test| {
        let (services, ada, secret, old) = setup(test).await;
        let tenant = &services.tenant;
        let mfa = &services.mfa;
        test.freeze_reads(&services.database).await.unwrap();
        let right = code_at(&secret, unix_now() + 30);
        let fresh = mfa.regenerate_recovery_codes(tenant, ada, &right).await.unwrap();
        assert!(!mfa.check_second_factor(tenant, ada, &old[0], true).await.unwrap());
        assert!(mfa.check_second_factor(tenant, ada, &fresh[0], true).await.unwrap());
        assert!(!mfa.check_second_factor(tenant, ada, &fresh[0], true).await.unwrap());
    })
    .await
    .unwrap();
}
