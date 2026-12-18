//! Báo kết quả yêu cầu về dữ liệu cho người không tài khoản và người giám hộ trên chương trình thật (`privacy`,
//! `notifications`, `mail` thật, thư ghi ra thư mục), cả SQLite và Postgres: địa chỉ của chính chủ thể nhận đúng một
//! thư kết quả, đúng ngôn ngữ; địa chỉ người giám hộ nhận thư xác nhận trước, chưa xác nhận thì không thư kết quả nào,
//! xác nhận xong thì nhận tin đã lỡ và tin sau, mỗi tin một lần; job nhắc hạn xoá địa chỉ khi yêu cầu đóng quá một ngày.

use autoxide_kernel::access::Principal;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::time::{Duration, Timestamp};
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

/// Gọi `/api/v1{uri}`, có đăng nhập (`who`) hay không, ngôn ngữ `language`.
async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: Option<&str>,
    language: &str,
    body: Value,
) -> (StatusCode, Value) {
    let mut request = app
        .request(method, &format!("/api/v1{uri}"))
        .header("accept-language", language)
        .json(body);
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

/// Token xác nhận `c1.…` đầu tiên trong thư.
fn confirmation_token(mail: &str) -> String {
    let start = mail.find("c1.").expect("thư phải mang token xác nhận");
    mail[start..].chars().take_while(|c| c.is_ascii_hexdigit() || *c == '.' || *c == 'c').collect()
}

/// Job nhắc hạn của `privacy` (cũng dọn địa chỉ quá hạn giữ), xếp tay thay vì chờ lịch hằng giờ.
#[derive(serde::Serialize)]
struct Remind {}

impl Job for Remind {
    const KIND: &'static str = "privacy.remind";
}

async fn run_reminders(app: &TestApp) {
    let transaction = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    JobQueue::new("privacy")
        .enqueue_database(&transaction, &Remind {}, EnqueueOptions::default())
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    settle(app).await;
}

/// Địa chỉ nhận tin còn giữ trên dòng yêu cầu `request`.
async fn kept_address(app: &TestApp, request: &str) -> Option<String> {
    let rows: Vec<(Option<String>,)> = autoxide_testkit::all_tenants(app.database())
        .read()
        .sql("SELECT contact_email FROM privacy_request WHERE id = :id")
        .bind("id", request.parse::<Uuid>().unwrap())
        .all()
        .await
        .unwrap();
    rows.into_iter().next().and_then(|(email,)| email)
}

/// Đẩy lùi lúc đóng (và lúc xác nhận địa chỉ, nếu có) của yêu cầu `request` về 2 ngày trước (quá hạn giữ một ngày).
async fn closed_two_days_ago(app: &TestApp, request: &str) {
    let transaction = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    transaction
        .sql("UPDATE privacy_request SET closed_at = :at WHERE id = :id")
        .bind("at", Timestamp::now() - Duration::from_hours(48))
        .bind("id", request.parse::<Uuid>().unwrap())
        .execute()
        .await
        .unwrap();
    // Xác nhận sau khi đóng giữ địa chỉ thêm một ngày từ lúc xác nhận: lùi cả mốc đó.
    transaction
        .sql(
            "UPDATE privacy_request SET contact_confirmed_at = :at \
             WHERE id = :id AND contact_confirmed_at IS NOT NULL",
        )
        .bind("at", Timestamp::now() - Duration::from_hours(48))
        .bind("id", request.parse::<Uuid>().unwrap())
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

async fn staff(app: &TestApp, method: Method, uri: &str, body: Value) -> Value {
    let (status, answer) = call(app, method, uri, Some("staff"), "en", body).await;
    assert!(status.is_success(), "{uri}: {status} {answer}");
    answer
}

#[tokio::test]
async fn ket_qua_yeu_cau_toi_nguoi_khong_tai_khoan_va_nguoi_giam_ho() {
    TestDatabase::run(async |test| {
        let dir =
            std::env::temp_dir().join(format!("autoxide-privacy-contacts-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;

        // 1. Người không tài khoản gửi yêu cầu qua link, để lại địa chỉ của chính mình, tiếng Việt.
        let own = "walkin@example.com";
        let found = staff(
            &app,
            Method::POST,
            "/privacy/subjects/resolve",
            json!({"kind": "email", "value": own}),
        )
        .await;
        let subject = found["data"]["id"].as_str().unwrap().to_owned();
        let issued = staff(
            &app,
            Method::GET,
            &format!("/privacy/subjects/{subject}/request-token"),
            Value::Null,
        )
        .await;
        let token = issued["data"]["token"].as_str().unwrap().to_owned();
        let body = json!({"token": token, "kind": "access", "contact_email": own});
        let (status, made) =
            call(&app, Method::POST, "/privacy/subject-requests", None, "vi", body).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let walk_in = made["data"]["id"].as_str().unwrap().to_owned();
        settle(&app).await;
        assert!(mails_to(&dir, own).is_empty(), "địa chỉ của chính chủ thể không cần xác nhận");
        let close = json!({"outcome": "completed", "resolution": "Sent to you."});
        staff(&app, Method::POST, &format!("/privacy/requests/{walk_in}/close"), close).await;
        settle(&app).await;
        settle(&app).await;
        let sent = mails_to(&dir, own);
        assert_eq!(sent.len(), 1, "{:?}", mails(&dir));
        assert!(sent[0].contains(&walk_in), "{}", sent[0]);
        // Tiếng Việt (`Accept-Language: vi` lúc gửi yêu cầu): tiêu đề "Một yêu cầu về dữ liệu đã được thực hiện".
        assert!(sent[0].contains("<title>M=E1=BB=99t y=C3=AAu c=E1=BA=A7u"), "{}", sent[0]);
        assert!(sent[0].contains(r#"<html lang="vi""#), "{}", sent[0]);

        // 2. Nhân sự ghi yêu cầu của người giám hộ cho trẻ không tài khoản (tiếng Anh): thư xác nhận trước.
        let parent = "parent@example.com";
        let child = Uuid::from_u128(0xc41d);
        let found = staff(
            &app,
            Method::POST,
            "/privacy/subjects/resolve",
            json!({"kind": "contact", "value": child.to_string()}),
        )
        .await;
        let kid = found["data"]["id"].as_str().unwrap().to_owned();
        let born = (Timestamp::now() - Duration::from_hours(24 * 365 * 5)).format("%Y-%m-%d");
        staff(
            &app,
            Method::PUT,
            &format!("/privacy/subjects/{kid}/birth-date"),
            json!({"birth_date": born}),
        )
        .await;
        let record = json!({
            "user_id": kid, "kind": "access", "channel": "paper", "contact_email": parent,
            "guardian": {"relation": "parent", "name": "A Parent"},
        });
        let recorded = staff(&app, Method::POST, "/privacy/requests", record).await;
        let request = recorded["data"]["id"].as_str().unwrap().to_owned();
        settle(&app).await;
        let sent = mails_to(&dir, parent);
        assert_eq!(sent.len(), 1, "{:?}", mails(&dir));
        assert!(sent[0].contains("Confirm your address"), "{}", sent[0]);
        assert!(sent[0].contains(&request), "{}", sent[0]);
        let confirmation = confirmation_token(&sent[0]);

        // Gia hạn trước khi xác nhận: không thư kết quả tới địa chỉ chưa xác nhận.
        let extend = json!({"days": 5, "reason": "Needs the processor."});
        staff(&app, Method::POST, &format!("/privacy/requests/{request}/extend"), extend).await;
        settle(&app).await;
        assert_eq!(mails_to(&dir, parent).len(), 1, "{:?}", mails(&dir));

        // Xác nhận: tin gia hạn đã lỡ tới ngay; xác nhận lại không gửi thêm.
        for _ in 0..2 {
            let (status, answer) = call(
                &app,
                Method::POST,
                "/privacy/request-contacts/confirm",
                None,
                "en",
                json!({"token": confirmation}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            settle(&app).await;
        }
        let sent = mails_to(&dir, parent);
        assert_eq!(sent.len(), 2, "{:?}", mails(&dir));
        assert_eq!(sent.iter().filter(|mail| mail.contains("More time is needed")).count(), 1);

        // Đóng: đúng một thư kết quả nữa.
        let close = json!({"outcome": "completed", "resolution": "Sent to the parent."});
        staff(&app, Method::POST, &format!("/privacy/requests/{request}/close"), close).await;
        settle(&app).await;
        let sent = mails_to(&dir, parent);
        assert_eq!(sent.len(), 3, "{:?}", mails(&dir));
        assert_eq!(sent.iter().filter(|mail| mail.contains("was carried out")).count(), 1);

        // Người đọc nhật ký gửi không thấy địa chỉ nào trong hai địa chỉ trên.
        let log =
            staff(&app, Method::GET, "/notifications/messages?channel=email&limit=50", Value::Null)
                .await;
        let text = log.to_string();
        assert!(!text.contains(own) && !text.contains(parent), "{text}");

        // Nhật ký của `mail` cũng không hiện người nhận của các thư này, và lọc theo địa chỉ không ra chúng.
        let mail_log = staff(&app, Method::GET, "/mail/messages?limit=100", Value::Null).await;
        let rows = mail_log["data"].as_array().unwrap();
        assert!(rows.len() >= 4, "{mail_log}");
        assert!(rows.iter().all(|row| row["recipient"].is_null()), "{mail_log}");
        for address in [own, parent] {
            let filtered =
                staff(&app, Method::GET, &format!("/mail/messages?email={address}"), Value::Null)
                    .await;
            assert!(filtered["data"].as_array().unwrap().is_empty(), "{address}: {filtered}");
        }

        // Xoá địa chỉ đúng hạn: chưa quá một ngày sau khi đóng thì còn; quá thì job nhắc hạn xoá.
        run_reminders(&app).await;
        assert_eq!(kept_address(&app, &request).await.as_deref(), Some(parent));
        for id in [&walk_in, &request] {
            closed_two_days_ago(&app, id).await;
        }
        run_reminders(&app).await;
        assert_eq!(kept_address(&app, &walk_in).await, None);
        assert_eq!(kept_address(&app, &request).await, None);
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Nhân sự xác nhận thay địa chỉ của người giám hộ (đến tận nơi): thư kết quả đã lỡ tới ngay, như khi chủ nhân bấm link;
/// gọi lại không gửi thêm; API chỉ cho thấy trạng thái, không địa chỉ.
#[tokio::test]
async fn nhan_su_xac_nhan_thay_thi_thu_ket_qua_toi() {
    TestDatabase::run(async |test| {
        let dir =
            std::env::temp_dir().join(format!("autoxide-privacy-contacts-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        let carer = "carer@example.com";
        let found = staff(
            &app,
            Method::POST,
            "/privacy/subjects/resolve",
            json!({"kind": "contact", "value": Uuid::from_u128(0xc41f).to_string()}),
        )
        .await;
        let kid = found["data"]["id"].as_str().unwrap().to_owned();
        let born = (Timestamp::now() - Duration::from_hours(24 * 365 * 5)).format("%Y-%m-%d");
        let uri = format!("/privacy/subjects/{kid}/birth-date");
        staff(&app, Method::PUT, &uri, json!({"birth_date": born})).await;
        let record = json!({
            "user_id": kid, "kind": "access", "channel": "paper", "contact_email": carer,
            "guardian": {"relation": "guardian", "name": "A Carer"},
        });
        let recorded = staff(&app, Method::POST, "/privacy/requests", record).await;
        let request = recorded["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(recorded["data"]["contact_status"], "pending");
        let close = json!({"outcome": "completed", "resolution": "Handed over in person."});
        staff(&app, Method::POST, &format!("/privacy/requests/{request}/close"), close).await;
        settle(&app).await;
        let sent = mails_to(&dir, carer);
        assert_eq!(sent.len(), 1, "chỉ thư xác nhận: {:?}", mails(&dir));
        assert!(sent[0].contains("Confirm your address"), "{}", sent[0]);

        let uri = format!("/privacy/requests/{request}/contact/confirm");
        for _ in 0..2 {
            let body = json!({"reason": "The carer came in person with an ID card."});
            let confirmed = staff(&app, Method::POST, &uri, body).await;
            assert_eq!(confirmed["data"]["contact_status"], "confirmed");
            assert!(!confirmed.to_string().contains(carer), "{confirmed}");
            settle(&app).await;
        }
        let sent = mails_to(&dir, carer);
        assert_eq!(sent.len(), 2, "{:?}", mails(&dir));
        assert_eq!(sent.iter().filter(|mail| mail.contains("was carried out")).count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
