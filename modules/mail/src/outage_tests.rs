//! Lời từ chối nhận thư mạnh hơn dội (lý do được nâng lên, không mất khi dọn theo hạn hay xoá tài khoản); thư đang chờ tới tài
//! khoản đã xoá không gửi; máy chủ SMTP riêng của khách hỏng liên tục thì ghi event. Cả SQLite và Postgres.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use autoxide_auth::api::{User, Users};
use autoxide_kernel::access::Realm;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::mail::{Mail, Mailer};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase, all_tenants};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Feedback, FeedbackKind, MailFeedback};
use crate::bounces::entity::MailBounce;
use crate::messages::entity::MailMessage;

const ADA: Uuid = Uuid::from_u128(0xada);

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Outbox(PathBuf);

impl Outbox {
    fn new() -> Self {
        Outbox(std::env::temp_dir().join(format!("autoxide-mail-outage-{}", Uuid::now_v7())))
    }

    fn sent_to(&self, address: &str) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.0) else { return 0 };
        entries
            .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
            .filter(|mail| mail.contains(address))
            .count()
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn builder<'a>(test: &'a TestDatabase, outbox: &Outbox) -> TestAppBuilder<'a> {
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
        .setting("AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT", "1")
        .user("admin", 1, &["mail.bounces.read", "mail.bounces.manage", "kernel.settings.manage"])
}

/// Chạy job tới khi hết việc tới hạn.
async fn drain(app: &TestApp) {
    for _ in 0..10 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
}

/// Lý do trong các event `name`, theo thứ tự ghi.
async fn reasons(app: &TestApp, name: &str) -> Vec<String> {
    let sql = "SELECT payload FROM mail_events WHERE name = :name ORDER BY id";
    let rows: Vec<(String,)> = all_tenants(app.database())
        .read_latest()
        .sql(sql)
        .bind("name", name.to_owned())
        .all()
        .await
        .unwrap();
    rows.iter()
        .map(|(raw,)| {
            serde_json::from_str::<Value>(raw).unwrap()["reason"].as_str().unwrap().into()
        })
        .collect()
}

async fn bounce(app: &TestApp, address: &str) -> Option<MailBounce> {
    app.default_tenant()
        .db()
        .read_latest()
        .find::<MailBounce>()
        .filter(MailBounce::ADDRESS.eq(address.to_owned()))
        .one()
        .await
        .unwrap()
}

#[tokio::test]
async fn khieu_nai_va_chan_tay_nang_ly_do_chan_vi_doi_va_khong_mat() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = builder(test, &outbox).module(crate::module()).build().await.unwrap();
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let feedback = app.api::<dyn MailFeedback>().unwrap();
        // Sáu địa chỉ của Ada đều chặn vì dội; sau đó một khiếu nại, một bị chặn tay, một giữ nguyên. Ba địa chỉ cuối giả dòng
        // ghi trước bản này, đã khiếu nại mà lý do vẫn là `bounces`: chưa ai gỡ chặn; gỡ rồi khiếu nại lại; khiếu nại rồi
        // mới gỡ (lời từ chối đã hết).
        let all = ["complained", "hand", "bounced", "old", "again", "released"]
            .map(|name| format!("{name}@example.com"));
        let [complained, by_hand, only_bounced, legacy, again, released] =
            all.each_ref().map(String::as_str);
        for address in all.iter().map(String::as_str) {
            mailer.send(&tenant, Mail::new(address, "Hi", "Hello").to_user(ADA)).await.unwrap();
        }
        drain(&app).await;
        for address in all.iter().map(String::as_str) {
            let done =
                feedback.record(&tenant, Feedback::new(address, FeedbackKind::HardBounce)).await;
            assert!(done.unwrap().suppressed);
        }
        let first = bounce(&app, complained).await.unwrap().suppressed_at;
        let report =
            || feedback.record(&tenant, Feedback::new(complained, FeedbackKind::Complaint));
        // Địa chỉ đã bị chặn từ trước: `suppressed` là "lần này làm nó bị chặn".
        assert!(!report().await.unwrap().suppressed);
        assert!(!report().await.unwrap().suppressed);
        for _ in 0..2 {
            let answer = app
                .post("/api/v1/mail/bounces/suppress")
                .token("admin")
                .json(json!({"email": by_hand}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            assert_eq!(answer.json()["data"]["suppressed_reason"], "manual");
        }
        let row = bounce(&app, complained).await.unwrap();
        assert_eq!(row.suppressed_reason.as_deref(), Some("complaint"));
        assert_eq!(row.suppressed_at, first, "suppressed since the bounce");
        // Event: sáu lần chặn vì dội, rồi mỗi lần nâng lý do đúng một event.
        assert_eq!(
            reasons(&app, "mail.address_suppressed").await,
            [["bounces"; 6].as_slice(), &["complaint", "manual"]].concat()
        );
        // Dội thêm sau lời từ chối: không hạ lý do xuống.
        feedback.record(&tenant, Feedback::new(by_hand, FeedbackKind::HardBounce)).await.unwrap();
        assert_eq!(
            bounce(&app, by_hand).await.unwrap().suppressed_reason.as_deref(),
            Some("manual")
        );
        let transaction = tenant.db().begin_write().await.unwrap();
        let now = Timestamp::now();
        let hours = |ago: i64| Some(now - Duration::from_hours(ago));
        for (address, complaint, release) in
            [(legacy, hours(2), None), (again, hours(1), hours(2)), (released, hours(2), hours(1))]
        {
            transaction
                .update::<MailBounce>()
                .set(MailBounce::COMPLAINT_COUNT, 1)
                .set(MailBounce::LAST_COMPLAINT_AT, complaint)
                .set(MailBounce::RELEASED_AT, release)
                .filter(MailBounce::ADDRESS.eq(address.to_owned()))
                .exec()
                .await
                .unwrap();
        }
        transaction.commit().await.unwrap();

        // Xoá tài khoản: chỉ dòng dội thường mất; lời từ chối ở lại, không còn gắn tài khoản.
        crate::erasure::forget(&tenant, ADA).await.unwrap();
        assert!(bounce(&app, only_bounced).await.is_none());
        assert!(bounce(&app, released).await.is_none());
        for address in [complained, by_hand, legacy, again] {
            let row = bounce(&app, address).await.unwrap();
            assert!(row.suppressed_at.is_some() && row.user_id.is_none(), "{row:?}");
        }
        // Dọn theo hạn, nhiều năm sau: cũng vậy.
        let bounces = crate::bounces::Bounces {
            hard_limit: 1,
            retention_days: 365,
            outbox: autoxide_kernel::event::Outbox::standalone("mail", []),
            messages: None,
            directory: None,
        };
        let later = Timestamp::now() + Duration::from_days(3650);
        bounces.cleanup(all_tenants(app.database()), later).await.unwrap();
        for address in [complained, by_hand, legacy, again] {
            mailer.send(&tenant, Mail::new(address, "Hi", "Again")).await.unwrap();
        }
        drain(&app).await;
        for address in [complained, by_hand, legacy, again] {
            assert!(bounce(&app, address).await.is_some(), "{address}");
            assert_eq!(outbox.sent_to(address), 1, "{address}: only the first mail went");
        }
    })
    .await
    .unwrap();
}

