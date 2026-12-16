//! Test gán thư bị trả về (dội, khiếu nại) về đúng khách và đúng thư khi nhiều khách gửi qua MÁY CHỦ SMTP CHUNG: mã thư
//! trong `Message-ID` mang khách (như token trong link), phản hồi không gán được thì không áp vào khách nào.

use std::path::{Path, PathBuf};

use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

use crate::api::{Feedback, FeedbackKind, MailFeedback};

const READ: &[&str] = &["mail.feedback.write", "mail.messages.read", "mail.bounces.read"];

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Outbox(PathBuf);

impl Outbox {
    fn new() -> Self {
        Outbox(std::env::temp_dir().join(format!("autoxide-mail-attr-{}", uuid::Uuid::now_v7())))
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn app(test: &TestDatabase, outbox: &Outbox) -> TestApp {
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
        .setting("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "0")
        .setting("AUTOXIDE_MAIL_TENANT_PER_HOUR", "0")
        .tenant("a")
        .tenant("b")
        .user_in("a", "connector-a", 1, READ)
        .user_in("b", "reader-b", 2, READ)
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn drain(app: &TestApp) {
    for _ in 0..100 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep coming back");
}

/// `Message-ID` của các thư `.eml` trong `dir` (mỗi file một giá trị).
fn message_ids(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        let line = text
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("message-id:"))
            .expect("a Message-ID header");
        found.push(line["message-id:".len()..].trim().to_owned());
    }
    found
}

fn hex(tenant: &TenantContext) -> String {
    tenant.id().as_uuid().simple().to_string()
}

#[tokio::test]
async fn message_id_mang_khach_gui() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let b = app.tenant("b").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&b, Mail::new("ada@example.com", "Hi", "Hello")).await.unwrap();
        drain(&app).await;
        let ids = message_ids(&outbox.0);
        assert_eq!(ids.len(), 1);
        assert!(ids[0].starts_with(&format!("<t{}.", hex(&b))), "{ids:?}");
    })
    .await
    .unwrap();
}

/// Khách `tenant` gửi một thư tới `to`; trả `Message-ID` của nó (thư mục `.eml` được dọn trước).
async fn send(app: &TestApp, outbox: &Outbox, tenant: &TenantContext, to: &str) -> String {
    let _ = std::fs::remove_dir_all(&outbox.0);
    let mailer = app.api::<dyn Mailer>().unwrap();
    mailer.send(tenant, Mail::new(to, "Hi", "Hello")).await.unwrap();
    drain(app).await;
    let mut ids = message_ids(&outbox.0);
    assert_eq!(ids.len(), 1, "{ids:?}");
    ids.remove(0)
}

/// Trạng thái thư (mới nhất trước) và địa chỉ đang chặn mà `who` thấy ở khách của mình, cho `email`.
async fn seen(app: &TestApp, who: &str, email: &str) -> (Vec<String>, bool) {
    let email = email.replace('@', "%40");
    let messages =
        app.get(&format!("/api/v1/mail/messages?email={email}")).token(who).send().await.unwrap();
    assert_eq!(messages.status_code(), StatusCode::OK, "{}", messages.text());
    let statuses = messages.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["status"].as_str().unwrap().to_owned())
        .collect();
    let bounces =
        app.get(&format!("/api/v1/mail/bounces?email={email}")).token(who).send().await.unwrap();
    assert_eq!(bounces.status_code(), StatusCode::OK, "{}", bounces.text());
    let suppressed = bounces.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| !row["suppressed_at"].is_null());
    (statuses, suppressed)
}

