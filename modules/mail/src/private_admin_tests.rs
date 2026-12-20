//! Test thư riêng tư nhìn từ người quản trị của khách: mọi API mail như nhau dù thư riêng tư có được gửi hay không
//! (kênh dò qua API công khai), thư đi máy chủ SMTP chung, khoá chống trùng theo khoá của từng khách. Chạy trên database
//! gate đang chọn (SQLite và Postgres).

use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants, tool};
use serde_json::json;

use crate::api::{Feedback, FeedbackKind, MailFeedback};
use crate::private_tests::{Outbox, admin_view, app, app_with, drain, kept, list, private};

/// Kênh dò qua API công khai (vd `POST /privacy/subject-requests/links` chỉ gửi thư riêng tư khi địa chỉ có trong hệ
/// thống): người giữ mọi quyền đọc mail của khách thấy mọi API mail y hệt dù thư riêng tư được gửi hay không — nhật ký
/// (mọi bộ lọc), sổ dội, số liệu, event, lần dùng kết nối.
#[tokio::test]
async fn quan_tri_khong_phan_biet_duoc_thu_rieng_tu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, Mail::new("ada@example.com", "Hello", "Ordinary.")).await.unwrap();
        drain(&app).await;
        let before = admin_view(&app).await;

        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        assert_eq!(admin_view(&app).await, before, "queued");
        drain(&app).await;
        assert_eq!(outbox.written().len(), 2, "the private mail did go");
        assert_eq!(admin_view(&app).await, before, "sent");
        let hidden: Vec<(uuid::Uuid,)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT id FROM mail_private_recipients")
            .all()
            .await
            .unwrap();
        let mcp = app.mcp("admin").await.unwrap();
        let listed = mcp.call_tool(tool("mail.list_mail_messages", json!({}))).await.unwrap();
        assert_eq!(listed.structured_content.unwrap()["data"].as_array().unwrap().len(), 1);
        let got = mcp.call_tool(tool("mail.get_mail_message", json!({"id": hidden[0].0}))).await;
        assert!(got.map(|got| got.is_error == Some(true)).unwrap_or(true), "not found");
    })
    .await
    .unwrap();
}

