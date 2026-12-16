//! Endpoint `http://` lưu khi máy chủ còn cho phép (`AUTOXIDE_WEBHOOKS_ALLOW_HTTP=true`), rồi cấu hình tắt: lúc gửi
//! cũng từ chối — không request nào đi ra, lần gửi hỏng hẳn ngay (không thử lại), endpoint tạm dừng với lý do
//! `insecure_url` để người quản trị thấy. Chạy trên SQLite và Postgres.

use super::*;

/// App trên database của test; `allow_http`: cấu hình `AUTOXIDE_WEBHOOKS_ALLOW_HTTP`. Máy nhận chạy trên 127.0.0.1
/// nên luôn cho mạng riêng.
async fn app(test: &TestDatabase, allow_http: bool) -> TestApp {
    TestApp::builder(test)
        .user("admin", 1, &["webhooks.manage"])
        .setting("AUTOXIDE_WEBHOOKS_ALLOW_HTTP", if allow_http { "true" } else { "false" })
        .setting("AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS", "true")
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Phát event đang chờ (tới webhooks) rồi chạy job tới khi hết job tới hạn (có hạn chót số vòng).
async fn drain(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..20 {
        let delivered = dispatcher.run_once().await.unwrap();
        if app.run_jobs().await.unwrap() == 0 && delivered == 0 {
            return;
        }
    }
    panic!("jobs never ran out");
}

#[tokio::test]
async fn tat_allow_http_thi_endpoint_http_cu_khong_duoc_gui() {
    TestDatabase::run(async |test| {
        let receiver = Receiver::default();
        let url = receiver.start().await;
        let allowed = app(test, true).await;
        let body = json!({"url": url, "events": ["webhooks.endpoint_updated"]});
        let answer =
            allowed.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        drain(&allowed).await;
        drop(allowed);

        // Máy chủ khởi động lại với `ALLOW_HTTP` tắt; một event endpoint đăng ký xảy ra (đổi mô tả của chính nó).
        let strict = app(test, false).await;
        let answer = strict
            .request(Method::PATCH, &format!("/api/v1/webhooks/{id}"))
            .token("admin")
            .json(json!({"description": "renamed"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        drain(&strict).await;

        assert_eq!(receiver.requests.lock().unwrap().len(), 0, "a request left over plain HTTP");
        let rows = deliveries(strict.database()).await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].status, "failed");
        // Hỏng ngay ở lần thử đầu: không thử lại vô ích.
        assert!(rows[0].attempts <= 1, "{rows:?}");
        let error = rows[0].last_error.clone().unwrap();
        assert!(error.contains("AUTOXIDE_WEBHOOKS_ALLOW_HTTP"), "{error}");

        // Người quản trị thấy lý do trên endpoint.
        let answer =
            strict.get(&format!("/api/v1/webhooks/{id}")).token("admin").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let endpoint = answer.json();
        assert_eq!(endpoint["data"]["paused_reason"], "insecure_url", "{endpoint}");
        assert!(endpoint["data"]["disabled_at"].is_string(), "{endpoint}");

        // Bật lại mà không đổi địa chỉ: từ chối, nói rõ phải đổi sang `https://`.
        let answer = strict
            .request(Method::PATCH, &format!("/api/v1/webhooks/{id}"))
            .token("admin")
            .json(json!({"disabled": false}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.text());
        assert_eq!(answer.json()["errors"][0]["field"], "url", "{}", answer.text());
        drain(&strict).await;
        assert_eq!(receiver.requests.lock().unwrap().len(), 0);

        // Đổi sang `https://` cùng lúc bật lại: được.
        let answer = strict
            .request(Method::PATCH, &format!("/api/v1/webhooks/{id}"))
            .token("admin")
            .json(json!({"disabled": false, "url": "https://example.com/hook"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()["data"]["paused_reason"], Value::Null, "{}", answer.text());
    })
    .await
    .unwrap();
}
