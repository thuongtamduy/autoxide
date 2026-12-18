//! Test thư có người nhận riêng tư (`Mail::private_recipient`): không API mail nào (nhật ký REST / MCP, bộ lọc, sổ dội,
//! số liệu) cho thấy có thư riêng tư hay không; người nhận, tiêu đề, thân không nằm trong payload job và bị xoá khi thư
//! đi / dội / bỏ cuộc; dội cứng không vào sổ dội mà thành dấu chặn ẩn; khiếu nại vào sổ dội (chặn mọi thư); thư riêng tư
//! đi SMTP chung của máy chủ; thư riêng tư không nhận cc / bcc; lịch dọn giữ thư còn chờ. Chạy trên database gate đang
//! chọn (SQLite và Postgres).

use std::path::PathBuf;

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::mail::{Mail, Mailer};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants, tool};
use serde_json::{Value, json};

use crate::api::{Feedback, FeedbackKind, MailCheck, MailFeedback};

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
pub(crate) struct Outbox(pub(crate) PathBuf);

impl Outbox {
    pub(crate) fn new() -> Self {
        Outbox(std::env::temp_dir().join(format!("autoxide-mail-private-{}", uuid::Uuid::now_v7())))
    }

    /// Nội dung mọi file `.eml` đã ghi.
    pub(crate) fn written(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.0) else { return Vec::new() };
        entries.map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap()).collect()
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) async fn app(test: &TestDatabase, outbox: &Outbox) -> TestApp {
    app_with(test, outbox, &[]).await
}

