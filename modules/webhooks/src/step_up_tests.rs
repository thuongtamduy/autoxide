//! Điểm nhận webhook là chương trình nhận dữ liệu cá nhân: tạo mới, đổi nơi nhận / event nhận hay bật lại
//! đòi phiên vừa xác nhận lại; đổi mô tả, tắt thì không; người gọi không gắn `StepUp` (API key) không bị hỏi. Chạy trên
//! SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::access::StepUp;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

async fn call(
    app: &TestApp,
    method: &str,
    path: &str,
    who: &str,
    body: Value,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let answer = app
        .request(method, &format!("/api/v1/webhooks{path}"))
        .token(who)
        .json(body)
        .send()
        .await
        .unwrap();
    let json = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), json)
}

#[tokio::test]
async fn diem_nhan_webhook_doi_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let window = Duration::from_mins(15);
        let person = |at: Option<Timestamp>| {
            Principal::new(Uuid::from_u128(1), ["webhooks.manage".to_owned()])
                .with_step_up(StepUp::new(at, window))
        };
        let app = TestApp::builder(test)
            .principal("stale", person(None))
            .principal("fresh", person(Some(Timestamp::now())))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let endpoint = json!({"url": "https://example.com/hook", "events": ["*"]});
        let (status, refused) = call(&app, "POST", "", "stale", endpoint.clone()).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required"))
        );
        // Phiên mới qua bước xác nhận (kết quả sau đó tuỳ địa chỉ: không còn là 401).
        let (status, answer) = call(&app, "POST", "", "fresh", endpoint).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{answer}");
        let id = Uuid::now_v7();
        let (status, refused) = call(
            &app,
            "PATCH",
            &format!("/{id}"),
            "stale",
            json!({"url": "https://example.org/x"}),
        )
        .await;
        assert_eq!(refused["code"], "step_up_required", "{status}");
        let (status, refused) =
            call(&app, "PATCH", &format!("/{id}"), "stale", json!({"disabled": false})).await;
        assert_eq!(refused["code"], "step_up_required", "{status}");
        // Chỉ đổi mô tả: không hỏi (điểm nhận không có thì 404 — đã qua bước kiểm quyền).
        let (status, answer) =
            call(&app, "PATCH", &format!("/{id}"), "stale", json!({"description": "x"})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
        // Xoay secret: secret cũ thôi dùng ngay (mọi lần gửi hỏng tới khi bên nhận đổi) và secret mới trả cho người
        // gọi — phiên cũ không làm được.
        let (status, refused) = call(
            &app,
            "POST",
            &format!("/{id}/secret"),
            "stale",
            json!({"keep_previous_hours": 24}),
        )
        .await;
        assert_eq!(refused["code"], "step_up_required", "{status}");
    })
    .await
    .unwrap();
}
