//! Test thư có người nhận riêng tư (`Mail::private_recipient`): nhật ký không lộ người nhận qua REST, MCP, bộ lọc
//! `email`; người nhận, tiêu đề, thân không nằm trong payload job và bị xoá khi thư đi / dội / bỏ cuộc; dội cứng và
//! khiếu nại không vào sổ dội (không ghép được giờ) mà thành dấu chặn ẩn; phản hồi dội nêu `Message-ID` vẫn gán đúng
//! thư; thư riêng tư không nhận cc / bcc; lịch dọn giữ thư còn chờ. Chạy trên database gate đang chọn (SQLite và
//! Postgres).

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
        .user_in(
            "a",
            "admin",
            2,
            &["mail.messages.read", "mail.bounces.read", "mail.bounces.manage"],
        )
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
    mail.dedupe_key = Some(format!("notifications:{}", uuid::Uuid::now_v7()));
    mail
}

/// Số dòng của `table`, mọi khách.
async fn count(app: &TestApp, table: &str) -> i64 {
    let rows: Vec<(i64,)> = all_tenants(app.database())
        .read_latest()
        .sql(&format!("SELECT COUNT(*) FROM {table}"))
        .all()
        .await
        .unwrap();
    rows[0].0
}

/// Số thư riêng tư còn giữ (người nhận, tiêu đề, thân).
async fn kept(app: &TestApp) -> i64 {
    count(app, "mail_private_recipients").await
}

/// Số dấu chặn ẩn của thư riêng tư.
async fn blocks(app: &TestApp) -> i64 {
    count(app, "mail_private_blocks").await
}

/// Sổ dội qua REST, bằng người giữ CẢ `mail.bounces.read` và `mail.messages.read`.
async fn bounce_book(app: &TestApp, query: &str) -> Value {
    let answer =
        app.get(&format!("/api/v1/mail/bounces{query}")).token("admin").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()
}