/// Khách đặt máy chủ SMTP riêng: thư riêng tư vẫn đi máy chủ SMTP chung của người vận hành (người giữ máy chủ của
/// khách đọc được người nhận ở log của nó); thư thường đi máy chủ của khách. Máy chủ không có SMTP (chỉ ghi file): thư
/// riêng tư đi máy chủ của khách như mọi thư.
#[tokio::test]
async fn thu_rieng_tu_di_smtp_chung() {
    use autoxide_testkit::http::Method;
    TestDatabase::run(async |test| {
        for (slug, server_smtp) in [("a", true), ("b", false)] {
            let (shared, shared_lines) = crate::tests::fake_smtp_answering(b"250 ok\r\n").await;
            let (own, own_lines) = crate::tests::fake_smtp_answering(b"250 ok\r\n").await;
            let outbox = Outbox::new();
            let shared_url = format!("smtp://127.0.0.1:{shared}");
            let mut extra = vec![("AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS", "true")];
            if server_smtp {
                extra.push(("AUTOXIDE_MAIL_SMTP_URL", shared_url.as_str()));
            }
            let mut builder = TestApp::builder(test)
                .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap());
            for (name, value) in extra {
                builder = builder.setting(name, value);
            }
            let app = builder
                .tenant(slug)
                .user_in(slug, "owner", 1, &["kernel.settings.manage"])
                .module(crate::module())
                .build()
                .await
                .unwrap();
            for (name, value) in [
                ("mail.connection.smtp.url", format!("smtp://127.0.0.1:{own}")),
                ("mail.connection.smtp.from", "Shop <hello@shop.example>".to_owned()),
            ] {
                let answer = app
                    .request(Method::PUT, &format!("/api/v1/kernel/settings/{name}"))
                    .token("owner")
                    .header("autoxide-tenant", slug)
                    .json(json!({"value": value}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            }
            let tenant = app.tenant(slug).await.unwrap();
            let mailer = app.api::<dyn Mailer>().unwrap();
            mailer.send(&tenant, private("ada@example.com")).await.unwrap();
            drain(&app).await;
            let shared_lines = shared_lines.lock().unwrap().clone();
            let own_lines = own_lines.lock().unwrap().clone();
            let to_ada =
                |lines: &[String]| lines.iter().any(|line| line.contains("ada@example.com"));
            assert_eq!(to_ada(&shared_lines), server_smtp, "{shared_lines:?}");
            assert_eq!(to_ada(&own_lines), !server_smtp, "{own_lines:?}");
            assert_eq!(kept(&app).await, 0);
        }
    })
    .await
    .unwrap();
}

/// Khiếu nại báo qua bộ nối của máy chủ SMTP chung (`record_for_message`, đường thật của thư riêng tư) chặn cả thư riêng
/// tư đã xếp hàng tới địa chỉ đó (NĐ 91/2020/NĐ-CP Điều 13 khoản 4) và thư thường.
#[tokio::test]
async fn khieu_nai_chan_ca_thu_rieng_tu_dang_cho() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        drain(&app).await;
        let eml = outbox.written().remove(0);
        let message_id =
            eml.lines().find(|line| line.to_ascii_lowercase().starts_with("message-id:")).unwrap()
                ["message-id:".len()..]
                .trim()
                .to_owned();
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        assert_eq!(kept(&app).await, 1);
        let feedback = app.api::<dyn MailFeedback>().unwrap();
        let outcome = feedback
            .record_for_message(
                Feedback::new("ada@example.com", FeedbackKind::Complaint).message_id(message_id),
            )
            .await
            .unwrap();
        assert!(outcome.is_some_and(|outcome| outcome.suppressed));
        drain(&app).await;
        assert_eq!(outbox.written().len(), 1, "the queued private mail is not sent");
        assert_eq!(kept(&app).await, 0);
        mailer.send(&tenant, Mail::new("ada@example.com", "Sale", "Ad.")).await.unwrap();
        assert_eq!(list(&app, "?status=skipped").await["data"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Thư riêng tư qua máy chủ SMTP chung không lấy lượt hạn mức của khách: khách hạ hạn mức xuống 1 thư / phút rồi xem
/// thư thường của mình có phải chờ ngay sau một yêu cầu qua API công khai không thì không dò ra được người nhận.
#[tokio::test]
async fn thu_rieng_tu_khong_tinh_han_muc_cua_khach() {
    TestDatabase::run(async |test| {
        let (port, lines) = crate::tests::fake_smtp_answering(b"250 ok\r\n").await;
        let outbox = Outbox::new();
        let url = format!("smtp://127.0.0.1:{port}");
        let extra =
            [("AUTOXIDE_MAIL_SMTP_URL", url.as_str()), ("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "1")];
        let app = app_with(test, &outbox, &extra).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        drain(&app).await;
        mailer.send(&tenant, Mail::new("bob@example.com", "Hello", "Ordinary.")).await.unwrap();
        drain(&app).await;
        assert_eq!(list(&app, "?status=waiting").await["data"].as_array().unwrap().len(), 0);
        let sent = list(&app, "?status=sent").await;
        assert_eq!(sent["data"].as_array().unwrap().len(), 1, "{sent}");
        let lines = lines.lock().unwrap().clone();
        assert!(lines.iter().any(|line| line.contains("ada@example.com")), "{lines:?}");
    })
    .await
    .unwrap();
}

/// Khoá chống trùng của thư riêng tư là HMAC theo khoá của từng khách: cùng khoá của bên gửi ở hai khách ra hai mã khác
/// nhau (băm theo khoá chung thì một khách đối chiếu được mã của khách kia).
#[tokio::test]
async fn khoa_chong_trung_rieng_tu_theo_khach() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let mailer = app.api::<dyn Mailer>().unwrap();
        for tenant in [app.tenant("a").await.unwrap(), app.default_tenant()] {
            let mut mail = private("ada@example.com");
            mail.dedupe_key = Some("privacy.request:42".to_owned());
            mailer.send(&tenant, mail).await.unwrap();
        }
        let keys: Vec<(Option<String>,)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT unique_key FROM mail_jobs WHERE kind = 'mail.send'")
            .all()
            .await
            .unwrap();
        assert_eq!(keys.len(), 2);
        assert_ne!(keys[0].0, keys[1].0);
    })
    .await
    .unwrap();
}

/// Job của thư riêng tư ẩn khỏi nhân sự của khách (`EnqueueOptions::hidden`): không vào danh sách dead-letter của người
/// giữ `kernel.jobs.read`, không đếm trong hàng đợi khách thấy khi tách / gộp. Thư thường thì không ẩn.
#[tokio::test]
async fn job_thu_rieng_tu_an_khoi_khach() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&tenant, Mail::new("ada@example.com", "Hello", "Ordinary.")).await.unwrap();
        mailer.send(&tenant, private("grace@example.com")).await.unwrap();
        let hidden: Vec<(Option<bool>, String)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT hidden, payload FROM mail_jobs ORDER BY id")
            .all()
            .await
            .unwrap();
        assert_eq!(hidden.len(), 2, "{hidden:?}");
        assert_eq!(hidden[0].0, None, "an ordinary mail is not hidden: {hidden:?}");
        assert_eq!(hidden[1].0, Some(true), "{hidden:?}");
        assert!(hidden[1].1.contains("\"private\":true"), "{hidden:?}");
    })
    .await
    .unwrap();
}
