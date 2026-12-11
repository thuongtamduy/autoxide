//! Test cc / bcc (cả hai database): mỗi người nhận một job và một dòng nhật ký, bcc không có trong thư nào, kiểm địa chỉ
//! và giới hạn, địa chỉ đang chặn trong cc / bcc. Đính kèm (cần module `files`) thử ở `crates/app/src/e2e/mail_attachments.rs`.

use std::path::PathBuf;

use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;
use uuid::Uuid;

use crate::api::{Feedback, FeedbackKind, MailFeedback};

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Dirs(PathBuf);

impl Dirs {
    fn new() -> Self {
        Dirs(std::env::temp_dir().join(format!("autoxide-mail-copies-{}", Uuid::now_v7())))
    }

    fn mail(&self) -> PathBuf {
        self.0.join("mail")
    }

    /// Nội dung mọi file `.eml` đã ghi.
    fn written(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.mail()) else { return Vec::new() };
        entries.map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap()).collect()
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn app(test: &TestDatabase, dirs: &Dirs, extra: &[(&str, &str)]) -> TestApp {
    let mut builder =
        TestApp::builder(test).setting("AUTOXIDE_MAIL_FILE_DIR", dirs.mail().to_str().unwrap());
    for (name, value) in extra {
        builder = builder.setting(name, value);
    }
    builder
        .user("reader", 0x4ead, &["mail.messages.read", "mail.bounces.manage"])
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

async fn log(app: &TestApp) -> Vec<Value> {
    let answer = app.get("/api/v1/mail/messages?order=asc").token("reader").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"].as_array().unwrap().clone()
}

#[tokio::test]
async fn cc_bcc_moi_nguoi_nhan_mot_job_bcc_khong_lo() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[]).await;
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let mail = Mail::new("Ada <ada@example.com>", "Invoice", "Hello")
            .cc("bob@example.com")
            .cc("ADA@example.com")
            .bcc("spy@example.com")
            .bcc("Bob@Example.com");
        mailer.send(&tenant, mail).await.unwrap();
        drain(&app).await;

        // Trùng địa chỉ bỏ: ba người nhận, ba thư, ba dòng nhật ký.
        let rows = log(&app).await;
        let copies: Vec<&str> = rows.iter().map(|row| row["copy"].as_str().unwrap()).collect();
        assert_eq!(copies, ["to", "cc", "bcc"], "{rows:?}");
        assert!(rows.iter().all(|row| row["status"] == "sent"), "{rows:?}");
        assert_eq!(rows[2]["recipient"], "s***@example.com");
        let written = dirs.written();
        assert_eq!(written.len(), 3);
        for text in &written {
            assert!(text.contains("Cc: bob@example.com"), "{text}");
            // Header `Cc` chỉ có địa chỉ đã bỏ trùng (bản `ADA@example.com` trùng `to` không vào).
            assert!(!text.contains("ADA@example.com"), "{text}");
            assert!(!text.contains("spy@example.com"), "bcc lộ trong thư: {text}");
            assert!(!text.to_lowercase().contains("\nbcc:"), "{text}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn kiem_dia_chi_gioi_han_va_chen_header() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(
            test,
            &dirs,
            &[("AUTOXIDE_MAIL_MAX_RECIPIENTS", "2"), ("AUTOXIDE_MAIL_MAX_ATTACHMENTS", "1")],
        )
        .await;
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let bad = Mail::new("ada@example.com", "Hi", "x")
            .cc("not an address")
            .bcc("eve@example.com\r\nBcc: spy@example.com")
            .attach(Uuid::now_v7())
            .attach(Uuid::now_v7());
        let error = mailer.send(&tenant, bad).await.unwrap_err();
        let fields: Vec<&str> = error.fields().iter().map(|field| field.field.as_str()).collect();
        assert_eq!(fields, ["cc[0]", "bcc[0]", "bcc", "attachments", "attachments"], "{error:?}");
        // Quá số người nhận (đếm sau khi bỏ trùng).
        let many = Mail::new("a@example.com", "Hi", "x").cc("b@example.com").bcc("c@example.com");
        let error = mailer.send(&tenant, many).await.unwrap_err();
        assert_eq!(error.fields()[0].code, "too_many");
        let same = Mail::new("a@example.com", "Hi", "x").cc("A@example.com").bcc("b@example.com");
        mailer.send(&tenant, same).await.unwrap();
        assert!(dirs.written().is_empty());
    })
    .await
    .unwrap();
}

/// Địa chỉ đang chặn trong cc / bcc: người đó không nhận (dòng `skipped`), người khác vẫn nhận.
#[tokio::test]
async fn dia_chi_bi_chan_trong_cc_bcc() {
    TestDatabase::run(async |test| {
        let dirs = Dirs::new();
        let app = app(test, &dirs, &[]).await;
        let tenant = app.default_tenant();
        let feedback = app.api::<dyn MailFeedback>().unwrap();
        feedback
            .record(&tenant, Feedback::new("spy@example.com", FeedbackKind::Complaint))
            .await
            .unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let mail = Mail::new("ada@example.com", "Hi", "x").bcc("spy@example.com");
        mailer.send(&tenant, mail).await.unwrap();
        drain(&app).await;
        let rows = log(&app).await;
        let seen: Vec<(&str, &str)> = rows
            .iter()
            .map(|row| (row["copy"].as_str().unwrap(), row["status"].as_str().unwrap()))
            .collect();
        assert_eq!(seen, [("bcc", "skipped"), ("to", "sent")], "{rows:?}");
        assert_eq!(dirs.written().len(), 1);
    })
    .await
    .unwrap();
}
