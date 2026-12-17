//! Chính sách đăng nhập theo khách: độ dài mật khẩu tối thiểu, thời hạn phiên, tên
//! trong app xác thực. Khách chỉ siết hơn máy chủ; khách khác không bị ảnh hưởng. Chạy trên cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::time::Timestamp;
use autoxide_organizations::api::OrgDirectory;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use crate::http::test_support::{PASSWORD, app_built, call, call_with};
use crate::registration_tests::OrgValues;

/// Mật khẩu 17 ký tự: đủ mức của máy chủ (15), thiếu mức 18 của khách.
const SEVENTEEN: &str = "seventeen letters";
/// Khách của `ada` (khách mặc định), nêu bằng header như mọi request chưa đăng nhập khi có nhiều khách.
const HOME: [(&str, &str); 1] = [("autoxide-tenant", "default")];

async fn login(app: &autoxide_testkit::TestApp) -> Value {
    let body = json!({"email": "ada@example.com", "password": PASSWORD});
    let (status, _, login) = call_with(app, "POST", "/login", &HOME, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{login}");
    login["data"].clone()
}

fn expires_in_days(tokens: &Value) -> i64 {
    let at: Timestamp = tokens["refresh_token_expires_at"].as_str().unwrap().parse().unwrap();
    (at - Timestamp::now()).as_secs().div_euclid(86_400)
}

#[tokio::test]
async fn chinh_sach_cua_khach_chi_ap_cho_khach_do() {
    TestDatabase::run(async |test| {
        let orgs = Arc::new(OrgValues::default());
        let provided: Arc<dyn OrgDirectory> = orgs.clone();
        let (app, services) = app_built(test, true, |builder| {
            builder.tenant("b").provide::<dyn OrgDirectory>(provided)
        })
        .await;
        let home = services.tenant.id();
        orgs.set(home, "auth.password_min_length", json!(18));
        orgs.set(home, "auth.session_idle_minutes", json!(1440));
        orgs.set(home, "auth.totp_issuer", json!("Shop A"));

        // Mật khẩu: khách siết lên 18; khách `b` vẫn theo máy chủ (15).
        let body = json!({"email": "bob@example.com", "name": "Bob", "password": SEVENTEEN});
        let (status, _, refused) =
            call_with(&app, "POST", "/registrations", &HOME, Some(body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["errors"][0]["field"], "password", "{refused}");
        assert!(refused["errors"][0].to_string().contains("18"), "{refused}");
        let other = json!({"email": "bob@example.com", "name": "Bob", "password": SEVENTEEN});
        let headers = [("autoxide-tenant", "b")];
        let (status, _, accepted) =
            call_with(&app, "POST", "/registrations", &headers, Some(other)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");

        // Phiên: 1 ngày thay vì 30 của máy chủ; làm mới cũng theo mức của khách.
        let tokens = login(&app).await;
        assert_eq!(expires_in_days(&tokens), 0, "{tokens}");
        let body = json!({"refresh_token": tokens["refresh_token"]});
        let (status, _, refreshed) = call_with(&app, "POST", "/refresh", &HOME, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{refreshed}");
        assert_eq!(expires_in_days(&refreshed["data"]), 0, "{refreshed}");

        // Tên trong app xác thực.
        let bearer = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
        let body = json!({"current_password": PASSWORD});
        let (status, _, setup) =
            call(&app, "POST", "/me/mfa/totp", Some(&bearer), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{setup}");
        let url = setup["data"]["otpauth_url"].as_str().unwrap();
        assert!(url.contains("issuer=Shop%20A"), "{url}");

        // Khách đặt lỏng hơn máy chủ (90 ngày > 30): bị bỏ qua, vẫn 30 ngày.
        orgs.set(home, "auth.session_idle_minutes", json!(90 * 1440));
        let days = expires_in_days(&login(&app).await);
        assert!((29..=30).contains(&days), "{days}");
    })
    .await
    .unwrap();
}

/// `auth.session_idle_minutes` lưu bằng đường khác (chuyển dữ liệu) vượt trần hay rất lớn: kẹp, không tràn phép tính,
/// không dài hơn máy chủ; dưới 5 phút thành 5 (chặt hơn, không rơi về mặc định).
#[tokio::test]
async fn session_idle_luu_ngoai_khoang_bi_kep() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let orgs = Arc::new(OrgValues::default());
        let provided: Arc<dyn OrgDirectory> = orgs.clone();
        let policy = crate::policy::TenantPolicy::new(Some(provided));
        let tenant = &services.tenant;
        let server = autoxide_kernel::time::Duration::from_days(400);
        for (stored, minutes) in [
            (json!(600_000), 525_600),
            (json!(i64::MAX), 525_600),
            (json!(0), 5),
            (json!(-3), 5),
            (json!(60), 60),
        ] {
            orgs.set(tenant.id(), "auth.session_idle_minutes", stored.clone());
            let ttl = policy.session_ttl(tenant, server).await.unwrap();
            assert_eq!(ttl, autoxide_kernel::time::Duration::from_mins(minutes), "{stored}");
        }
    })
    .await
    .unwrap();
}

/// Đổi tên từ `auth.session_days`: giá trị khách đã đặt (ngày) chuyển sang phút, không về mặc định; giá trị không chuyển
/// được (ngoài khoảng, không phải số) thì `None` — kho cài đặt giữ ở khoá cũ và báo.
#[test]
fn session_days_cu_chuyen_sang_phut() {
    let setting = crate::settings::SESSION_IDLE_MINUTES;
    assert_eq!(setting.old_key(), Some("auth.session_days"));
    assert_eq!(setting.convert_old(&json!(1)), Some(json!(1440)));
    assert_eq!(setting.convert_old(&json!(365)), Some(json!(525_600)));
    assert_eq!(setting.convert_old(&json!(0)), None);
    assert_eq!(setting.convert_old(&json!(400)), None);
    assert_eq!(setting.convert_old(&json!("7")), None);
}

/// Khách còn giá trị ở khoá cũ `auth.session_days` (chưa chuyển): vẫn áp, đã chuyển sang phút — không về 30 ngày.
#[tokio::test]
async fn gia_tri_con_o_khoa_cu_van_ap() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let orgs = Arc::new(OrgValues::default());
        let provided: Arc<dyn OrgDirectory> = orgs.clone();
        let policy = crate::policy::TenantPolicy::new(Some(provided));
        let tenant = &services.tenant;
        let server = autoxide_kernel::time::Duration::from_days(30);
        orgs.set(tenant.id(), "auth.session_days", json!(1));
        let ttl = policy.session_ttl(tenant, server).await.unwrap();
        assert_eq!(ttl, autoxide_kernel::time::Duration::from_days(1));
        // Khoá mới có giá trị thì khoá mới thắng.
        orgs.set(tenant.id(), "auth.session_idle_minutes", json!(60));
        let ttl = policy.session_ttl(tenant, server).await.unwrap();
        assert_eq!(ttl, autoxide_kernel::time::Duration::from_mins(60));
    })
    .await
    .unwrap();
}

/// Khách đặt 60 phút: refresh token sống đúng khoảng một giờ; token quá hạn bị từ chối (401).
#[tokio::test]
async fn khach_dat_60_phut_token_song_mot_gio() {
    TestDatabase::run(async |test| {
        let orgs = Arc::new(OrgValues::default());
        let provided: Arc<dyn OrgDirectory> = orgs.clone();
        let (app, services) =
            app_built(test, false, |builder| builder.provide::<dyn OrgDirectory>(provided)).await;
        orgs.set(services.tenant.id(), "auth.session_idle_minutes", json!(60));
        let tokens = login(&app).await;
        let at: Timestamp = tokens["refresh_token_expires_at"].as_str().unwrap().parse().unwrap();
        let left = (at - Timestamp::now()).as_secs();
        assert!((3500..=3600).contains(&left), "{left}");
        // 61 phút sau: lùi mọi mốc của token 61 phút.
        crate::testing::write_sql(
            &services.database,
            "UPDATE auth_refresh_token SET expires_at = created_at",
        )
        .await;
        let body = json!({"refresh_token": tokens["refresh_token"]});
        let (status, _, refused) = call_with(&app, "POST", "/refresh", &HOME, Some(body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    })
    .await
    .unwrap();
}
