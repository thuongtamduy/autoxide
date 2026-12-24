//! Thư xếp cùng transaction với thay đổi của module gửi (`Mailer::send_in`), cả hai database: rollback thì không có thư,
//! commit thì gửi đúng một lần kể cả khi job chạy lại, và sai thì báo ngay lúc gọi.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Outbox as AuditOutbox;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::mail::{Mail, Mailer};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase, all_tenants};
use uuid::Uuid;

use crate::attachments::Attachments;
use crate::bounces::Bounces;
use crate::config::Limits;
use crate::messages::MessageLog;
use crate::messages::entity::MailMessage;
use crate::service::MailService;

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Outbox(PathBuf);

impl Outbox {
    fn new() -> Self {
        Outbox(std::env::temp_dir().join(format!("autoxide-mail-tx-{}", Uuid::now_v7())))
    }

    /// Nội dung mọi thư đã gửi.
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

fn builder<'a>(test: &'a TestDatabase, outbox: &Outbox) -> TestAppBuilder<'a> {
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
        .setting("AUTOXIDE_MAIL_MAX_RECIPIENTS", "3")
        .tenant("a")
        .tenant("b")
        .module(crate::module())
}

async fn app(test: &TestDatabase, outbox: &Outbox) -> TestApp {
    builder(test, outbox).build().await.unwrap()
}

/// Module thử giữ một `MailService` dựng như module `mail`, để test gọi thẳng `queue` với cùng một khoá chạy lại.
struct Direct(Arc<OnceLock<MailService>>);

impl Module for Direct {
    fn manifest(&self) -> Manifest {
        Manifest::new("direct", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let limits = Limits { recipients: 3, attachments: 1, attachment_bytes: 1 };
        let messages = Arc::new(MessageLog::new(context.require::<SecretKey>()?));
        let bounces = Bounces {
            hard_limit: 3,
            retention_days: 365,
            outbox: AuditOutbox::standalone("mail", [crate::bounces::ADDRESS_SUPPRESSED]),
            messages: Some(messages.clone()),
            directory: None,
        };
        let attachments = Attachments::new(
            context.later::<dyn autoxide_files::api::Files>(),
            context.recheck(),
            limits,
        );
        let rate = crate::rate::SendRate::new(
            0,
            0,
            (0, 0),
            context.kernel()?,
            context.require::<dyn autoxide_kernel::tenancy::TenantSettings>()?,
        );
        let rechecks = crate::recheck::Rechecks(context.later_contributions());
        let service = MailService::new(
            JobQueue::new("mail"),
            Arc::new(bounces),
            messages,
            Arc::new(attachments),
            (Arc::new(rate), rechecks),
            limits,
        );
        assert!(self.0.set(service).is_ok());
        Ok(())
    }
}

async fn drain(app: &TestApp) {
    for _ in 0..100 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep coming back");
}

/// Xếp `mail` trong một transaction của `tenant` rồi commit.
async fn commit(app: &TestApp, tenant: &TenantContext, mail: Mail) -> Result<(), Error> {
    let mailer = app.api::<dyn Mailer>().unwrap();
    let transaction = tenant.db().begin_write().await?;
    mailer.send_in(&transaction, tenant, mail).await?;
    transaction.commit().await
}

async fn log(tenant: &TenantContext) -> Vec<MailMessage> {
    tenant.db().read_latest().find::<MailMessage>().all().await.unwrap()
}

/// Số job loại `kind` trong hàng đợi, mọi khách.
async fn jobs(app: &TestApp, kind: &str) -> usize {
    let rows: Vec<(String,)> = all_tenants(app.database())
        .read_latest()
        .sql("SELECT kind FROM mail_jobs")
        .all()
        .await
        .unwrap();
    rows.iter().filter(|(found,)| found == kind).count()
}

#[tokio::test]
async fn rollback_thi_khong_gui_commit_thi_gui() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let a = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();

