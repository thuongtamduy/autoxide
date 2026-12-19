//! Đếm lượt đăng nhập theo email: lần đúng song song, mạng quen, khối IPv6. Chạy trên SQLite và Postgres.

use std::net::IpAddr;
use std::sync::Arc;

use autoxide_kernel::access::Realm;
use autoxide_kernel::event::Actor;
use autoxide_testkit::TestDatabase;

use crate::testing::{Services, services};
use crate::user::NewUser;

const PASSWORD: &str = "correct horse battery staple";
const EMAIL: &str = "ada@example.com";

async fn with_ada(test: &TestDatabase) -> Arc<Services> {
    let services = services(test).await;
    let input = NewUser {
        email: EMAIL.to_owned(),
        name: "Ada".to_owned(),
        password: Some(PASSWORD.to_owned()),
    };
    services.users.create(&services.tenant, Actor::system(), input).await.unwrap();
    Arc::new(services)
}

async fn login(services: &Services, password: &str, ip: &str) -> Result<(), String> {
    let ip: IpAddr = ip.parse().unwrap();
    let tenant = &services.tenant;
    services
        .sessions
        .login_in(tenant, Realm::Staff, EMAIL, password, Some(ip), None)
        .await
        .map(|_| ())
        .map_err(|error| error.code().to_owned())
}

/// Nhiều lần đăng nhập ĐÚNG cùng lúc: không lần nào bị báo khoá vì sai quá nhiều; lần nào phải chờ thì chỉ chờ một
/// giây (`auth.login_busy`), thử lại là vào.
#[tokio::test]
async fn dang_nhap_dung_song_song_khong_bi_khoa() {
    TestDatabase::run(async |test| {
        let services = with_ada(test).await;
        let attempts: Vec<_> = (0..12)
            .map(|_| {
                let services = services.clone();
                tokio::spawn(async move { login(&services, PASSWORD, "203.0.113.7").await })
            })
            .collect();
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(()) => {}
                Err(code) => assert_eq!(code, "auth.login_busy"),
            }
        }
        login(&services, PASSWORD, "203.0.113.7").await.unwrap();
    })
    .await
    .unwrap();
}

/// Lần sai song song vẫn không được kiểm quá trần: sau đó cặp email + mạng bị khoá.
#[tokio::test]
async fn sai_song_song_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let services = with_ada(test).await;
        let attempts: Vec<_> = (0..20)
            .map(|_| {
                let services = services.clone();
                tokio::spawn(
                    async move { login(&services, "wrong password!", "203.0.113.7").await },
                )
            })
            .collect();
        let mut checked = 0;
        for attempt in attempts {
            if attempt.await.unwrap() == Err("auth.invalid_credentials".to_owned()) {
                checked += 1;
            }
        }
        assert!(checked <= 5, "{checked} wrong passwords were checked");
        assert_eq!(
            login(&services, PASSWORD, "203.0.113.7").await.unwrap_err(),
            "auth.login_throttled"
        );
    })
    .await
    .unwrap();
}

/// Sai từ nhiều mạng lạ khoá cả email với mạng lạ, nhưng không khoá chủ tài khoản ở mạng đã đăng nhập đúng trước đó.
#[tokio::test]
async fn mang_quen_khong_bi_tran_ca_email_khoa() {
    TestDatabase::run(async |test| {
        let services = with_ada(test).await;
        login(&services, PASSWORD, "198.51.100.9").await.unwrap();
        for network in 0..10 {
            let ip = format!("203.0.{network}.7");
            for _ in 0..5 {
                assert_eq!(
                    login(&services, "wrong password!", &ip).await.unwrap_err(),
                    "auth.invalid_credentials"
                );
            }
        }
        // Mạng lạ khác: trần của cả email đã đầy.
        assert_eq!(
            login(&services, PASSWORD, "192.0.2.1").await.unwrap_err(),
            "auth.login_throttled"
        );
        // Mạng quen: vẫn vào.
        login(&services, PASSWORD, "198.51.100.9").await.unwrap();
    })
    .await
    .unwrap();
}

