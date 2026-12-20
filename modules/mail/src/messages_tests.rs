//! Test nhật ký thư trên database gate đang chọn: mỗi thư một dòng (người nhận che bớt, không lưu thân thư), trạng
//! thái theo đường đi của thư (chờ hạn mức, đã gửi, dội, khiếu nại, bị chặn, lỗi), lọc qua REST và MCP, quyền đọc riêng,
//! cách ly khách, dọn theo hạn giữ.

use std::path::PathBuf;

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants, tool};
use serde_json::{Value, json};

use crate::api::{Feedback, FeedbackKind, MailFeedback};

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Outbox(PathBuf);

impl Outbox {
    fn new() -> Self {
        Outbox(std::env::temp_dir().join(format!("autoxide-mail-log-{}", uuid::Uuid::now_v7())))
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const READ: &[&str] = &["mail.messages.read"];

async fn app(test: &TestDatabase, outbox: &Outbox, extra: &[(&str, &str)]) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
        .setting("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "2")
        .setting("AUTOXIDE_MAIL_TENANT_PER_HOUR", "0");
    for (name, value) in extra {
        builder = builder.setting(name, value);
    }
    builder
        .tenant("a")
        .tenant("b")
        .user_in("a", "reader-a", 1, READ)
        .user_in("b", "reader-b", 2, READ)
        .user_in("a", "nobody-a", 3, &["mail.bounces.read"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Chạy job tới khi không còn job tới hạn.
async fn drain(app: &TestApp) {
    for _ in 0..100 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep coming back");
}

/// Trang nhật ký của khách của `who` với bộ lọc `query`.
async fn list(app: &TestApp, who: &str, query: &str) -> Value {
    let answer = app.get(&format!("/api/v1/mail/messages{query}")).token(who).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()
}

/// Trạng thái của các thư trong trang, sắp xếp để so.
fn statuses(page: &Value) -> Vec<String> {
    let mut found: Vec<String> = page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["status"].as_str().unwrap().to_owned())
        .collect();
    found.sort();
    found
}

fn mail(to: &str, key: &str) -> Mail {
    let mut mail = Mail::new(to, "Reset your password", "Secret body: follow the link.");
    mail.dedupe_key = Some(key.to_owned());
    mail
}

#[tokio::test]
async fn moi_thu_mot_dong_cho_han_muc_roi_gui_loc_va_cach_ly() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox, &[]).await;
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let mailer = app.api::<dyn Mailer>().unwrap();
        for index in 0..3 {
            let key = format!("auth.password_reset:{index}");
            mailer.send(&a, mail(&format!("Ada.Lovelace{index}@Example.com"), &key)).await.unwrap();
        }
        mailer.send(&b, mail("bob@example.com", "auth.verify_email:1")).await.unwrap();

        // Vừa vào hàng: `queued`, người nhận che bớt, mẫu lấy từ khoá của bên gửi.
        let queued = list(&app, "reader-a", "").await;
        assert_eq!(statuses(&queued), ["queued", "queued", "queued"]);
        let first = &queued["data"][0];
        assert_eq!(first["recipient"], json!("a***@example.com"));
        assert_eq!(first["template"], json!("auth.password_reset"));
        assert!(first.get("subject").is_none(), "{first}");

        // Mức 2 thư mỗi phút: 2 thư đi, thư thứ 3 chờ hạn mức (`waiting`).
        drain(&app).await;
        assert_eq!(statuses(&list(&app, "reader-a", "").await), ["sent", "sent", "waiting"]);
        let waiting = list(&app, "reader-a", "?status=waiting").await;
        assert_eq!(waiting["data"].as_array().unwrap().len(), 1);
        assert!(waiting["data"][0]["sent_at"].is_null());
        let sent = list(&app, "reader-a", "?status=sent").await;
        assert!(sent["data"][0]["sent_at"].is_string(), "{sent}");

        // Lọc theo người nhận (bất kể hoa thường) và theo thời gian.
        let by_email = list(&app, "reader-a", "?email=ada.lovelace1%40example.com").await;
        assert_eq!(by_email["data"].as_array().unwrap().len(), 1);
        let future = (Timestamp::now() + Duration::from_hours(1)).to_rfc3339();
        let past = (Timestamp::now() - Duration::from_hours(1)).to_rfc3339();
        let since = list(&app, "reader-a", &format!("?since={}", urlencode(&future))).await;
        assert!(since["data"].as_array().unwrap().is_empty());
        let until = list(&app, "reader-a", &format!("?until={}", urlencode(&past))).await;
        assert!(until["data"].as_array().unwrap().is_empty());
        let window = format!("?since={}&until={}", urlencode(&past), urlencode(&future));
        assert_eq!(list(&app, "reader-a", &window).await["data"].as_array().unwrap().len(), 3);

        // Lọc sai: báo một lần mọi trường sai.
        let wrong = app
            .get(&format!(
                "/api/v1/mail/messages?status=lost&email=nope&since={}&until={}",
                urlencode(&future),
                urlencode(&past)
            ))
            .token("reader-a")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", wrong.text());
        let fields: Vec<String> = wrong.json()["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["field"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(fields, ["status", "email", "until"]);

        // Cách ly khách: B chỉ thấy thư của B; thư của A không tra được từ B.
        let b_page = list(&app, "reader-b", "").await;
        assert_eq!(b_page["data"].as_array().unwrap().len(), 1);
        assert_eq!(b_page["data"][0]["recipient"], json!("b***@example.com"));
        let id_of_a = first["id"].as_str().unwrap();
        let hidden = app.get(&format!("/api/v1/mail/messages/{id_of_a}")).token("reader-b").send();
        assert_eq!(hidden.await.unwrap().status_code(), StatusCode::NOT_FOUND);
        let own = app.get(&format!("/api/v1/mail/messages/{id_of_a}")).token("reader-a").send();
        assert_eq!(own.await.unwrap().status_code(), StatusCode::OK);

        // Quyền đọc riêng.
        let denied = app.get("/api/v1/mail/messages").token("nobody-a").send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);

        // Không có địa chỉ, tiêu đề hay thân thư nào trong bảng.
        let sql = "SELECT recipient, recipient_hash, COALESCE(template, '') FROM mail_messages";
        let rows: Vec<(String, String, String)> =
            all_tenants(app.database()).read_latest().sql(sql).all().await.unwrap();
        assert_eq!(rows.len(), 4);
        for (recipient, hash, template) in rows {
            let joined = format!("{recipient} {hash} {template}");
            assert!(!joined.contains("lovelace") && !joined.contains("bob@"), "{joined}");
            assert!(!joined.contains("Reset") && !joined.contains("Secret"), "{joined}");
            assert_eq!(hash.len(), 64);
        }

        // Tool MCP: cùng service, cùng bộ lọc, trả `pagination`.
        let mcp = app.mcp("reader-a").await.unwrap();
        let listed = mcp
            .call_tool(tool("mail.list_mail_messages", json!({"status": "sent", "limit": 1})))
            .await
            .unwrap();
        assert_eq!(listed.is_error, Some(false), "{listed:?}");
        let body = listed.structured_content.unwrap();
        assert_eq!(body["data"].as_array().unwrap().len(), 1);
        assert!(body["pagination"]["next_cursor"].is_string(), "{body}");
        let one =
            mcp.call_tool(tool("mail.get_mail_message", json!({"id": id_of_a}))).await.unwrap();
        assert_eq!(one.is_error, Some(false), "{one:?}");
        let mcp_b = app.mcp("reader-b").await.unwrap();
        let other =
            mcp_b.call_tool(tool("mail.get_mail_message", json!({"id": id_of_a}))).await.unwrap();
        assert_eq!(other.is_error, Some(true));
    })
    .await
    .unwrap();
}