pub(crate) async fn app_with(
    test: &TestDatabase,
    outbox: &Outbox,
    extra: &[(&str, &str)],
) -> TestApp {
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

pub(crate) async fn drain(app: &TestApp) {
    for _ in 0..100 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep coming back");
}

pub(crate) async fn list(app: &TestApp, query: &str) -> Value {
    let answer =
        app.get(&format!("/api/v1/mail/messages{query}")).token("reader").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()
}

pub(crate) fn private(to: &str) -> Mail {
    let mut mail =
        Mail::new(to, "Your request", "Your request was carried out.").private_recipient();
    mail.dedupe_key = Some(format!("notifications:{}", uuid::Uuid::now_v7()));
    mail
}

/// Số dòng của `table`, mọi khách.
pub(crate) async fn count(app: &TestApp, table: &str) -> i64 {
    let rows: Vec<(i64,)> = all_tenants(app.database())
        .read_latest()
        .sql(&format!("SELECT COUNT(*) FROM {table}"))
        .all()
        .await
        .unwrap();
    rows[0].0
}

/// Số thư riêng tư còn giữ cả thư (người nhận, tiêu đề, thân).
pub(crate) async fn kept(app: &TestApp) -> i64 {
    let rows: Vec<(i64,)> = all_tenants(app.database())
        .read_latest()
        .sql("SELECT COUNT(*) FROM mail_private_recipients WHERE mail <> ''")
        .all()
        .await
        .unwrap();
    rows[0].0
}

/// Số dấu chặn ẩn của thư riêng tư.
pub(crate) async fn blocks(app: &TestApp) -> i64 {
    count(app, "mail_private_blocks").await
}

/// Sổ dội qua REST, bằng người giữ CẢ `mail.bounces.read` và `mail.messages.read`.
pub(crate) async fn bounce_book(app: &TestApp, query: &str) -> Value {
    let answer =
        app.get(&format!("/api/v1/mail/bounces{query}")).token("admin").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()
}

/// Dòng nhật ký riêng của thư riêng tư (không API nào đọc): trạng thái, mã lỗi phía mình.
pub(crate) async fn private_rows(app: &TestApp) -> Vec<(String, Option<String>)> {
    all_tenants(app.database())
        .read_latest()
        .sql("SELECT status, failure FROM mail_private_recipients ORDER BY created_at")
        .all()
        .await
        .unwrap()
}

/// Mọi điều người giữ quyền đọc mail của khách thấy qua API mail: nhật ký (mọi trạng thái), sổ dội, số liệu sổ dội,
/// event `mail.delivery_failed` (webhook), lần dùng cuối của kết nối SMTP.
pub(crate) async fn admin_view(app: &TestApp) -> Vec<Value> {
    let mut view = Vec::new();
    for query in [
        "",
        "?status=queued",
        "?status=waiting",
        "?status=sent",
        "?status=bounced",
        "?status=complained",
        "?status=skipped",
        "?status=failed",
        "?email=ada%40example.com",
    ] {
        view.push(list(app, query).await);
    }
    view.push(bounce_book(app, "").await);
    view.push(bounce_book(app, "/stats").await);
    view.push(json!(count(app, "mail_events").await));
    // Cả nội dung (giờ dùng cuối, lỗi cuối), không chỉ số dòng: lần dùng của thư riêng tư không được làm mới giờ.
    let connections: Vec<(String, Option<String>, Option<String>)> = all_tenants(app.database())
        .read_latest()
        .sql(
            "SELECT connection, CAST(last_used_at AS TEXT), last_error FROM kernel_connection_status \
             ORDER BY connection",
        )
        .all()
        .await
        .unwrap();
    view.push(json!(connections));
    view
}

pub(crate) async fn sql(app: &TestApp, statement: &str) {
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

        // Nhật ký chung không có dòng nào của thư riêng tư (API, bản xuất dữ liệu khách, xuất dữ liệu cá nhân đều đọc
        // bảng này); dòng ở nhật ký riêng, hỏi thẳng ID của nó thì 404 như thư không có.
        assert_eq!(count(&app, "mail_messages").await, 1);
        let page = list(&app, "").await;
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{page}");
        assert_eq!(rows[0]["recipient"], json!("g***@example.com"));
        let by_email = list(&app, "?email=grace.hopper%40example.com").await;
        assert_eq!(by_email["data"].as_array().unwrap().len(), 1, "{by_email}");
        let hidden: Vec<(uuid::Uuid, String)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT id, status FROM mail_private_recipients")
            .all()
            .await
            .unwrap();
        assert_eq!(hidden.len(), 1);
        assert_eq!(hidden[0].1, "sent");
        let id = hidden[0].0;
        let one = app.get(&format!("/api/v1/mail/messages/{id}")).token("reader").send().await;
        assert_eq!(one.unwrap().status_code(), StatusCode::NOT_FOUND);

        // MCP: cùng service.
        let mcp = app.mcp("reader").await.unwrap();
        let listed = mcp.call_tool(tool("mail.list_mail_messages", json!({}))).await.unwrap();
        assert_eq!(listed.structured_content.unwrap()["data"].as_array().unwrap().len(), 1);
        let got = mcp.call_tool(tool("mail.get_mail_message", json!({"id": id}))).await;
        assert!(got.map(|got| got.is_error == Some(true)).unwrap_or(true), "not found");

        // Mã băm của nhật ký riêng khác mã băm theo địa chỉ của nhật ký chung.
        let hashes = async |table: &str| -> String {
            let rows: Vec<(String,)> = all_tenants(app.database())
                .read_latest()
                .sql(&format!("SELECT recipient_hash FROM {table}"))
                .all()
                .await
                .unwrap();
            rows[0].0.clone()
        };
        assert_ne!(
            hashes("mail_private_recipients").await,
            hashes("mail_messages").await,
            "the hash must not match the address filter"
        );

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
        assert_eq!(private_rows(&app).await[0].0, "complained");
        // Khiếu nại (lời từ chối nhận thư) vào sổ dội như mọi khiếu nại: chặn mọi thư tới địa chỉ, kể cả quảng cáo
        // (NĐ 91/2020/NĐ-CP Điều 13 khoản 4). Không dấu chặn ẩn.
        let book = bounce_book(&app, "").await;
        assert_eq!(book["data"][0]["suppressed_reason"], json!("complaint"), "{book}");
        assert_eq!(blocks(&app).await, 0);
        // Thư riêng tư sau tới địa chỉ đó bị bỏ không dòng nhật ký; thư thường bị bỏ như mọi địa chỉ bị khiếu nại.
        mailer.send(&tenant, private("grace.hopper@example.com")).await.unwrap();
        assert_eq!(private_rows(&app).await.len(), 1, "no row for it");
        assert_eq!(kept(&app).await, 0);
        mailer.send(&tenant, Mail::new("grace.hopper@example.com", "Hi", "Again.")).await.unwrap();
        assert_eq!(list(&app, "?status=skipped").await["data"].as_array().unwrap().len(), 1);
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

/// Lịch dọn giữ thư riêng tư còn chờ gửi bao lâu cũng được (chờ hạn mức, mỗi lần chờ ghi lại giờ), xoá trắng thư mà
/// job đã xong (lần xoá lỗi) hay còn chờ mà đứng yên quá 7 ngày (lần ghi trạng thái cũng lỗi), xoá dòng quá hạn nhật ký,
/// dấu chặn quá hạn. Thư đã bị xoá thì job thất bại với mã riêng, không gửi nhầm.
#[tokio::test]
async fn lich_don_giu_thu_rieng_tu_con_cho() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let tenant = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let sweep = async |days: u32, block_days: u32| {
            crate::private::sweep(all_tenants(app.database()), Timestamp::now(), days, block_days)
                .await
                .unwrap()
        };
        let old = Timestamp::now() - Duration::from_hours(24 * 30);
        let age = async |app: &TestApp, column: &str| {
            let tx = all_tenants(app.database()).begin_write().await.unwrap();
            tx.sql(&format!("UPDATE mail_private_recipients SET {column} = :at"))
                .bind("at", old)
                .execute()
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };

        // Thư chờ (vd hạn mức của khách) 30 ngày, trạng thái vừa ghi lại: vẫn giữ, cả khi hạn nhật ký đã qua.
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        age(&app, "created_at").await;
        assert_eq!(sweep(1, 365).await, 0);
        sql(&app, "UPDATE mail_private_recipients SET status = 'waiting'").await;
        assert_eq!(sweep(1, 365).await, 0);
        assert_eq!(kept(&app).await, 1);
        // Còn `queued` mà không đổi quá 7 ngày: job đã xong mà lần ghi `sent` và lần xoá cùng lỗi — xoá trắng thư.
        sql(&app, "UPDATE mail_private_recipients SET status = 'queued'").await;
        age(&app, "updated_at").await;
        assert_eq!(sweep(365, 365).await, 1);
        assert_eq!(kept(&app).await, 0);
        assert_eq!(count(&app, "mail_private_recipients").await, 1, "the status row stays");
        sql(&app, "DELETE FROM mail_private_recipients").await;
        sql(&app, "DELETE FROM mail_jobs").await;
        // Job đã xong mà lần xoá lỗi (trạng thái đã `sent`): lịch dọn xoá trắng, không chờ hạn.
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        sql(&app, "UPDATE mail_private_recipients SET status = 'sent'").await;
        assert_eq!(sweep(365, 365).await, 1);
        assert_eq!(kept(&app).await, 0);
        // Dòng đã xong quá hạn nhật ký: xoá hẳn.
        age(&app, "created_at").await;
        assert_eq!(sweep(365, 365).await, 0);
        assert_eq!(sweep(1, 365).await, 1);
        assert_eq!(count(&app, "mail_private_recipients").await, 0);
        sql(&app, "DELETE FROM mail_jobs").await;

        // Thư đã bị xoá: job thất bại với mã riêng, không gửi.
        drain(&app).await;
        mailer.send(&tenant, private("cy@example.com")).await.unwrap();
        sql(&app, "UPDATE mail_private_recipients SET mail = ''").await;
        drain(&app).await;
        assert!(outbox.written().is_empty(), "nothing is sent without the address");
        let rows = private_rows(&app).await;
        assert!(
            rows.iter().any(
                |row| row.0 == "failed" && row.1.as_deref() == Some("mail.recipient_forgotten")
            ),
            "{rows:?}"
        );

        // Dấu chặn quá hạn sổ dội thì xoá.
        let messages = crate::messages::MessageLog::new(
            app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
        );
        let block = messages.private_block(&tenant, "dan@example.com").await.unwrap();
        let tx = tenant.db().begin_write().await.unwrap();
        crate::private::block(&tx, &tenant, block).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(sweep(365, 1).await, 0);
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE mail_private_blocks SET created_at = :at")
            .bind("at", old)
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(sweep(365, 365).await, 0);
        let swept = sweep(365, 1).await;
        assert_eq!((blocks(&app).await, kept(&app).await, swept), (0, 0, 1));
    })
    .await
    .unwrap();
}

