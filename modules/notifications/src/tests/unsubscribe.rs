//! Huỷ nhận một chạm (RFC 8058) trong email của loại tin tắt được, cả SQLite và Postgres: hộp thư POST link trong
//! `List-Unsubscribe` không cần đăng nhập hay header khách; email của đúng loại tin đó tắt cho đúng người nhận. Token
//! sửa hay mang sang khách khác không dùng được; GET không huỷ; tin bảo mật không có link.

use super::*;

/// Đường dẫn (từ `/api/…`) của link huỷ nhận trong thư cuối cùng.
fn unsubscribe_path(fx: &Fixture) -> String {
    let mails = fx.mails.sent();
    let mail = mails.last().unwrap();
    let (_, value) =
        mail.headers.iter().find(|(name, _)| name == "List-Unsubscribe").unwrap().clone();
    let url = value.trim_start_matches('<').trim_end_matches('>');
    let path = url.strip_prefix("https://app.example.test").unwrap();
    assert!(path.starts_with("/api/v1/notifications/public/unsubscribe/"), "{path}");
    path.to_owned()
}

async fn post(app: &TestApp, path: &str) -> StatusCode {
    let answer = app
        .post(path)
        .header("content-type", "application/x-www-form-urlencoded")
        .bytes("List-Unsubscribe=One-Click")
        .unchecked()
        .send()
        .await
        .unwrap();
    answer.status_code()
}

/// Máy chủ có địa chỉ `https` (RFC 8058: link một chạm phải là `https`) và một khách khác.
async fn https_fixture(test: &TestDatabase) -> Fixture {
    fixture_site(test, "20", None, true, Some("https://app.example.test")).await
}

/// Tuỳ chọn email của alice cho `shop.order_shipped` (`GET /me/preferences`).
async fn email_enabled(fx: &Fixture) -> bool {
    let (_, preferences) = call(&fx.app, "GET", "/me/preferences", "alice", None).await;
    let kind = preferences["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "shop.order_shipped")
        .unwrap();
    let email = kind["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|channel| channel["channel"] == "email")
        .unwrap();
    email["enabled"].as_bool().unwrap()
}

#[tokio::test]
async fn mot_cham_tat_email_cua_dung_loai_tin() {
    TestDatabase::run(async |test| {
        let fx = https_fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "u-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let path = unsubscribe_path(&fx);
        let post_header = fx.mails.sent()[0]
            .headers
            .iter()
            .find(|(name, _)| name == "List-Unsubscribe-Post")
            .cloned();
        assert_eq!(post_header.unwrap().1, "List-Unsubscribe=One-Click");

        // Trình quét link (GET) không huỷ.
        let got = fx.app.get(&path).unchecked().send().await.unwrap().status_code();
        assert_ne!(got, StatusCode::NO_CONTENT);
        // Token sửa một ký tự, hay mang sang khách khác: không dùng được, như nhau.
        let token = path.rsplit('/').next().unwrap().to_owned();
        let flipped = format!(
            "{}{}",
            &token[..token.len() - 1],
            if token.ends_with('0') { "1" } else { "0" }
        );
        let other = fx.app.tenant("other").await.unwrap().id().as_uuid().simple().to_string();
        for bad in [flipped, format!("t{other}.{token}"), "x".repeat(72)] {
            let status =
                post(&fx.app, &format!("/api/v1/notifications/public/unsubscribe/{bad}")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        }
        assert!(email_enabled(&fx).await);
        assert_eq!(post(&fx.app, &path).await, StatusCode::NO_CONTENT);
        // Gọi lại: không đổi gì thêm, vẫn thành công.
        assert_eq!(post(&fx.app, &path).await, StatusCode::NO_CONTENT);
        assert!(!email_enabled(&fx).await);
        // Tin sau: email bỏ, hộp thư trong ứng dụng vẫn nhận.
        let sent = fx.mails.sent().len();
        let outcome = fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "u-2")).await.unwrap();
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), sent, "{outcome:?}");
        assert!(outcome.skipped.iter().any(|skip| skip.channel == Channel::Email), "{outcome:?}");
    })
    .await
    .unwrap();
}

/// Khách không mặc định: token mang tiền tố khách, gọi trên tên miền chính không header vẫn tắt đúng ở khách đó; bỏ
/// tiền tố (đưa phần thô sang khách mặc định) thì không dùng được.
#[tokio::test]
async fn khach_khac_qua_tien_to_token() {
    TestDatabase::run(async |test| {
        let fx = https_fixture(test).await;
        let other = fx.app.tenant("other").await.unwrap();
        fx.notifier.notify(other.id(), to_alice(&SHIPPED, "o-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let path = unsubscribe_path(&fx);
        let token = path.rsplit('/').next().unwrap().to_owned();
        let (prefix, raw) = token.split_once('.').unwrap();
        assert_eq!(prefix, format!("t{}", other.id().as_uuid().simple()));
        let moved = format!("/api/v1/notifications/public/unsubscribe/{raw}");
        assert_eq!(post(&fx.app, &moved).await, StatusCode::BAD_REQUEST);
        assert!(email_enabled(&fx).await, "the default tenant is untouched");

        assert_eq!(post(&fx.app, &path).await, StatusCode::NO_CONTENT);
        let outcome = fx.notifier.notify(other.id(), to_alice(&SHIPPED, "o-2")).await.unwrap();
        assert!(outcome.skipped.iter().any(|skip| skip.channel == Channel::Email), "{outcome:?}");
        assert!(email_enabled(&fx).await, "the default tenant is still untouched");
    })
    .await
    .unwrap();
}

/// Máy chủ chạy `http://` (máy phát triển): không gắn link (hộp thư chỉ nhận link `https`).
#[tokio::test]
async fn site_http_khong_gan_link() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "h-1")).await.unwrap();
        run_jobs(&fx.app).await;
        assert!(fx.mails.sent()[0].headers.is_empty(), "{:?}", fx.mails.sent()[0].headers);
    })
    .await
    .unwrap();
}

/// Tin bảo mật không tắt được: thư không có link huỷ nhận.
#[tokio::test]
async fn tin_bao_mat_khong_co_link_huy() {
    TestDatabase::run(async |test| {
        let fx = https_fixture(test).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SIGN_IN, "s-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let mails = fx.mails.sent();
        assert_eq!(mails.len(), 1);
        assert!(mails[0].headers.is_empty(), "{:?}", mails[0].headers);
    })
    .await
    .unwrap();
}
