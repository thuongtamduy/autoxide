//! Test thư có người nhận riêng tư (`Mail::private_recipient`): nhật ký không lộ người nhận qua REST, MCP, bộ lọc
//! `email`; địa chỉ thô không nằm trong payload job và bị xoá khi thư đi; phản hồi dội nêu `Message-ID` vẫn gán đúng
//! thư; thư riêng tư không nhận cc / bcc. Chạy trên database gate đang chọn (SQLite và Postgres).

use std::path::PathBuf;

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants, tool};
use serde_json::{Value, json};

use crate::api::{Feedback, FeedbackKind, MailCheck, MailFeedback};

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Outbox(PathBuf);

impl Outbox {
    fn new() -> Self {
        Outbox(std::env::temp_dir().join(format!("autoxide-mail-private-{}", uuid::Uuid::now_v7())))
    }

    /// Nội dung mọi file `.eml` đã ghi.
    fn written(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.0) else { return Vec::new() };
        entries.map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap()).collect()
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn app(test: &TestDatabase, outbox: &Outbox) -> TestApp {
    app_with(test, outbox, &[]).await
}

async fn app_with(test: &TestDatabase, outbox: &Outbox, extra: &[(&str, &str)]) -> TestApp {
    let mut builder =
        TestApp::builder(test).setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap());
    for (name, value) in extra {
        builder = builder.setting(name, value);
    }
    builder
        .tenant("a")
        .user_in("a", "reader", 1, &["mail.messages.read"])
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

async fn list(app: &TestApp, query: &str) -> Value {
    let answer =
        app.get(&format!("/api/v1/mail/messages{query}")).token("reader").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()
}

fn private(to: &str) -> Mail {
    let mut mail =
        Mail::new(to, "Your request", "Your request was carried out.").private_recipient();
    mail.dedupe_key = Some("notifications:1".to_owned());
    mail
}

/// Số dòng địa chỉ thô còn giữ cho thư riêng tư.
async fn kept(app: &TestApp) -> i64 {
    let rows: Vec<(i64,)> = all_tenants(app.database())
        .read_latest()
        .sql("SELECT COUNT(*) FROM mail_private_recipients")
        .all()
        .await
        .unwrap();
    rows[0].0
}

#[tokio::test]
async fn thu_rieng_tu_khong_lo_nguoi_nhan_qua_nhat_ky() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, private("Guardian <Grace.Hopper@Example.com>")).await.unwrap();
        mailer
            .send(&tenant, Mail::new("grace.hopper@example.com", "Hello", "An ordinary mail."))
            .await
            .unwrap();

        // Payload job không chứa địa chỉ của thư riêng tư; địa chỉ nằm ở bảng riêng tới khi thư đi.
        let payloads: Vec<(String,)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT payload FROM mail_jobs WHERE kind = 'mail.send'")
            .all()
            .await
            .unwrap();
        assert_eq!(payloads.len(), 2);
        let private_payloads: Vec<&String> =
            payloads.iter().map(|(p,)| p).filter(|p| p.contains("Your request")).collect();
        assert_eq!(private_payloads.len(), 1);
        assert!(!private_payloads[0].to_lowercase().contains("hopper"), "{}", private_payloads[0]);
        assert_eq!(kept(&app).await, 1);

        drain(&app).await;

        // Thư vẫn tới đúng người.
        let written = outbox.written();
        let private_eml = written.iter().find(|eml| eml.contains("Your request")).unwrap();
        assert!(private_eml.contains("Grace.Hopper@Example.com"), "{private_eml}");
        // Gửi xong: địa chỉ thô bị xoá.
        assert_eq!(kept(&app).await, 0);

        // REST: hai dòng, dòng riêng tư không có người nhận; lọc theo địa chỉ chỉ thấy thư thường.
        let page = list(&app, "").await;
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{page}");
        let hidden = rows.iter().find(|row| row["recipient"].is_null()).expect("a hidden row");
        assert_eq!(hidden["status"], json!("sent"));
        assert!(rows.iter().any(|row| row["recipient"] == json!("g***@example.com")));
        let by_email = list(&app, "?email=grace.hopper%40example.com").await;
        let found = by_email["data"].as_array().unwrap();
        assert_eq!(found.len(), 1, "{by_email}");
        assert_eq!(found[0]["recipient"], json!("g***@example.com"));
        let id = hidden["id"].as_str().unwrap();
        let one = app.get(&format!("/api/v1/mail/messages/{id}")).token("reader").send().await;
        assert!(one.unwrap().json()["data"]["recipient"].is_null());

        // MCP: cùng service.
        let mcp = app.mcp("reader").await.unwrap();
        let listed = mcp
            .call_tool(tool(
                "mail.list_mail_messages",
                json!({"email": "grace.hopper@example.com"}),
            ))
            .await
            .unwrap();
        assert_eq!(listed.structured_content.unwrap()["data"].as_array().unwrap().len(), 1);
        let got = mcp.call_tool(tool("mail.get_mail_message", json!({"id": id}))).await.unwrap();
        assert!(got.structured_content.unwrap()["recipient"].is_null());

        // Không còn địa chỉ (kể cả dạng che) của thư riêng tư trong bảng nhật ký; mã băm khác mã băm theo địa chỉ.
        let stored: Vec<(String, String)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT recipient, recipient_hash FROM mail_messages")
            .all()
            .await
            .unwrap();
        let hidden_row = stored.iter().find(|(recipient, _)| recipient.is_empty()).unwrap();
        let ordinary_row = stored.iter().find(|(recipient, _)| !recipient.is_empty()).unwrap();
        assert_ne!(hidden_row.1, ordinary_row.1, "the hash must not match the address filter");

        // Phản hồi dội nêu `Message-ID` của thư riêng tư: gán đúng dòng đó.
        let message_id = private_eml
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("message-id:"))
            .unwrap()["message-id:".len()..]
            .trim()
            .to_owned();
        let feedback = app.api::<dyn MailFeedback>().unwrap();
        feedback
            .record(
                &tenant,
                Feedback::new("grace.hopper@example.com", FeedbackKind::Complaint)
                    .message_id(message_id),
            )
            .await
            .unwrap();
        let after = list(&app, "?status=complained").await;
        let complained = after["data"].as_array().unwrap();
        assert_eq!(complained.len(), 1, "{after}");
        assert!(complained[0]["recipient"].is_null());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thu_rieng_tu_khong_nhan_ban_sao() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mail = private("ada@example.com").cc("bob@example.com").bcc("cy@example.com");
        let check = app.api::<dyn MailCheck>().unwrap();
        let error = check.check(&tenant, &mail).await.unwrap_err();
        let fields: Vec<&str> = error.fields().iter().map(|f| f.field.as_str()).collect();
        assert_eq!(fields, ["cc", "bcc"], "{error:?}");
        let mailer = app.api::<dyn Mailer>().unwrap();
        assert!(mailer.send(&tenant, mail).await.is_err());
        assert_eq!(kept(&app).await, 0);
    })
    .await
    .unwrap();
}