/// Máy chủ SMTP từ chối hẳn thư riêng tư (`550 5.1.1`): người giữ cả `mail.bounces.read` lẫn `mail.messages.read` thấy
/// mọi API mail y như chưa có thư (không dòng nhật ký, sổ dội, event, lần dùng kết nối), thư bị xoá, dấu chặn ẩn giữ cho
/// thư riêng tư sau không gửi lại. Thư thường tới cùng địa chỉ dội thì vào sổ như thường; xoá dòng sổ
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
        let before = admin_view(&app).await;
        mailer.send(&tenant, private("Ghost <ghost@example.com>")).await.unwrap();
        drain(&app).await;

        let rows = private_rows(&app).await;
        assert_eq!(rows, [("bounced".to_owned(), None)]);
        assert_eq!(admin_view(&app).await, before, "nothing tells the mail was there");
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
        assert_eq!(private_rows(&app).await.len(), 1);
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
/// tư đang chờ bị bỏ khi địa chỉ bị chặn sau đó (lời từ chối nhận thư), mà mọi API mail không đổi gì; gỡ chặn thì gỡ cả
/// dấu chặn ẩn.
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
        assert_eq!(private_rows(&app).await, [("sent".to_owned(), None)]);

        // Thư riêng tư tiếp theo tới địa chỉ đang chặn: bỏ, không giữ địa chỉ, sổ dội không ghi gì về nó.
        mailer.send(&tenant, private("ada@example.com")).await.unwrap();
        assert_eq!(private_rows(&app).await.len(), 1, "no row for it");
        assert_eq!(kept(&app).await, 0);
        let bounce: Vec<(i32, Option<String>)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT skipped_count, last_skipped_source FROM mail_bounces")
            .all()
            .await
            .unwrap();
        assert_eq!(bounce, [(0, None)]);

        // Thư riêng tư đang chờ, địa chỉ bị chặn tay (theo yêu cầu của chủ địa chỉ): thư không đi, không dấu vết.
        mailer.send(&tenant, private("bob@example.com")).await.unwrap();
        let suppressed = app
            .post("/api/v1/mail/bounces/suppress")
            .token("admin")
            .json(json!({"email": "bob@example.com"}))
            .send()
            .await
            .unwrap();
        assert!(suppressed.status_code().is_success(), "{}", suppressed.text());
        let before = admin_view(&app).await;
        drain(&app).await;
        assert!(!outbox.written().iter().any(|eml| eml.contains("bob@example.com")));
        assert_eq!(kept(&app).await, 0);
        assert!(private_rows(&app).await.iter().any(|row| row.0 == "skipped"));
        assert_eq!(admin_view(&app).await, before, "nothing tells the mail was dropped");

        // Dấu chặn ẩn (dội cứng có `Message-ID`) gỡ được bằng chặn tay rồi gỡ chặn địa chỉ đó.
        let messages = crate::messages::MessageLog::new(
            app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
        );
        let block = messages.private_block(&tenant, "bob@example.com").await.unwrap();
        let tx = tenant.db().begin_write().await.unwrap();
        crate::private::block(&tx, &tenant, block).await.unwrap();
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
            if private_rows(&app).await.iter().any(|row| row.0 == "failed") {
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

/// Ba lần dội cứng về cùng địa chỉ của thư riêng tư cùng lúc: một dấu chặn.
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
        let write = async || {
            let tx = tenant.db().begin_write().await.unwrap();
            crate::private::block(&tx, &tenant, block).await.unwrap();
            tx.commit().await.unwrap();
        };
        tokio::join!(write(), write(), write());
        assert_eq!(blocks(&app).await, 1);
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
        assert_eq!(outbox.written().len(), 1);
        let rows = private_rows(&app).await;
        assert_eq!(rows.iter().filter(|row| row.0 == "waiting").count(), 1, "{rows:?}");
        assert_eq!(kept(&app).await, 1);
        let old = Timestamp::now() - Duration::from_hours(24 * 30);
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE mail_private_recipients SET created_at = :at")
            .bind("at", old)
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let swept = crate::private::sweep(all_tenants(app.database()), Timestamp::now(), 365, 365)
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

/// Tài khoản bị xoá: thư riêng tư đang chờ tới tài khoản đó bị xoá cùng dòng nhật ký riêng, job
/// không gửi. Khoá chống trùng của bên gửi chỉ còn dạng HMAC theo khoá của khách trong bảng job.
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
        // Không phải băm trần của khoá: ai đoán được khoá không thử ra được.
        let bare = {
            use sha2::Digest as _;
            sha2::Sha256::digest(b"privacy.request:42")
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        assert!(!key.contains(&bare), "{key}");
        mailer.send(&tenant, private("ada@example.com").to_user(user)).await.unwrap();
        assert_eq!(kept(&app).await, 2);
        assert_eq!(count(&app, "mail_messages").await, 0, "no row in the shared log");

        crate::erasure::forget(&tenant, user).await.unwrap();
        assert_eq!(kept(&app).await, 0);
        assert_eq!(
            count(&app, "mail_private_recipients").await,
            0,
            "the whole private log row goes"
        );
        drain(&app).await;
        assert!(outbox.written().is_empty());
    })
    .await
    .unwrap();
}