async fn sql(app: &TestApp, statement: &str) {
    let tx = all_tenants(app.database()).begin_write().await.unwrap();
    tx.sql(statement).execute().await.unwrap();
    tx.commit().await.unwrap();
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

        // Payload job của thư riêng tư chỉ còn cờ `private`: không người nhận, tiêu đề, thân, khoá chống trùng — tất cả ở
        // bảng riêng tới khi thư đi.
        let payloads: Vec<(String,)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT payload FROM mail_jobs WHERE kind = 'mail.send'")
            .all()
            .await
            .unwrap();
        assert_eq!(payloads.len(), 2);
        let private_payloads: Vec<&String> =
            payloads.iter().map(|(p,)| p).filter(|p| p.contains(r#""private":true"#)).collect();
        assert_eq!(private_payloads.len(), 1);
        for secret in ["hopper", "your request", "carried out", "notifications:"] {
            assert!(
                !private_payloads[0].to_lowercase().contains(secret),
                "{}",
                private_payloads[0]
            );
        }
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
        // Khiếu nại về thư riêng tư không vào sổ dội (giờ trên sổ trùng giờ dòng nhật ký đổi trạng thái): dấu chặn ẩn.
        assert_eq!(count(&app, "mail_bounces").await, 0);
        assert_eq!(blocks(&app).await, 1);
        // Thư riêng tư sau tới địa chỉ đó bị bỏ; thư thường vẫn đi (dấu chặn không lộ ra qua thư thường).
        mailer.send(&tenant, private("grace.hopper@example.com")).await.unwrap();
        assert_eq!(list(&app, "").await["data"].as_array().unwrap().len(), 2, "no row for it");
        assert_eq!(kept(&app).await, 0);
        mailer.send(&tenant, Mail::new("grace.hopper@example.com", "Hi", "Again.")).await.unwrap();
        assert_eq!(list(&app, "?status=queued").await["data"].as_array().unwrap().len(), 1);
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

/// Lịch dọn giữ thư riêng tư còn chờ gửi bao lâu cũng được (chờ hạn mức), xoá thư mà job đã xong (lần xoá lỗi), thư mà
/// nhật ký đã dọn mất quá 7 ngày, dấu chặn quá hạn. Thư đã bị xoá thì job thất bại với mã riêng, không gửi nhầm.
#[tokio::test]
async fn lich_don_giu_thu_rieng_tu_con_cho() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let sweep = async |days: u32| {
            crate::private::sweep(all_tenants(app.database()), Timestamp::now(), days)
                .await
                .unwrap()
        };
        let old = Timestamp::now() - Duration::from_hours(24 * 30);
        let age = async |app: &TestApp| {
            let tx = all_tenants(app.database()).begin_write().await.unwrap();
            tx.sql("UPDATE mail_private_recipients SET created_at = :at")
                .bind("at", old)
                .execute()
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };

        // Thư chờ (vd hạn mức của khách) 30 ngày: vẫn giữ.
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        age(&app).await;
        assert_eq!(sweep(365).await, 0);
        sql(&app, "UPDATE mail_messages SET status = 'waiting'").await;
        assert_eq!(sweep(365).await, 0);
        assert_eq!(kept(&app).await, 1);
        // Job đã xong mà lần xoá lỗi (dòng nhật ký đã `sent`): lịch dọn xoá, không chờ hạn.
        sql(&app, "UPDATE mail_messages SET status = 'sent'").await;
        assert_eq!(sweep(365).await, 1);
        assert_eq!(kept(&app).await, 0);

        // Nhật ký đã dọn mất dòng của thư: giữ 7 ngày kể từ lúc xếp hàng, rồi xoá.
        sql(&app, "DELETE FROM mail_messages").await;
        mailer.send(&tenant, private("bob@example.com")).await.unwrap();
        sql(&app, "DELETE FROM mail_messages").await;
        assert_eq!(sweep(365).await, 0);
        age(&app).await;
        assert_eq!(sweep(365).await, 1);

        // Thư đã bị xoá: job thất bại với mã riêng, không gửi.
        drain(&app).await;
        mailer.send(&tenant, private("cy@example.com")).await.unwrap();
        sql(&app, "DELETE FROM mail_private_recipients").await;
        drain(&app).await;
        assert!(outbox.written().is_empty(), "nothing is sent without the address");
        let page = list(&app, "").await;
        assert_eq!(page["data"][0]["status"], json!("failed"), "{page}");
        assert_eq!(page["data"][0]["failure"], json!("mail.recipient_forgotten"));

        // Dấu chặn quá hạn sổ dội thì xoá.
        let messages = crate::messages::MessageLog::new(
            app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
        );
        let block = messages.private_block(&tenant, "dan@example.com").await.unwrap();
        let tx = tenant.db().begin_write().await.unwrap();
        crate::private::block(&tx, &tenant, block, false).await.unwrap();
        // Dấu chặn do khiếu nại (lời từ chối nhận thư): không hết hạn.
        let lasting = messages.private_block(&tenant, "eve@example.com").await.unwrap();
        crate::private::block(&tx, &tenant, lasting, true).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(sweep(1).await, 0);
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE mail_private_blocks SET created_at = :at")
            .bind("at", old)
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(sweep(365).await, 0);
        let swept = sweep(1).await;
        assert_eq!(
            (blocks(&app).await, kept(&app).await, swept),
            (1, 0, 1),
            "the complaint block stays"
        );
    })
    .await
    .unwrap();
}