/// Danh bạ giả: mọi ID đều là tài khoản, trừ những ID đã xoá.
#[derive(Default)]
struct Accounts(Mutex<HashSet<Uuid>>);

#[autoxide_kernel::async_trait]
impl Users for Accounts {
    async fn find(&self, _: &TenantContext, id: Uuid) -> Result<Option<User>, Error> {
        let gone = self.0.lock().unwrap().contains(&id);
        let user = User::new(id, "ada@example.com", "Ada", Realm::Staff, Timestamp::now());
        Ok((!gone).then_some(user))
    }
}

#[tokio::test]
async fn thu_dang_cho_toi_tai_khoan_da_xoa_khong_gui() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let accounts = Arc::new(Accounts::default());
        let users: Arc<dyn Users> = accounts.clone();
        let app = builder(test, &outbox)
            .provide::<dyn Users>(users)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        drain(&app).await;
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let other = Uuid::from_u128(0xb0b);
        // Thư tới tài khoản của Ada (kèm bản cc tới người khác), thư tới người khác, thư không nêu tài khoản.
        let mail = Mail::new("ada@example.com", "Hi", "Hello").cc("carol@example.com").to_user(ADA);
        mailer.send(&tenant, mail).await.unwrap();
        mailer.send(&tenant, Mail::new("bob@example.com", "Hi", "x").to_user(other)).await.unwrap();
        mailer.send(&tenant, Mail::new("raw@example.com", "Hi", "x")).await.unwrap();
        let private = Mail::new("ada-private@example.com", "Hi", "x").to_user(ADA);
        mailer.send(&tenant, private.private_recipient()).await.unwrap();
        // Tài khoản bị xoá trong lúc thư chờ, event xoá chưa tới `mail`.
        accounts.0.lock().unwrap().insert(ADA);
        drain(&app).await;

        for (address, sent) in [("bob@example.com", 1), ("raw@example.com", 1), ("ada-private", 0)]
        {
            assert_eq!(outbox.sent_to(address), sent, "{address}");
        }
        // Bản cc vẫn tới Carol (header `To` của nó nêu Ada như bên gửi viết); bản `to` không đi.
        let read = tenant.db().read_latest();
        let rows = read.find::<MailMessage>().all().await.unwrap();
        let status = |copy: &str, recipient: &str| {
            let mask = crate::messages::mask(recipient);
            rows.iter().find(|r| r.copy == copy && r.recipient == mask).unwrap().status.clone()
        };
        assert_eq!(status("cc", "carol@example.com"), "sent");
        assert_eq!(status("to", "ada@example.com"), "queued");
        assert_eq!(outbox.sent_to("carol@example.com"), 1);
        // Job xong hẳn, không thử lại.
        let waiting: Vec<(i64,)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT COUNT(*) FROM mail_jobs WHERE completed_at IS NULL")
            .all()
            .await
            .unwrap();
        assert_eq!(waiting[0].0, 0);
    })
    .await
    .unwrap();
}