        // Rollback tường minh, và bỏ transaction giữa chừng (lỗi sau `send_in`): không job, không dòng nhật ký, không thư.
        let transaction = a.db().begin_write().await.unwrap();
        let mail = Mail::new("ada@example.com", "Never", "x");
        mailer.send_in(&transaction, &a, mail.clone()).await.unwrap();
        transaction.rollback().await.unwrap();
        let transaction = a.db().begin_write().await.unwrap();
        mailer.send_in(&transaction, &a, mail).await.unwrap();
        drop(transaction);
        drain(&app).await;
        assert_eq!(jobs(&app, crate::accept::ACCEPT).await, 0);
        assert!(log(&a).await.is_empty());
        assert!(outbox.written().is_empty());

        // Commit: gửi, sau commit chứ không trước.
        let transaction = a.db().begin_write().await.unwrap();
        mailer
            .send_in(&transaction, &a, Mail::new("ada@example.com", "Welcome", "Hello"))
            .await
            .unwrap();
        assert!(outbox.written().is_empty());
        transaction.commit().await.unwrap();
        drain(&app).await;
        let written = outbox.written();
        assert_eq!(written.len(), 1);
        assert!(written[0].contains("Subject: Welcome"), "{}", written[0]);
        let rows = log(&a).await;
        assert_eq!(rows.len(), 1);
        // Bên gửi không cho khoá: khoá nội bộ chống chạy lại không thành "mẫu thư" ở nhật ký.
        assert_eq!((rows[0].status.as_str(), &rows[0].template), ("sent", &None));
        assert!(log(&app.tenant("b").await.unwrap()).await.is_empty());
    })
    .await
    .unwrap();
}

/// Máy chủ dừng sau khi thư đã vào hàng mà trước khi job `mail.accept` được đánh dấu xong: job chạy lại, thư chỉ gửi
/// một lần cho mỗi người nhận.
#[tokio::test]
async fn job_chay_lai_khong_gui_hai_lan() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let a = app.tenant("a").await.unwrap();
        commit(&app, &a, Mail::new("ada@example.com", "Once", "x").cc("bob@example.com"))
            .await
            .unwrap();
        drain(&app).await;
        assert_eq!(outbox.written().len(), 2);

        let all = all_tenants(app.database()).begin_write().await.unwrap();
        let again = all
            .sql("UPDATE mail_jobs SET completed_at = NULL WHERE kind = 'mail.accept'")
            .execute()
            .await
            .unwrap();
        all.commit().await.unwrap();
        assert_eq!(again, 1);
        drain(&app).await;
        assert_eq!(outbox.written().len(), 2);
        assert_eq!(jobs(&app, crate::service::SEND).await, 2);
        assert_eq!(log(&a).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Hai worker cùng chạy một job (worker cũ hết hạn giữ), và hai thư cùng khoá xếp cùng lúc: mỗi trường hợp một thư.
#[tokio::test]
async fn chay_dong_thoi_van_mot_thu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let built = Arc::new(OnceLock::new());
        let app = builder(test, &outbox).module(Direct(built.clone())).build().await.unwrap();
        let a = app.tenant("a").await.unwrap();
        let service = built.get().unwrap();
        let rerun = "accept:1";
        let mail = || Mail::new("ada@example.com", "Once", "x");
        let (one, two) = tokio::join!(
            service.queue(&a, mail(), Some(rerun)),
            service.queue(&a, mail(), Some(rerun))
        );
        one.unwrap();
        two.unwrap();
        assert_eq!(jobs(&app, crate::service::SEND).await, 1);

        let keyed = || mail().dedupe_key("news.issue:7");
        let (one, two) = tokio::join!(commit(&app, &a, keyed()), commit(&app, &a, keyed()));
        one.unwrap();
        two.unwrap();
        // Hai job `mail.accept` chạy song song trong cùng một lượt của worker.
        drain(&app).await;
        assert_eq!(jobs(&app, crate::accept::ACCEPT).await, 2);
        assert_eq!(outbox.written().len(), 2);
        assert_eq!(log(&a).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Sổ tài khoản giả: chỉ có người trong tập.
struct People(std::sync::Mutex<std::collections::HashSet<Uuid>>);

#[autoxide_kernel::async_trait]
impl autoxide_auth::api::Users for People {
    async fn find(
        &self,
        _: &TenantContext,
        id: Uuid,
    ) -> Result<Option<autoxide_auth::api::User>, Error> {
        let known = self.0.lock().unwrap().contains(&id);
        Ok(known.then(|| {
            autoxide_auth::api::User::new(
                id,
                "ada@example.com",
                "Ada",
                autoxide_kernel::access::Realm::Staff,
                autoxide_kernel::time::Timestamp::now(),
            )
        }))
    }
}

/// Tài khoản bị xoá sau khi thư được commit mà trước khi job chạy: không gửi, không dòng nhật ký nào sinh lại.
#[tokio::test]
async fn tai_khoan_bi_xoa_trong_luc_cho_thi_bo_thu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        let people = Arc::new(People(std::sync::Mutex::new([ada, bob].into())));
        let users: Arc<dyn autoxide_auth::api::Users> = people.clone();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.to_str().unwrap())
            .provide::<dyn autoxide_auth::api::Users>(users)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        for user in [ada, bob] {
            let mail = Mail::new("ada@example.com", "Hi", "x").to_user(user);
            commit(&app, &tenant, mail).await.unwrap();
        }
        people.0.lock().unwrap().remove(&ada);
        crate::erasure::forget(&tenant, ada).await.unwrap();
        drain(&app).await;
        assert_eq!(outbox.written().len(), 1);
        let owners: Vec<_> = log(&tenant).await.into_iter().map(|row| row.user_id).collect();
        assert_eq!(owners, [Some(bob)]);
    })
    .await
    .unwrap();
}