/// IPv6: các khối /64 trong cùng một /56 dùng chung một bộ đếm.
#[tokio::test]
async fn ipv6_dem_theo_khoi_56() {
    TestDatabase::run(async |test| {
        let services = with_ada(test).await;
        for block in 0..5 {
            let ip = format!("2001:db8:0:{block:x}::1");
            assert_eq!(
                login(&services, "wrong password!", &ip).await.unwrap_err(),
                "auth.invalid_credentials"
            );
        }
        assert_eq!(
            login(&services, PASSWORD, "2001:db8:0:ff::1").await.unwrap_err(),
            "auth.login_throttled"
        );
        // /56 khác: bộ đếm riêng.
        login(&services, PASSWORD, "2001:db8:0:100::1").await.unwrap();
    })
    .await
    .unwrap();
}

/// Mật khẩu đặt lại: mạng quen với mật khẩu cũ không còn là mạng quen.
#[tokio::test]
async fn dat_lai_mat_khau_quen_mang_quen() {
    TestDatabase::run(async |test| {
        let services = with_ada(test).await;
        login(&services, PASSWORD, "198.51.100.9").await.unwrap();
        let ada = services.users.find_by_email(&services.tenant, EMAIL).await.unwrap().unwrap();
        let new = "a brand new passphrase";
        services
            .users
            .recover_password(&services.tenant, Actor::user(ada.id), ada.id, new.to_owned())
            .await
            .unwrap();
        for network in 0..10 {
            let ip = format!("203.0.{network}.7");
            for _ in 0..5 {
                let _ = login(&services, "wrong password!", &ip).await;
            }
        }
        assert_eq!(
            login(&services, new, "198.51.100.9").await.unwrap_err(),
            "auth.login_throttled"
        );
    })
    .await
    .unwrap();
}

/// Sai mật khẩu với tài khoản có thật: mỗi lần một event `auth.sign_in_failed` gắn với tài khoản, lần bật khoá thêm
/// `auth.login_throttled` (một lần); lần gõ lúc đang khoá và email lạ không ghi event. Client nhận lỗi như cũ.
#[tokio::test]
async fn sai_mat_khau_ghi_event_gan_tai_khoan() {
    TestDatabase::run(async |test| {
        let services = with_ada(test).await;
        let ada = services.users.find_by_email(&services.tenant, EMAIL).await.unwrap().unwrap().id;
        for _ in 0..5 {
            assert_eq!(
                login(&services, "wrong password!!", "198.51.100.7").await.unwrap_err(),
                "auth.invalid_credentials"
            );
        }
        assert_eq!(
            login(&services, "wrong password!!", "198.51.100.7").await.unwrap_err(),
            "auth.login_throttled"
        );
        // Email lạ: không có tài khoản để gắn, không event.
        let ip: IpAddr = "198.51.100.8".parse().unwrap();
        let unknown = services
            .sessions
            .login_in(
                &services.tenant,
                Realm::Staff,
                "ghost@example.com",
                "wrong password!!",
                Some(ip),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(unknown.code(), "auth.invalid_credentials");

        // Event ghi trên task riêng sau khi trả lời: chờ tới khi đủ (tối đa vài giây).
        let mut events = Vec::new();
        for _ in 0..200 {
            events = crate::testing::recorded_events(&services.database).await;
            if events
                .iter()
                .filter(|(name, ..)| {
                    name.starts_with("auth.sign_in_failed") || name == "auth.login_throttled"
                })
                .count()
                >= 6
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let subject = format!("auth.user:{ada}");
        let failed: Vec<&String> = events
            .iter()
            .filter(|(name, ..)| name == "auth.sign_in_failed")
            .map(|(_, _, about, payload)| {
                assert_eq!(about.as_deref(), Some(subject.as_str()));
                payload
            })
            .collect();
        assert_eq!(failed.len(), 5, "{events:?}");
        assert!(
            failed[..4].iter().all(|payload| payload.contains(r#""locked":false"#)),
            "{failed:?}"
        );
        assert!(failed[4].contains(r#""locked":true"#), "{failed:?}");
        let locks: Vec<_> =
            events.iter().filter(|(name, ..)| name == "auth.login_throttled").collect();
        assert_eq!(locks.len(), 1, "{events:?}");
        assert!(locks[0].3.contains(r#""scope":"network""#), "{locks:?}");
        assert!(!events.iter().any(|(.., payload)| payload.contains("wrong password")));
    })
    .await
    .unwrap();
}