/// Mã hoá phần trăm cho tham số truy vấn (`+` và `:` của RFC 3339).
fn urlencode(raw: &str) -> String {
    raw.replace('+', "%2B").replace(':', "%3A")
}

#[tokio::test]
async fn bi_chan_khieu_nai_va_doi_bao_ve_sau() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox, &[("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "0")]).await;
        let a = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let feedback = app.api::<dyn MailFeedback>().unwrap();
        mailer.send(&a, mail("ada@example.com", "news.weekly:0")).await.unwrap();
        mailer.send(&a, mail("ada@example.com", "news.weekly:1")).await.unwrap();
        mailer.send(&a, mail("bob@example.com", "news.weekly:2")).await.unwrap();
        mailer.send(&a, mail("cy@example.com", "news.weekly:4")).await.unwrap();
        drain(&app).await;

        // Nhà cung cấp báo về sau: thư đã gửi gần nhất tới địa chỉ đó đổi trạng thái, kèm mã. Báo lại cùng phản hồi
        // không lan sang thư cũ hơn.
        for _ in 0..2 {
            let complaint = Feedback::new("Ada@Example.com", FeedbackKind::Complaint).code("abuse");
            feedback.record(&a, complaint).await.unwrap();
        }
        let bounce = Feedback::new("bob@example.com", FeedbackKind::HardBounce).code("550 5.1.1");
        feedback.record(&a, bounce).await.unwrap();
        let ada = list(&app, "reader-a", "?email=ada%40example.com").await;
        assert_eq!(
            (&ada["data"][0]["status"], &ada["data"][0]["provider_code"]),
            (&json!("complained"), &json!("abuse"))
        );
        assert_eq!(ada["data"][1]["status"], json!("sent"), "{ada}");
        let bob = list(&app, "reader-a", "?email=bob%40example.com").await;
        assert_eq!(
            (&bob["data"][0]["status"], &bob["data"][0]["provider_code"]),
            (&json!("bounced"), &json!("550 5.1.1"))
        );
        // Lời chẩn đoán có địa chỉ người nhận: không vào nhật ký.
        let noisy =
            Feedback::new("cy@example.com", FeedbackKind::HardBounce).code("550 <cy@example.com>");
        feedback.record(&a, noisy).await.unwrap();
        let cy = list(&app, "reader-a", "?email=cy%40example.com").await;
        assert_eq!(
            (&cy["data"][0]["status"], &cy["data"][0]["provider_code"]),
            (&json!("bounced"), &Value::Null)
        );

        // Cùng địa chỉ ở khách khác: mã băm khác (khoá riêng từng khách) — không nối được người nhận giữa các khách.
        let b = app.tenant("b").await.unwrap();
        mailer.send(&b, mail("bob@example.com", "news.weekly:5")).await.unwrap();
        let sql = "SELECT DISTINCT recipient_hash FROM mail_messages WHERE recipient = 'b***@example.com'";
        let hashes: Vec<(String,)> =
            all_tenants(app.database()).read_latest().sql(sql).all().await.unwrap();
        assert_eq!(hashes.len(), 2, "{hashes:?}");

        // Ada bị chặn (khiếu nại): thư mới không đi, vẫn có một dòng `skipped`.
        mailer.send(&a, mail("ada@example.com", "news.weekly:3")).await.unwrap();
        let skipped = list(&app, "reader-a", "?status=skipped").await;
        assert_eq!(skipped["data"].as_array().unwrap().len(), 1);
        assert_eq!(skipped["data"][0]["template"], json!("news.weekly"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn may_chu_tu_choi_thi_doi_het_lan_thu_thi_loi() {
    TestDatabase::run(async |test| {
        let (port, _) = crate::tests::fake_smtp_answering(b"550 5.1.1 no such user\r\n").await;
        let outbox = Outbox::new();
        let url = format!("smtp://127.0.0.1:{port}");
        let app = app(test, &outbox, &[("AUTOXIDE_MAIL_SMTP_URL", url.as_str())]).await;
        let a = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let ghost = uuid::Uuid::from_u128(0x6057);
        mailer
            .send(&a, mail("ghost@example.com", "auth.verify_email:1").to_user(ghost))
            .await
            .unwrap();
        drain(&app).await;
        let page = list(&app, "reader-a", "").await;
        assert_eq!(page["data"][0]["status"], json!("bounced"));
        assert_eq!(page["data"][0]["provider_code"], json!("550 5.1.1"));
        // Dội cứng lúc gửi: dòng sổ dội gắn tài khoản nhận của thư (xoá khi tài khoản bị xoá).
        use autoxide_kernel::db::Queries as _;
        let bounce = a
            .db()
            .read()
            .find::<crate::bounces::entity::MailBounce>()
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bounce.user_id, Some(ghost));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_lan_thu_thi_loi() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        // Không máy chủ SMTP nào nghe ở cổng này: mỗi lần thử lỗi tạm thời.
        let extra = [
            ("AUTOXIDE_MAIL_SMTP_URL", "smtp://127.0.0.1:9"),
            ("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "0"),
        ];
        let app = app(test, &outbox, &extra).await;
        let a = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&a, mail("ada@example.com", "auth.verify_email:1")).await.unwrap();
        // Job gửi thư thử lại nhiều ngày (`SEND_ATTEMPTS`); test này kiểm đường hết lượt, nên rút số lượt.
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE mail_jobs SET max_attempts = 3 WHERE kind = 'mail.send'").execute().await.unwrap();
        tx.commit().await.unwrap();
        for _ in 0..30 {
            drain(&app).await;
            let tx = all_tenants(app.database()).begin_write().await.unwrap();
            tx.sql("UPDATE mail_jobs SET run_at = created_at WHERE completed_at IS NULL")
                .execute()
                .await
                .unwrap();
            tx.commit().await.unwrap();
            if list(&app, "reader-a", "?status=failed").await["data"].as_array().unwrap().len() == 1
            {
                return;
            }
        }
        let sql = "SELECT attempts, max_attempts, COALESCE(last_error, ''), CASE WHEN failed_at IS NULL THEN 0 ELSE 1 END FROM mail_jobs WHERE kind = 'mail.send'";
        let rows: Vec<(i32, i32, String, i32)> =
            all_tenants(app.database()).read_latest().sql(sql).all().await.unwrap();
        panic!("the mail never ended as failed: {rows:?} {}", list(&app, "reader-a", "").await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn don_theo_han_giu_theo_lo() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox, &[("AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS", "30")]).await;
        let a = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        for index in 0..3 {
            mailer.send(&a, mail(&format!("old{index}@example.com"), "x.y:1")).await.unwrap();
        }
        mailer.send(&a, mail("new@example.com", "x.y:2")).await.unwrap();
        // Ba thư cũ 31 ngày.
        let old = Timestamp::now() - Duration::from_hours(24 * 31);
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE mail_messages SET created_at = :at WHERE recipient LIKE 'o%'")
            .bind("at", old)
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let manifest = autoxide_kernel::module::Module::manifest(&crate::module());
        let job = autoxide_kernel::job::JobContext::for_database(
            app.database().clone(),
            crate::messages::CLEANUP,
            Value::Null,
            1,
        )
        .declared_by(&manifest);
        let handler = crate::messages::Cleanup(30, 365);
        autoxide_kernel::job::JobHandler::run(&handler, &job).await.unwrap();

        let left = list(&app, "reader-a", "").await;
        let recipients: Vec<&str> = left["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["recipient"].as_str().unwrap())
            .collect();
        assert_eq!(recipients, ["n***@example.com"]);
    })
    .await
    .unwrap();
}