async fn set(app: &TestApp, name: &str, value: &str) {
    let path = format!("/api/v1/kernel/settings/{name}");
    let request = app.request(Method::PUT, &path).token("admin").json(json!({"value": value}));
    let answer = request.send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
}

/// Chạy lần thử tiếp theo của mọi thư đang chờ như lần thứ `attempt`.
async fn attempt(app: &TestApp, attempt: i32) {
    let transaction = all_tenants(app.database()).begin_write().await.unwrap();
    transaction
        .sql("UPDATE mail_jobs SET run_at = created_at, attempts = :before WHERE completed_at IS NULL")
        .bind("before", attempt - 1)
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    app.run_jobs().await.unwrap();
}

#[tokio::test]
async fn smtp_rieng_hong_lien_tuc_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = builder(test, &outbox)
            .setting("AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS", "true")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        drain(&app).await;
        let tenant = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let send = |to: &'static str| mailer.send(&tenant, Mail::new(to, "Hi", "Hello"));

        // Chưa đặt người gửi: thư mất ngay nên báo từ thư đầu; thư thứ hai không báo lại.
        // Cổng vừa đóng: không ai nghe.
        let port = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap().port()
        };
        set(&app, "mail.connection.smtp.url", &format!("smtp://127.0.0.1:{port}")).await;
        send("one@example.com").await.unwrap();
        send("two@example.com").await.unwrap();
        drain(&app).await;
        assert_eq!(reasons(&app, "mail.smtp_failing").await, ["mail.sender_missing"]);

        // Đủ cấu hình mà không kết nối được: vài lần thử đầu chưa báo, tới ngưỡng thì một event.
        set(&app, "mail.connection.smtp.from", "shop@shop.example").await;
        send("three@example.com").await.unwrap();
        send("four@example.com").await.unwrap();
        attempt(&app, 1).await;
        attempt(&app, crate::outage::FAILING_ATTEMPT - 1).await;
        assert_eq!(reasons(&app, "mail.smtp_failing").await.len(), 1);
        // Vừa có thư gửi được: máy chủ không hỏng hẳn, chưa báo.
        let mark = |at: Timestamp| {
            let tenant = tenant.clone();
            async move {
                let transaction = tenant.db().begin_write().await.unwrap();
                transaction
                    .update::<MailMessage>()
                    .set(MailMessage::STATUS, "sent".to_owned())
                    .set(MailMessage::SENT_AT, Some(at))
                    .filter(MailMessage::RECIPIENT.eq(crate::messages::mask("one@example.com")))
                    .exec()
                    .await
                    .unwrap();
                transaction.commit().await.unwrap();
            }
        };
        mark(Timestamp::now()).await;
        attempt(&app, crate::outage::FAILING_ATTEMPT).await;
        assert_eq!(reasons(&app, "mail.smtp_failing").await.len(), 1);
        mark(Timestamp::now() - Duration::from_hours(2)).await;
        attempt(&app, crate::outage::FAILING_ATTEMPT).await;
        attempt(&app, crate::outage::FAILING_ATTEMPT + 1).await;
        assert_eq!(
            reasons(&app, "mail.smtp_failing").await,
            ["mail.sender_missing", "mail.smtp_unreachable"]
        );
    })
    .await
    .unwrap();
}

/// Câu trả lời tạm thời về MỘT người nhận (greylisting, hộp thư đầy) không phải lỗi của máy chủ: không báo.
#[tokio::test]
async fn cau_tra_loi_ve_nguoi_nhan_khong_phai_may_chu_hong() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = builder(test, &outbox)
            .setting("AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS", "true")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        drain(&app).await;
        let (port, received) =
            crate::tests::fake_smtp_answering(b"450 4.2.0 greylisted, try later\r\n").await;
        set(&app, "mail.connection.smtp.url", &format!("smtp://127.0.0.1:{port}")).await;
        set(&app, "mail.connection.smtp.from", "shop@shop.example").await;
        let mailer = app.api::<dyn Mailer>().unwrap();
        mailer.send(&app.default_tenant(), Mail::new("a@example.com", "Hi", "x")).await.unwrap();
        attempt(&app, crate::outage::FAILING_ATTEMPT).await;
        assert!(received.lock().unwrap().iter().any(|line| line.starts_with("RCPT TO")));
        assert!(reasons(&app, "mail.smtp_failing").await.is_empty());
    })
    .await
    .unwrap();
}