/// Máy chủ SMTP từ chối hẳn thư riêng tư (`550 5.1.1`): dòng nhật ký `bounced` không người nhận, thư bị xoá, sổ dội
/// không có dòng nào (người giữ cả `mail.bounces.read` lẫn `mail.messages.read` không ghép được giờ ra địa chỉ), dấu
/// chặn ẩn giữ cho thư riêng tư sau không gửi lại. Thư thường tới cùng địa chỉ dội thì vào sổ như thường; xoá dòng sổ
/// đó thì gỡ cả dấu chặn.
#[tokio::test]
async fn smtp_tu_choi_thu_rieng_tu() {
    TestDatabase::run(async |test| {
        let (port, _) = crate::tests::fake_smtp_answering(b"550 5.1.1 no such user\r\n").await;
        let outbox = Outbox::new();
        let url = format!("smtp://127.0.0.1:{port}");
        let app = app_with(test, &outbox, &[("AUTOXIDE_MAIL_SMTP_URL", url.as_str())]).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, private("Ghost <ghost@example.com>")).await.unwrap();
        drain(&app).await;

        let page = list(&app, "").await;
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{page}");
        assert_eq!(rows[0]["status"], json!("bounced"));
        assert_eq!(rows[0]["provider_code"], json!("550 5.1.1"));
        assert!(rows[0]["recipient"].is_null());
        assert_eq!(kept(&app).await, 0, "the mail goes once the job is done");
        // Sổ dội trống: không dòng, không số đếm — không có giờ nào để khớp với dòng nhật ký.
        assert!(bounce_book(&app, "").await["data"].as_array().unwrap().is_empty());
        assert!(
            bounce_book(&app, "?email=ghost%40example.com").await["data"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let stats = bounce_book(&app, "/stats").await;
        assert_eq!(stats["data"]["addresses"], json!(0), "{stats}");
        assert_eq!(count(&app, "mail_bounces").await, 0);
        // Không chỗ nào giữ địa chỉ thô của thư: chỉ dấu chặn theo HMAC.
        assert_eq!(blocks(&app).await, 1);

        // Thư riêng tư sau tới địa chỉ dội: bỏ, không xếp hàng, không dòng nhật ký.
        mailer.send(&tenant, private("ghost@example.com")).await.unwrap();
        assert_eq!(list(&app, "").await["data"].as_array().unwrap().len(), 1);
        assert_eq!(kept(&app).await, 0);

        // Thư thường tới cùng địa chỉ vẫn xếp hàng (dấu chặn không lộ qua thư thường); phản hồi dội theo địa chỉ (không
        // nêu thư) vào sổ như thường.
        mailer.send(&tenant, Mail::new("ghost@example.com", "Hi", "Ordinary.")).await.unwrap();
        assert_eq!(list(&app, "?status=queued").await["data"].as_array().unwrap().len(), 1);
        let feedback = app.api::<dyn MailFeedback>().unwrap();
        feedback
            .record(
                &tenant,
                Feedback::new("ghost@example.com", FeedbackKind::HardBounce).code("550 5.1.1"),
            )
            .await
            .unwrap();
        let book = bounce_book(&app, "").await;
        let entries = book["data"].as_array().unwrap();
        assert_eq!(entries.len(), 1, "{book}");
        // Xoá dòng sổ của địa chỉ (theo yêu cầu của chủ địa chỉ): gỡ cả dấu chặn ẩn.
        let id = entries[0]["id"].as_str().unwrap();
        let deleted =
            app.delete(&format!("/api/v1/mail/bounces/{id}")).token("admin").send().await.unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT, "{}", deleted.text());
        assert_eq!(blocks(&app).await, 0);
        mailer.send(&tenant, private("ghost@example.com")).await.unwrap();
        assert_eq!(kept(&app).await, 1, "queued again");
    })
    .await
    .unwrap();
}