/// Khoá chống trùng của bên gửi có một nghĩa ở cả hai đường, và theo từng khách.
#[tokio::test]
async fn khoa_chong_trung_chung_voi_send() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let a = app.tenant("a").await.unwrap();
        let b = app.tenant("b").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let mail = Mail::new("ada@example.com", "News", "x").dedupe_key("news.issue:1");
        commit(&app, &a, mail.clone()).await.unwrap();
        commit(&app, &a, mail.clone()).await.unwrap();
        drain(&app).await;
        mailer.send(&a, mail.clone()).await.unwrap();
        drain(&app).await;
        assert_eq!(outbox.written().len(), 1);
        assert_eq!(log(&a).await[0].template.as_deref(), Some("news.issue"));
        commit(&app, &b, mail).await.unwrap();
        drain(&app).await;
        assert_eq!(outbox.written().len(), 2);
    })
    .await
    .unwrap();
}

/// Mọi trường của thư đi qua job nguyên vẹn.
#[tokio::test]
async fn thu_giu_du_moi_truong() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let a = app.tenant("a").await.unwrap();
        let user = Uuid::now_v7();
        let mail = Mail::new("Ada <ada@example.com>", "All", "plain words")
            .html("<p>rich words</p>")
            .cc("bob@example.com")
            .bcc("spy@example.com")
            .reply_to("desk@example.com")
            .header("List-Unsubscribe", "<https://api.example.com/u/1>")
            .to_user(user)
            .account();
        commit(&app, &a, mail).await.unwrap();
        // Chỉ chạy tới khi các job `mail.send` vào hàng: job xong thì payload bị xoá trắng.
        for _ in 0..10 {
            if jobs(&app, crate::service::SEND).await > 0 {
                break;
            }
            app.run_jobs().await.unwrap();
        }
        // Thư tài khoản dùng ngân sách riêng: job `mail.send` mang cờ đó.
        let rows: Vec<(String,)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT payload FROM mail_jobs WHERE kind = 'mail.send'")
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 3);
        for (payload,) in &rows {
            let payload: serde_json::Value = serde_json::from_str(payload).unwrap();
            assert_eq!(payload["account"], true, "{payload}");
        }
        drain(&app).await;
        let written = outbox.written();
        assert_eq!(written.len(), 3);
        for text in &written {
            assert!(text.contains("Cc: bob@example.com"), "{text}");
            assert!(text.contains("Reply-To: desk@example.com"), "{text}");
            assert!(text.contains("plain words") && text.contains("rich words"), "{text}");
            assert!(!text.contains("spy@example.com"), "bcc lộ trong thư: {text}");
        }
        assert_eq!(written.iter().filter(|text| text.contains("List-Unsubscribe:")).count(), 1);
        let linked: Vec<_> =
            log(&a).await.into_iter().filter(|row| row.user_id == Some(user)).collect();
        assert_eq!(linked.len(), 1, "chỉ người nhận `to` gắn tài khoản");
    })
    .await
    .unwrap();
}

