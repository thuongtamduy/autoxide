//! Test thư riêng tư: phản hồi dội / khiếu nại nêu `Message-ID` của nó (mọi trạng thái của dòng riêng), thư không gửi
//! được vì khách thiếu người gửi, và bản xuất dữ liệu khách không chứa gì của thư riêng tư. Chạy trên database gate đang
//! chọn (SQLite và Postgres).

use std::sync::Arc;

use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use serde_json::json;

use crate::api::{Feedback, FeedbackKind, MailFeedback};
use crate::private_tests::{
    Outbox, admin_view, app, app_with, blocks, bounce_book, count, drain, kept, private,
    private_rows, sql,
};

/// `Message-ID` của thư `.eml` gửi tới `to` trong `outbox`.
fn message_id_to(outbox: &Outbox, to: &str) -> String {
    let eml = outbox.written().into_iter().find(|eml| eml.contains(to)).unwrap();
    eml.lines().find(|line| line.to_ascii_lowercase().starts_with("message-id:")).unwrap()
        ["message-id:".len()..]
        .trim()
        .to_owned()
}

/// Dội cứng nêu `Message-ID` của thư riêng tư: sổ dội trống, chỉ dấu chặn ẩn, dòng riêng `bounced`; mọi API mail như
/// cũ; kết quả `suppressed` y như lần dội cứng đầu của một địa chỉ ở thư thường. Dòng riêng còn `queued` (lần ghi `sent`
/// lỗi) vẫn tìm ra: phản hồi không rơi vào sổ dội công khai.
#[tokio::test]
async fn doi_cung_neu_thu_rieng_tu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        // Ngưỡng một lần dội: lần dội đầu chặn cả thư thường lẫn thư riêng tư, `suppressed` của hai bên vẫn như nhau.
        let app = app_with(test, &outbox, &[("AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT", "1")]).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let feedback = app.api::<dyn MailFeedback>().unwrap();

        // Lần dội cứng đầu của thư thường (địa chỉ khác), để so `suppressed`.
        mailer.send(&tenant, Mail::new("bob@example.com", "Hi", "Ordinary.")).await.unwrap();
        drain(&app).await;
        let ordinary = feedback
            .record(
                &tenant,
                Feedback::new("bob@example.com", FeedbackKind::HardBounce)
                    .message_id(message_id_to(&outbox, "bob@example.com")),
            )
            .await
            .unwrap();
        let before = admin_view(&app).await;

        for (to, stuck) in [("ada@example.com", false), ("cy@example.com", true)] {
            mailer.send(&tenant, private(to)).await.unwrap();
            drain(&app).await;
            if stuck {
                sql(
                    &app,
                    "UPDATE mail_private_recipients SET status = 'queued' WHERE status = 'sent'",
                )
                .await;
            }
            let outcome = feedback
                .record(
                    &tenant,
                    Feedback::new(to, FeedbackKind::HardBounce)
                        .code("550 5.1.1")
                        .message_id(message_id_to(&outbox, to)),
                )
                .await
                .unwrap();
            assert_eq!(outcome.suppressed, ordinary.suppressed, "{to}");
        }
        assert_eq!(admin_view(&app).await, before, "nothing tells the mail was there");
        assert_eq!(count(&app, "mail_bounces").await, 1, "only bob's row");
        assert_eq!(blocks(&app).await, 2);
        let rows = private_rows(&app).await;
        assert!(rows.iter().all(|row| row.0 == "bounced"), "{rows:?}");

        // Dòng riêng đã dọn (hạn nhật ký, xoá tài khoản): dội cứng nêu thư đó bị bỏ qua, không rơi vào sổ dội công khai.
        sql(&app, "DELETE FROM mail_private_recipients").await;
        let late = feedback
            .record(
                &tenant,
                Feedback::new("cy@example.com", FeedbackKind::HardBounce)
                    .message_id(message_id_to(&outbox, "cy@example.com")),
            )
            .await
            .unwrap();
        assert_eq!(late.suppressed, ordinary.suppressed);
        assert_eq!(count(&app, "mail_bounces").await, 1, "still only bob's row");
        assert_eq!(admin_view(&app).await, before);

        // Thư riêng tư sau tới ada bị bỏ (dấu chặn); thư thường tới ada vẫn đi.
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        assert_eq!(kept(&app).await, 0);
        let book = bounce_book(&app, "?email=ada%40example.com").await;
        assert!(book["data"].as_array().unwrap().is_empty(), "{book}");
    })
    .await
    .unwrap();
}

