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

/// Gói giả: `locked` → khách chỉ đọc (khách mặc định không chịu gói, nên test dùng khách `other`).
#[derive(Default)]
pub(super) struct Plan {
    pub(super) locked: std::sync::atomic::AtomicBool,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::Entitlements for Plan {
    async fn snapshot(
        &self,
        _: TenantId,
    ) -> Result<Arc<autoxide_kernel::unstable::entitlement::TenantEntitlements>, Error> {
        let mut plan = autoxide_kernel::unstable::entitlement::TenantEntitlements::default();
        if self.locked.load(std::sync::atomic::Ordering::SeqCst) {
            plan.access = autoxide_kernel::unstable::entitlement::TenantAccess::ReadOnly;
        }
        Ok(Arc::new(plan))
    }

    async fn reserve(
        &self,
        _: TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(
        &self,
        _: TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), Error> {
        Ok(())
    }

    async fn release(
        &self,
        _: TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: &str,
    ) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(
        &self,
        _: TenantId,
        _: &autoxide_kernel::unstable::entitlement::Limit,
        _: i64,
        _: &str,
    ) -> Result<(), Error> {
        Ok(())
    }
}

/// Người vận hành đặt khách `tenant` chỉ đọc.
async fn make_read_only(app: &TestApp, tenant: &autoxide_kernel::tenancy::TenantContext) {
    let path = format!("/api/v1/kernel/tenants/{}", tenant.id());
    let body = json!({"read_only": true});
    let answer = app.patch(&path).token("platform").json(body).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
}

/// Khách chỉ đọc vẫn huỷ nhận được — do gói, do người vận hành đặt, link mở ở địa chỉ chung hay ở chính khách đó (header):
/// người nhận từ chối thư được bất cứ lúc nào. Token bịa vẫn bị từ chối.
#[tokio::test]
async fn khach_chi_doc_van_huy_nhan_duoc() {
    for (label, by_plan, header) in [
        ("gói, địa chỉ chung", true, false),
        ("gói, nêu khách", true, true),
        ("trạng thái, địa chỉ chung", false, false),
        ("trạng thái, nêu khách", false, true),
    ] {
        TestDatabase::run(async |test| {
            let plan = Arc::new(Plan::default());
            let extra = Extra { entitlements: Some(plan.clone()), ..Extra::default() };
            let fx = fixture_extra(test, "20", None, true, Some("https://app.example.test"), extra)
                .await;
            let other = fx.app.tenant("other").await.unwrap();
            fx.notifier.notify(other.id(), to_alice(&SHIPPED, "ro-1")).await.unwrap();
            run_jobs(&fx.app).await;
            let path = unsubscribe_path(&fx);
            if by_plan {
                plan.locked.store(true, std::sync::atomic::Ordering::SeqCst);
            } else {
                make_read_only(&fx.app, &other).await;
            }

            let send = async |path: &str| {
                let mut request = fx.app.post(path).unchecked();
                if header {
                    request = request.header("autoxide-tenant", "other");
                }
                request.send().await.unwrap().status_code()
            };
            // Cài đặt của chính mình: tắt được, bật lại thì không.
            for (enabled, expected) in [(false, StatusCode::OK), (true, StatusCode::FORBIDDEN)] {
                let item = json!({"target": "category:transactional", "channel": "web_push", "enabled": enabled});
                let request = fx.app.put("/api/v1/notifications/me/preferences").token("carol");
                let answer = request.json(json!({"items": [item]})).send().await.unwrap();
                assert_eq!(answer.status_code(), expected, "{label}: {}", answer.text());
            }
            let forged = format!("{path}0");
            assert_eq!(send(&forged).await, StatusCode::BAD_REQUEST, "{label}");
            assert_eq!(send(&path).await, StatusCode::NO_CONTENT, "{label}");
            let outcome = fx.notifier.notify(other.id(), to_alice(&SHIPPED, "ro-2")).await.unwrap();
            assert!(
                outcome.skipped.iter().any(|skip| skip.channel == Channel::Email),
                "{label}: {outcome:?}"
            );
        })
        .await
        .unwrap();
    }
}

/// Đổi khoá gốc (khoá cũ trong `AUTOXIDE_SECRET_KEY_PREVIOUS`): link trong thư gửi trước vẫn dùng được.
#[tokio::test]
async fn link_cu_dung_duoc_sau_khi_doi_khoa_goc() {
    TestDatabase::run(async |test| {
        const OLD: &str = "an-old-configured-secret-that-is-long-enough-01";
        const NEW: &str = "a-new-configured-secret-that-is-long-enough-012";
        let before = Extra { secret_key: OLD, ..Extra::default() };
        let fx =
            fixture_extra(test, "20", None, false, Some("https://app.example.test"), before).await;
        fx.notifier.notify(DEFAULT_TENANT, to_alice(&SHIPPED, "rot-1")).await.unwrap();
        run_jobs(&fx.app).await;
        let path = unsubscribe_path(&fx);
        drop(fx);

        // Khoá mới mà không giữ khoá cũ: link cũ không mở được (chữ ký thật sự phụ thuộc khoá).
        let without = Extra { secret_key: NEW, ..Extra::default() };
        let fx =
            fixture_extra(test, "20", None, false, Some("https://app.example.test"), without).await;
        assert_eq!(post(&fx.app, &path).await, StatusCode::BAD_REQUEST);
        drop(fx);

        let after = Extra { secret_key: NEW, previous_key: Some(OLD), ..Extra::default() };
        let fx =
            fixture_extra(test, "20", None, false, Some("https://app.example.test"), after).await;
        assert!(email_enabled(&fx).await);
        assert_eq!(post(&fx.app, &path).await, StatusCode::NO_CONTENT);
        assert!(!email_enabled(&fx).await);
    })
    .await
    .unwrap();
}