/// Sai thì báo ngay, không để lại gì trong transaction: địa chỉ hỏng, header lạ, quá số người nhận, đính kèm không nêu
/// người gửi, thư riêng tư, transaction của khách khác.
#[tokio::test]
async fn sai_thi_bao_ngay_luc_goi() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let a = app.tenant("a").await.unwrap();
        let b = app.tenant("b").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let ada = || Mail::new("ada@example.com", "Hi", "x");
        let many = ada().cc("b@example.com").cc("c@example.com").cc("d@example.com");
        let cases = [
            (Mail::new("not an address", "Hi", "x"), "to"),
            (ada().header("Bcc", "eve@example.com"), "headers[0].name"),
            (many, "cc"),
            (ada().attach(Uuid::now_v7()), "attachments"),
        ];
        let transaction = a.db().begin_write().await.unwrap();
        for (mail, field) in cases {
            let error = mailer.send_in(&transaction, &a, mail).await.unwrap_err();
            assert_eq!(error.code(), "validation_failed", "{field}: {error}");
            assert_eq!(error.fields()[0].field, field);
        }
        // Lỗi lập trình của module gửi, không phải ô nhập sai.
        for (tenant, mail) in [(&b, ada()), (&a, ada().private_recipient())] {
            let error = mailer.send_in(&transaction, tenant, mail).await.unwrap_err();
            assert_eq!(error.code(), "internal_error", "{error}");
        }
        // Transaction vẫn dùng được sau các lần bị từ chối.
        mailer.send_in(&transaction, &a, ada()).await.unwrap();
        transaction.commit().await.unwrap();
        drain(&app).await;
        assert_eq!(outbox.written().len(), 1);
        assert!(log(&b).await.is_empty());
    })
    .await
    .unwrap();
}

/// Đính kèm không đọc được chỉ biết sau khi commit: thư không gửi, job còn lại với lỗi để người vận hành thấy.
#[tokio::test]
async fn dinh_kem_hong_thi_job_bao_loi() {
    TestDatabase::run(async |test| {
        // Đồng hồ đứng yên: job chờ thử lại không tới hạn lần nữa trong lúc test chạy.
        test.clock().set(autoxide_kernel::time::Timestamp::now());
        let outbox = Outbox::new();
        let app = app(test, &outbox).await;
        let a = app.tenant("a").await.unwrap();
        let caller = Principal::new(Uuid::now_v7(), Vec::<String>::new());
        let mail =
            Mail::new("ada@example.com", "Hi", "x").attach(Uuid::now_v7()).on_behalf_of(&caller);
        commit(&app, &a, mail).await.unwrap();
        drain(&app).await;
        let rows: Vec<(String, i32, Option<String>)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT kind, attempts, last_error FROM mail_jobs WHERE kind LIKE 'mail.%' AND last_error IS NOT NULL")
            .all()
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!((rows[0].0.as_str(), rows[0].1), (crate::accept::ACCEPT, 1));
        assert!(outbox.written().is_empty());
        assert!(log(&a).await.is_empty());
    })
    .await
    .unwrap();
}