/// Địa chỉ thô bị lịch dọn xoá sau hạn (phòng thư kẹt): thư chưa đi thì thất bại với mã riêng, không gửi nhầm.
#[tokio::test]
async fn dia_chi_rieng_tu_qua_han_bi_xoa() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        let old = Timestamp::now() - Duration::from_hours(24 * 8);
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE mail_private_recipients SET created_at = :at")
            .bind("at", old)
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let swept =
            crate::private::sweep(all_tenants(app.database()), Timestamp::now()).await.unwrap();
        assert_eq!(swept, 1);
        assert_eq!(kept(&app).await, 0);

        drain(&app).await;
        assert!(outbox.written().is_empty(), "nothing is sent without the address");
        let page = list(&app, "").await;
        assert_eq!(page["data"][0]["status"], json!("failed"), "{page}");
        assert_eq!(page["data"][0]["failure"], json!("mail.recipient_forgotten"));
    })
    .await
    .unwrap();
}

/// Địa chỉ đang chặn: thư riêng tư bị bỏ, dòng nhật ký `skipped` không có người nhận, sổ dội không ghi lúc bỏ / nguồn
/// (khớp giờ với nhật ký là lộ địa chỉ). Phản hồi chỉ theo địa chỉ (không `Message-ID`) không đụng dòng riêng tư.
#[tokio::test]
async fn thu_rieng_tu_bi_bo_va_phan_hoi_theo_dia_chi() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let feedback = app.api::<dyn MailFeedback>().unwrap();

        // Thư riêng tư đã gửi, rồi phản hồi khiếu nại không nêu thư: chặn địa chỉ, dòng riêng tư vẫn `sent`.
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        drain(&app).await;
        let outcome = feedback
            .record(&tenant, Feedback::new("ada@example.com", FeedbackKind::Complaint))
            .await
            .unwrap();
        assert!(outcome.suppressed);
        assert_eq!(list(&app, "?status=sent").await["data"].as_array().unwrap().len(), 1);

        // Thư riêng tư tiếp theo tới địa chỉ đang chặn: bỏ, không giữ địa chỉ, sổ dội không ghi gì về nó.
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        let skipped = list(&app, "?status=skipped").await;
        let rows = skipped["data"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{skipped}");
        assert!(rows[0]["recipient"].is_null());
        assert_eq!(kept(&app).await, 0);
        let bounce: Vec<(i32, Option<String>)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT skipped_count, last_skipped_source FROM mail_bounces")
            .all()
            .await
            .unwrap();
        assert_eq!(bounce, [(0, None)]);
    })
    .await
    .unwrap();
}

/// Hết lần thử (máy chủ SMTP không nghe): địa chỉ giữ trong lúc thử lại, bị xoá khi job bỏ cuộc (`gave_up`).
#[tokio::test]
async fn het_lan_thu_thi_xoa_dia_chi_rieng_tu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let extra = [
            ("AUTOXIDE_MAIL_SMTP_URL", "smtp://127.0.0.1:9"),
            ("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "0"),
        ];
        let app = app_with(test, &outbox, &extra).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE mail_jobs SET max_attempts = 3 WHERE kind = 'mail.send'")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        for _ in 0..30 {
            drain(&app).await;
            if list(&app, "?status=failed").await["data"].as_array().unwrap().len() == 1 {
                assert_eq!(kept(&app).await, 0, "the address goes when the job gives up");
                return;
            }
            // Còn thử lại: địa chỉ vẫn giữ.
            assert_eq!(kept(&app).await, 1);
            let tx = all_tenants(app.database()).begin_write().await.unwrap();
            tx.sql("UPDATE mail_jobs SET run_at = created_at WHERE completed_at IS NULL")
                .execute()
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        panic!("the mail never ended as failed");
    })
    .await
    .unwrap();
}