/// Khiếu nại nêu `Message-ID` của thư riêng tư mà dòng riêng còn `queued`: vào sổ dội như mọi khiếu nại (NĐ 91/2020/
/// NĐ-CP Điều 13 khoản 4), dòng riêng thành `complained`, nhật ký chung không đổi.
#[tokio::test]
async fn khieu_nai_thu_rieng_tu_con_cho() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        drain(&app).await;
        sql(&app, "UPDATE mail_private_recipients SET status = 'queued'").await;
        let outcome = app
            .api::<dyn MailFeedback>()
            .unwrap()
            .record(
                &tenant,
                Feedback::new("ada@example.com", FeedbackKind::Complaint)
                    .message_id(message_id_to(&outbox, "ada@example.com")),
            )
            .await
            .unwrap();
        assert!(outcome.suppressed);
        assert_eq!(private_rows(&app).await, [("complained".to_owned(), None)]);
        assert_eq!(count(&app, "mail_messages").await, 0);
        let book = bounce_book(&app, "").await;
        assert_eq!(book["data"][0]["suppressed_reason"], json!("complaint"), "{book}");
    })
    .await
    .unwrap();
}

/// Máy chủ chỉ ghi file, khách đặt SMTP riêng mà không đặt người gửi: thư riêng tư thất bại với `mail.sender_missing`
/// ở dòng riêng, không ghi trạng thái kết nối (người quản trị không thấy giờ lỗi khớp một yêu cầu).
#[tokio::test]
async fn thu_rieng_tu_thieu_nguoi_gui() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
            .setting("AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS", "true")
            .tenant("a")
            .user_in("a", "owner", 1, &["kernel.settings.manage"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let answer = app
            .request(Method::PUT, "/api/v1/kernel/settings/mail.connection.smtp.url")
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(json!({"value": "smtp://127.0.0.1:9"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let tenant = app.tenant("a").await.unwrap();
        app.api::<dyn Mailer>().unwrap().send(&tenant, private("ada@example.com")).await.unwrap();
        drain(&app).await;
        assert_eq!(
            private_rows(&app).await,
            [("failed".to_owned(), Some("mail.sender_missing".to_owned()))]
        );
        assert_eq!(count(&app, "kernel_connection_status").await, 0);
        assert_eq!(kept(&app).await, 0);
        assert!(outbox.written().is_empty());
    })
    .await
    .unwrap();
}

/// Bản xuất dữ liệu khách (`POST /kernel/tenants/{id}/exports`) không có bảng nào của thư riêng tư (nhật ký riêng, dấu
/// chặn), không người nhận, tiêu đề, thân, `Message-ID` của nó; thư thường vẫn có.
#[tokio::test]
async fn ban_xuat_khach_khong_co_thu_rieng_tu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
            .provide::<dyn autoxide_kernel::unstable::storage::Storage>(Arc::new(
                MemoryStorage::new(),
            ))
            .tenant("a")
            .user_in("a", "owner", 1, &["kernel.data.export"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, Mail::new("bob@example.com", "Hi", "Ordinary.")).await.unwrap();
        mailer.send(&tenant, private("ward@example.com")).await.unwrap();
        mailer.send(&tenant, private("ghost@example.com")).await.unwrap();
        drain(&app).await;
        // Một thư còn chờ (cả thư trong bảng), một dấu chặn.
        mailer.send(&tenant, private("pending@example.com")).await.unwrap();
        let messages = crate::messages::MessageLog::new(
            app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
        );
        let block = messages.private_block(&tenant, "ghost@example.com").await.unwrap();
        let tx = tenant.db().begin_write().await.unwrap();
        crate::private::block(&tx, &tenant, &[block], Timestamp::now()).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!((kept(&app).await, blocks(&app).await), (1, 1));
        let ids: Vec<(uuid::Uuid,)> = autoxide_testkit::all_tenants(app.database())
            .read_latest()
            .sql("SELECT message_id FROM mail_private_recipients")
            .all()
            .await
            .unwrap();
        assert_eq!(ids.len(), 3);

        let base = format!("/api/v1/kernel/tenants/{}/exports", tenant.id());
        let created = app.post(&base).token("owner").send().await.unwrap();
        assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.text());
        let id = created.json()["data"]["id"].as_str().unwrap().to_owned();
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let content = app.get(&format!("{base}/{id}/content")).token("owner").send().await.unwrap();
        assert_eq!(content.status_code(), StatusCode::OK, "{}", content.text());
        let content = content.text();
        assert!(content.contains("\"mail_messages\""), "the ordinary mail log is exported");
        assert!(content.contains("b***@example.com"), "{content}");
        let mut secrets: Vec<String> = [
            "mail_private_recipients",
            "mail_private_blocks",
            "ward",
            "ghost",
            "pending",
            "Your request",
        ]
        .map(str::to_owned)
        .into();
        secrets.extend(ids.iter().map(|(id,)| id.to_string()));
        secrets.push(block.to_string());
        for secret in secrets {
            assert!(!content.contains(&secret), "{secret} in {content}");
        }
    })
    .await
    .unwrap();
}
