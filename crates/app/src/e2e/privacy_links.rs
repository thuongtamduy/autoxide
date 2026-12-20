//! Người không có tài khoản tự xin lại link yêu cầu trên chương trình thật (`privacy`, `notifications`, `mail` thật),
//! cả SQLite và Postgres: email khớp chủ thể → đúng một thư tới đúng địa chỉ, mang token dùng được ở trang trạng thái;
//! email không khớp → không thư; event giao lại không gửi thư thứ hai; khách đặt trang `privacy.link.subject_request`
//! → thư mang trang đó, đã điền token.

use autoxide_kernel::access::Principal;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

async fn app(test: &TestDatabase, dir: &std::path::Path) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .principal("staff", Principal::with_all_permissions(Uuid::from_u128(1)));
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.unwrap()
}

/// Chạy job và giao event tới khi hết việc.
async fn settle(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..12 {
        let jobs = worker.run_once().await.unwrap();
        let mut events = 0;
        while let Ok(sent) = dispatcher.run_once().await {
            if sent == 0 {
                break;
            }
            events += sent;
        }
        if jobs == 0 && events == 0 {
            return;
        }
    }
}

/// Gọi `/api/v1{uri}`, có đăng nhập (`who`) hay không.
async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut request = app.request(method, &format!("/api/v1{uri}")).json(body);
    if let Some(who) = who {
        request = request.token(who);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

/// Thư đã ghi ra thư mục của `mail`, gỡ ngắt dòng mềm (quoted-printable) để token liền một mạch.
fn mails(dir: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir.join("mail")) else { return Vec::new() };
    entries
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .map(|mail| mail.replace("=\r\n", "").replace("=\n", "").replace("=3D", "="))
        .collect()
}

/// Thư gửi tới `address` (dòng `To:`).
fn mails_to(dir: &std::path::Path, address: &str) -> Vec<String> {
    mails(dir)
        .into_iter()
        .filter(|mail| mail.lines().any(|line| line.starts_with("To:") && line.contains(address)))
        .collect()
}

/// Token `r1.…` đầu tiên trong thư.
fn token_in(mail: &str) -> String {
    let start = mail.find("r1.").expect("thư phải mang token");
    mail[start..].chars().take_while(|c| c.is_ascii_hexdigit() || *c == '.' || *c == 'r').collect()
}

async fn ask(app: &TestApp, email: &str) {
    let (status, body) =
        call(app, Method::POST, "/privacy/subject-requests/links", None, json!({"email": email}))
            .await;
    assert_eq!((status, body), (StatusCode::ACCEPTED, Value::Null));
}

async fn resolve(app: &TestApp, email: &str) {
    let body = json!({"kind": "email", "value": email});
    let (status, found) =
        call(app, Method::POST, "/privacy/subjects/resolve", Some("staff"), body).await;
    assert_eq!(status, StatusCode::OK, "{found}");
}

#[tokio::test]
async fn xin_link_bang_email_thu_toi_dung_nguoi_mot_lan() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-links-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        resolve(&app, "guest@example.com").await;
        ask(&app, "guest@example.com").await;
        ask(&app, "ghost@example.com").await;
        settle(&app).await;

        let sent = mails_to(&dir, "guest@example.com");
        assert_eq!(sent.len(), 1, "{:?}", mails(&dir));
        assert!(mails_to(&dir, "ghost@example.com").is_empty(), "{:?}", mails(&dir));
        let token = token_in(&sent[0]);
        let (status, page) = call(
            &app,
            Method::POST,
            "/privacy/subject-requests/status",
            None,
            json!({"token": token}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{token} {page}");

        // Giao lại event (như sau sự cố của bộ phát): không có thư thứ hai.
        let transaction = app.default_tenant().db().begin_write().await.unwrap();
        let reset = transaction
            .sql(
                "UPDATE privacy_events SET delivered_at = NULL, next_attempt_at = :at \
                 WHERE tenant_id = :tenant AND name = 'privacy.request_link_requested'",
            )
            .bind("at", autoxide_kernel::time::Timestamp::now())
            .execute()
            .await
            .unwrap();
        // Mọi lần xin đều có event (khớp hay không): hai lần xin trong test này.
        assert_eq!(reset, 2, "mọi event xin link được giao lại");
        transaction.commit().await.unwrap();
        settle(&app).await;
        let delivered: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT COUNT(*) FROM privacy_events WHERE delivered_at IS NOT NULL AND name = 'privacy.request_link_requested'")
            .all()
            .await
            .unwrap();
        assert_eq!(delivered, [(2,)], "event đã được giao lại");
        assert_eq!(mails_to(&dir, "guest@example.com").len(), 1, "{:?}", mails(&dir));

        // Khách đặt trang nhận link: thư mang trang đó, đã điền token.
        for (name, value) in [
            ("kernel.public_url", "https://app.example"),
            ("privacy.link.subject_request", "https://app.example/quyen-du-lieu?token={token}"),
        ] {
            let (status, set) = call(
                &app,
                Method::PUT,
                &format!("/kernel/settings/{name}"),
                Some("staff"),
                json!({"value": value}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{name}: {set}");
        }
        resolve(&app, "second@example.com").await;
        ask(&app, "second@example.com").await;
        settle(&app).await;
        let sent = mails_to(&dir, "second@example.com");
        assert_eq!(sent.len(), 1, "{:?}", mails(&dir));
        assert!(sent[0].contains("https://app.example/quyen-du-lieu?token=r1."), "{}", sent[0]);
        let token = token_in(&sent[0]);
        let (status, _) = call(
            &app,
            Method::POST,
            "/privacy/subject-requests/status",
            None,
            json!({"token": token}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Bản xuất dữ liệu khách không có lần xin link (`privacy_request_link`): dòng khớp chủ thể ở lại, dòng không khớp bị
/// xoá ngay — bản xuất chụp lúc đó là lộ địa chỉ có trong sổ.
#[tokio::test]
async fn ban_xuat_khach_khong_co_lan_xin_link() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-links-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        resolve(&app, "guest@example.com").await;
        ask(&app, "guest@example.com").await;
        ask(&app, "ghost@example.com").await;
        let rows: Vec<(i64,)> = autoxide_testkit::all_tenants(app.database())
            .read_latest()
            .sql("SELECT COUNT(*) FROM privacy_request_link")
            .all()
            .await
            .unwrap();
        assert_eq!(rows, [(2,)]);
        let base = format!("/kernel/tenants/{}/exports", app.default_tenant().id());
        let (status, export) = call(&app, Method::POST, &base, Some("staff"), Value::Null).await;
        assert_eq!(status, StatusCode::CREATED, "{export}");
        settle(&app).await;
        let id = export["data"]["id"].as_str().unwrap();
        let content =
            app.get(&format!("/api/v1{base}/{id}/content")).token("staff").send().await.unwrap();
        assert_eq!(content.status_code(), StatusCode::OK);
        let content = content.text();
        assert!(content.contains("\"privacy_subject\""), "the export holds privacy data");
        assert!(!content.contains("privacy_request_link"));
        assert!(!content.contains("ghost@example.com"));
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
