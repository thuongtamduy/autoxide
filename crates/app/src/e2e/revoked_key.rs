//! Key đã thu hồi bị từ chối bằng 401 (không phải 200, cũng không phải 429 của giới hạn theo key), còn giới hạn theo
//! địa chỉ chạy TRƯỚC xác thực: địa chỉ đã vượt giới hạn nhận 429 dù key nào. Tài liệu `docs/guides/api-keys.md` nêu
//! đúng hành vi này; bài giữ nó để key bị thu hồi không bao giờ lọt qua.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

const PASSWORD: &str = "correct horse battery staple";

/// Dựng app, tạo một key rồi thu hồi nó; trả về app và key đã thu hồi.
async fn app_with_revoked_key(test: &TestDatabase, settings: &[(&str, &str)]) -> (TestApp, String) {
    let mut builder = TestApp::builder(test);
    for (name, value) in settings {
        builder = builder.setting(name, value);
    }
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    let app = builder.build().await.unwrap();
    let account = NewAccount::new("root@example.com".to_owned(), "Root".to_owned())
        .password(Some(PASSWORD.to_owned()))
        .admin(true);
    app.api::<dyn Accounts>()
        .unwrap()
        .create(&TenantContext::default_on(app.database().clone()), account)
        .await
        .unwrap();
    let login = app
        .post("/api/v1/auth/login")
        .json(json!({"email": "root@example.com", "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    let session = login.json()["data"]["access_token"].as_str().unwrap().to_owned();
    let created = app
        .post("/api/v1/auth/api-keys")
        .token(&session)
        .json(json!({"name": "temp", "current_password": PASSWORD, "permissions": ["auth.users.read"]}))
        .send()
        .await
        .unwrap()
        .json();
    let key = created["data"]["key"].as_str().unwrap_or_else(|| panic!("{created}")).to_owned();
    let id = created["data"]["id"].as_str().unwrap().to_owned();
    // Trước khi thu hồi, key dùng được.
    let before = app.get("/api/v1/auth/me").token(&key).unchecked().send().await.unwrap();
    assert_eq!(before.status_code().as_u16(), 200, "{}", before.json());
    let revoked = app
        .delete(&format!("/api/v1/auth/api-keys/{id}"))
        .token(&session)
        .unchecked()
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status_code().as_u16(), 204);
    (app, key)
}

#[tokio::test]
async fn key_da_thu_hoi_tra_401_khi_dia_chi_chua_cham_gioi_han() {
    TestDatabase::run(async |test| {
        let (app, key) = app_with_revoked_key(test, &[]).await;
        for _ in 0..3 {
            let answer = app.get("/api/v1/auth/me").token(&key).unchecked().send().await.unwrap();
            assert_eq!(answer.status_code().as_u16(), 401, "{}", answer.json());
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dia_chi_vuot_gioi_han_nhan_429_truoc_khi_xet_key() {
    TestDatabase::run(async |test| {
        // Giới hạn theo địa chỉ chặt (không nạp lại trong bài), giới hạn theo key nới rộng.
        let (app, key) = app_with_revoked_key(
            test,
            &[
                ("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "1"),
                ("AUTOXIDE_HTTP_RATE_LIMIT_BURST", "12"),
                // Test không có kết nối thật: địa chỉ khách lấy từ header (chỉ request ở vòng lặp dưới gửi nó).
                ("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For"),
                ("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST", "1000"),
            ],
        )
        .await;
        let mut statuses = Vec::new();
        for _ in 0..30 {
            let answer = app
                .get("/api/v1/auth/me")
                .token(&key)
                .header("X-Forwarded-For", "203.0.113.9")
                .unchecked()
                .send()
                .await
                .unwrap();
            statuses.push(answer.status_code().as_u16());
        }
        // Không lúc nào key đã thu hồi ra 200; hết hạn mức địa chỉ thì 429, trước đó là 401.
        assert!(statuses.iter().all(|status| matches!(status, 401 | 429)), "{statuses:?}");
        assert!(statuses.contains(&401), "{statuses:?}");
        assert!(statuses.contains(&429), "{statuses:?}");
        let first_429 = statuses.iter().position(|status| *status == 429).unwrap();
        assert!(statuses[first_429..].iter().all(|status| *status == 429), "{statuses:?}");
    })
    .await
    .unwrap();
}