#[tokio::test]
async fn phan_hoi_qua_smtp_chung_gan_dung_khach_va_thu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let feedback = app.api::<dyn MailFeedback>().unwrap();
        // Hai khách cùng gửi tới một địa chỉ qua máy chủ chung (ở đây: file), mỗi khách hai thư.
        let a_old = send(&app, &outbox, &a, "ada@example.com").await;
        let b_old = send(&app, &outbox, &b, "ada@example.com").await;
        let a_new = send(&app, &outbox, &a, "ada@example.com").await;
        let b_new = send(&app, &outbox, &b, "ada@example.com").await;
        assert!(a_old.starts_with(&format!("<t{}.", hex(&a))), "{a_old}");
        assert_ne!(a_old, a_new);

        // Bộ nối của SMTP chung không biết khách: khiếu nại về thư CŨ của B chỉ chạm đúng thư đó ở B.
        let complaint =
            Feedback::new("Ada@Example.com", FeedbackKind::Complaint).message_id(b_old.clone());
        let outcome = feedback.record_for_message(complaint).await.unwrap().expect("attributed");
        assert!(outcome.suppressed);
        assert_eq!(
            seen(&app, "reader-b", "ada@example.com").await,
            (vec!["sent".to_owned(), "complained".to_owned()], true)
        );
        assert_eq!(
            seen(&app, "connector-a", "ada@example.com").await,
            (vec!["sent".to_owned(), "sent".to_owned()], false)
        );

        // Không gán được → không áp vào khách nào.
        let a_hex = hex(&a);
        let b_raw = b_new.trim_matches(['<', '>']).split_once('.').unwrap().1.to_owned();
        let unknown = format!("<t{}.{}>", uuid::Uuid::now_v7().simple(), uuid::Uuid::now_v7());
        for (email, message_id) in [
            // Mã thư của B ghép với khách A (giả mạo / nhầm): A không có thư đó.
            ("ada@example.com", format!("<t{a_hex}.{b_raw}>")),
            // Thư có thật của A nhưng gửi tới địa chỉ khác.
            ("bob@example.com", a_new.clone()),
            // Khách không tồn tại; khách mặc định không có thư đó; dạng lạ.
            ("ada@example.com", unknown),
            ("ada@example.com", format!("<{}@example.com>", uuid::Uuid::now_v7())),
            ("ada@example.com", "<not-ours@provider.example>".to_owned()),
            ("ada@example.com", "garbage".to_owned()),
        ] {
            let report =
                Feedback::new(email, FeedbackKind::HardBounce).message_id(message_id.clone());
            assert_eq!(feedback.record_for_message(report).await.unwrap(), None, "{message_id}");
        }
        assert_eq!(
            seen(&app, "connector-a", "ada@example.com").await,
            (vec!["sent".to_owned(), "sent".to_owned()], false)
        );
        assert_eq!(seen(&app, "connector-a", "bob@example.com").await, (vec![], false));
        assert_eq!(
            seen(&app, "reader-b", "ada@example.com").await,
            (vec!["sent".to_owned(), "complained".to_owned()], true)
        );
        // Thiếu `Message-ID`: lỗi kiểm, không đoán khách.
        let error = feedback
            .record_for_message(Feedback::new("ada@example.com", FeedbackKind::Complaint))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "validation_failed");

        // REST của khách A: thư của B (dù nêu đúng tiền tố của B) là 404, không ghi gì; thư của A thì gán đúng thư đó.
        let post = |message_id: &str| {
            app.post("/api/v1/mail/feedback")
                .token("connector-a")
                .json(json!({
                    "email": "ada@example.com",
                    "kind": "hard_bounce",
                    "code": "550 5.1.1",
                    "message_id": message_id,
                }))
                .send()
        };
        for foreign in [b_new.as_str(), &format!("<t{a_hex}.{b_raw}>")] {
            let answer = post(foreign).await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.text());
            assert_eq!(answer.json()["code"], json!("mail.message_not_found"));
        }
        assert_eq!(
            seen(&app, "reader-b", "ada@example.com").await,
            (vec!["sent".to_owned(), "complained".to_owned()], true)
        );
        let answer = post(&a_old).await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(
            seen(&app, "connector-a", "ada@example.com").await.0,
            ["sent".to_owned(), "bounced".to_owned()]
        );
    })
    .await
    .unwrap();
}