/// Địa chỉ đang chặn: thư riêng tư bị bỏ mà không có dòng nhật ký (dòng `skipped` nói "người nhận nằm trong sổ chặn"),
/// sổ dội không ghi lúc bỏ / nguồn. Phản hồi chỉ theo địa chỉ (không `Message-ID`) không đụng dòng riêng tư. Thư riêng
/// tư đang chờ không bị bỏ khi quản trị chặn tay địa chỉ sau đó (chặn tay rồi xem thư thành `skipped` là dò ra người
/// nhận); gỡ chặn thì gỡ cả dấu chặn ẩn.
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
        assert_eq!(list(&app, "").await["data"].as_array().unwrap().len(), 1, "no row for it");
        assert_eq!(kept(&app).await, 0);
        let bounce: Vec<(i32, Option<String>)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT skipped_count, last_skipped_source FROM mail_bounces")
            .all()
            .await
            .unwrap();
        assert_eq!(bounce, [(0, None)]);

        // Thư riêng tư đang chờ, quản trị chặn tay địa chỉ của nó: thư vẫn đi.
        mailer.send(&tenant, private("bob@example.com")).await.unwrap();
        let suppressed = app
            .post("/api/v1/mail/bounces/suppress")
            .token("admin")
            .json(json!({"email": "bob@example.com"}))
            .send()
            .await
            .unwrap();
        assert!(suppressed.status_code().is_success(), "{}", suppressed.text());
        drain(&app).await;
        assert!(outbox.written().iter().filter(|eml| eml.contains("bob@example.com")).count() == 1);
        assert_eq!(list(&app, "?status=skipped").await["data"].as_array().unwrap().len(), 0);

        // Dấu chặn ẩn (khiếu nại có `Message-ID`) gỡ được bằng chặn tay rồi gỡ chặn địa chỉ đó.
        let messages = crate::messages::MessageLog::new(
            app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
        );
        let block = messages.private_block(&tenant, "bob@example.com").await.unwrap();
        let tx = tenant.db().begin_write().await.unwrap();
        crate::private::block(&tx, &tenant, block, true).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(blocks(&app).await, 1);
        let id = suppressed.json()["data"]["id"].as_str().unwrap().to_owned();
        let released = app
            .post(&format!("/api/v1/mail/bounces/{id}/release"))
            .token("admin")
            .send()
            .await
            .unwrap();
        assert!(released.status_code().is_success(), "{}", released.text());
        assert_eq!(blocks(&app).await, 0);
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

/// Tách khách khi thư riêng tư còn chờ (chưa tới hạn chạy): job không đi theo nhánh mà ở lại khách nguồn cùng thư của
/// nó, nên chạy tiếp và gửi đủ người nhận.
#[tokio::test]
async fn tach_khach_thu_rieng_tu_dang_cho_van_gui() {
    use autoxide_kernel::event::Actor;
    use autoxide_kernel::i18n::Language;
    use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
    use autoxide_kernel::unstable::tenancy::{RelocationInput, RelocationKind, TenantRelocations};

    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
            .tenant("a")
            .placement("spare")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        app.skip_relocation_wait().unwrap();
        let tenant = app.tenant("a").await.unwrap();
        let north = uuid::Uuid::now_v7();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, tenant.id()).await;
        OrgTree::insert(&write, tenant.id(), OrgId::from_uuid(north), root_of(tenant.id()), 8)
            .await
            .unwrap();
        write.commit().await.unwrap();

        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, private("Guardian <ada@example.com>")).await.unwrap();
        // Chờ hạn mức / thử lại: chưa tới hạn chạy.
        let later = Timestamp::now() + Duration::from_hours(1);
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE mail_jobs SET run_at = :at WHERE kind = 'mail.send'")
            .bind("at", later)
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let input = RelocationInput::new(
            RelocationKind::Split,
            "a".to_owned(),
            "The north branch becomes its own company.".to_owned(),
        )
        .org_id(Some(north))
        .slug(Some("a-north".to_owned()))
        .name(Some("A North".to_owned()))
        .placement(Some("spare".to_owned()))
        .keep_parent(false);
        let service = app.api::<TenantRelocations>().unwrap();
        let plan = serde_json::to_value(service.plan(&input, Language::En).await.unwrap()).unwrap();
        assert_eq!(plan["ready"], json!(true), "{plan}");
        let started = service.start(Actor::system(), &input, None, false).await.unwrap();
        let done = service.run(started.id, "test").await.unwrap();
        assert_eq!(done.state, "done", "{done:?}");

        assert_eq!(kept(&app).await, 1, "the mail stays with its job at the source tenant");
        sql(&app, "UPDATE mail_jobs SET run_at = created_at WHERE completed_at IS NULL").await;
        app.registry().invalidate(tenant.id());
        drain(&app).await;
        let written = outbox.written();
        assert_eq!(written.len(), 1, "{written:?}");
        assert!(written[0].contains("ada@example.com"));
        assert_eq!(kept(&app).await, 0);
    })
    .await
    .unwrap();
}

/// Hai phản hồi về cùng địa chỉ của thư riêng tư cùng lúc (dội cứng và khiếu nại): một dấu chặn, có đánh dấu khiếu nại.
#[tokio::test]
async fn dau_chan_dong_thoi() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let messages = crate::messages::MessageLog::new(
            app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
        );
        let block = messages.private_block(&tenant, "ada@example.com").await.unwrap();
        let write = async |complaint: bool| {
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::block(&tx, &tenant, block, complaint).await.unwrap();
            tx.commit().await.unwrap();
        };
        tokio::join!(write(false), write(true), write(false));
        let rows: Vec<(bool,)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT complaint FROM mail_private_blocks")
            .all()
            .await
            .unwrap();
        assert_eq!(rows, [(true,)]);
    })
    .await
    .unwrap();
}

/// Thư riêng tư chờ hạn mức của khách (đường thật: `Deferred`): thư còn giữ, lịch dọn không xoá dù đã lâu.
#[tokio::test]
async fn thu_rieng_tu_cho_han_muc_van_giu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app_with(test, &outbox, &[("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "1")]).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        mailer.send(&tenant, private("bob@example.com")).await.unwrap();
        // Mỗi lượt một job; thư hoãn chưa tới hạn nên vòng lặp dừng.
        drain(&app).await;
        assert_eq!(outbox.written().len(), 1, "{}", list(&app, "").await);
        let page = list(&app, "?status=waiting").await;
        assert_eq!(page["data"].as_array().unwrap().len(), 1, "{}", list(&app, "").await);
        assert_eq!(kept(&app).await, 1);
        let old = Timestamp::now() - Duration::from_hours(24 * 30);
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE mail_private_recipients SET created_at = :at")
            .bind("at", old)
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let swept = crate::private::sweep(all_tenants(app.database()), Timestamp::now(), 365)
            .await
            .unwrap();
        assert_eq!(swept, 0);
        assert_eq!(kept(&app).await, 1);
        // Thư còn nguyên (người nhận, tiêu đề, thân) cho lần gửi khi tới lượt; job vẫn chờ. (Bộ nhớ hạn mức của tiến
        // trình hoãn tiếp theo giờ thật, nên test không chờ tới lượt.)
        let pending: Vec<(uuid::Uuid,)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT id FROM mail_jobs WHERE kind = 'mail.send' AND completed_at IS NULL")
            .all()
            .await
            .unwrap();
        assert_eq!(pending.len(), 1);
        let waiting = crate::private::mail(&tenant, pending[0].0).await.unwrap().unwrap();
        assert_eq!(waiting.recipient(), "bob@example.com");
        assert_eq!(waiting.subject, "Your request");
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá: thư riêng tư đang chờ tới tài khoản đó bị xoá cùng dòng nhật ký, job không gửi. Khoá chống trùng
/// của bên gửi chỉ còn dạng băm trong bảng job.
#[tokio::test]
async fn xoa_tai_khoan_xoa_thu_rieng_tu_dang_cho() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let user = uuid::Uuid::now_v7();
        let mut mail = private("ada@example.com").to_user(user);
        mail.dedupe_key = Some("privacy.request:42".to_owned());
        mailer.send(&tenant, mail).await.unwrap();
        let keys: Vec<(Option<String>,)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT unique_key FROM mail_jobs WHERE kind = 'mail.send'")
            .all()
            .await
            .unwrap();
        let key = keys[0].0.clone().unwrap();
        assert!(!key.contains("privacy.request"), "{key}");
        mailer.send(&tenant, private("ada@example.com").to_user(user)).await.unwrap();
        assert_eq!(kept(&app).await, 2);

        crate::erasure::forget(&tenant, user).await.unwrap();
        assert_eq!(kept(&app).await, 0);
        drain(&app).await;
        assert!(outbox.written().is_empty());
    })
    .await
    .unwrap();
}
