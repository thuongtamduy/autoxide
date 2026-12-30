//! Hỏi lại module gửi ngay trước khi gửi (`Mail::recheck`), cả hai database: từ chối có hiệu lực đúng lúc transaction của
//! module commit, dù thư đang chờ ở bước nào; chỉ chạm thư của đúng module và đúng khách; đua với lúc gửi thì mỗi thư
//! hoặc đi đúng một lần, hoặc không đi.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_files::api::{FileInfo, Files, OpenedFile, PublicFile};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::mail::{Mail, MailRate, MailRecheck, Mailer};
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{FakeMailer, TestApp, TestAppBuilder, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

use crate::messages::entity::MailMessage;

/// Thư mục `.eml` riêng của một test, tự xoá khi xong.
struct Outbox(PathBuf);

impl Outbox {
    fn new() -> Self {
        Outbox(std::env::temp_dir().join(format!("autoxide-mail-recheck-{}", Uuid::now_v7())))
    }

    /// Số thư đã gửi tới `address`.
    fn sent_to(&self, address: &str) -> usize {
        let Ok(entries) = std::fs::read_dir(self.0.join("mail")) else { return 0 };
        entries
            .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
            .filter(|mail| mail.contains(&format!("To: {address}\r\n")))
            .count()
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Bảng của module `news`: lượt gửi mà người nhận đã từ chối. SQL viết tay vì record của crate này chỉ nhận bảng
/// `mail_…`.
struct Tables;

impl autoxide_kernel::migration::Migration for Tables {
    fn name(&self) -> &'static str {
        "m0001_create_news"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("news_refusal")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("news_refusal");
    }
}

/// Phần module `news` trả lời; test đọc nó đã bị hỏi gì.
#[derive(Default)]
struct Answers {
    asked: Mutex<Vec<(String, bool)>>,
    /// Khác 0: người nhận từ chối (commit) ngay SAU khi module trả lời "còn muốn" lần thứ mấy về thư của họ (đua sát nút,
    /// tất định).
    refuse_after: AtomicUsize,
    /// Lời từ chối mà bên từ chối đã thấy commit xong.
    committed: Mutex<HashSet<Uuid>>,
    broken: AtomicBool,
}

impl Answers {
    fn asked(&self, key: &str) -> Vec<bool> {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|(found, _)| found == key).map(|(_, answer)| *answer).collect()
    }
}

#[autoxide_kernel::async_trait]
impl MailRecheck for Answers {
    async fn still_wanted(&self, tenant: &TenantContext, dedupe_key: &str) -> Result<bool, Error> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(Error::internal("cannot tell"));
        }
        let id: Uuid = dedupe_key.strip_prefix("news.issue:").unwrap().parse().unwrap();
        let committed = self.committed.lock().unwrap().contains(&id);
        let refused: Vec<(Uuid,)> = tenant
            .db()
            .read_latest()
            .sql("SELECT id FROM news_refusal WHERE tenant_id = :tenant AND id = :id")
            .bind("id", id)
            .all()
            .await?;
        let wanted = refused.is_empty();
        assert!(!(committed && wanted), "a committed refusal is always seen");
        self.asked.lock().unwrap().push((dedupe_key.to_owned(), wanted));
        if wanted && self.asked(dedupe_key).len() == self.refuse_after.load(Ordering::SeqCst) {
            refuse(tenant, id).await?;
        }
        Ok(wanted)
    }
}

struct News(Arc<Answers>);

impl Module for News {
    fn manifest(&self) -> Manifest {
        Manifest::new("news", "").migrations(|| vec![Box::new(Tables)])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn MailRecheck>(self.0.clone())
    }
}

/// Module khác, trả lời "không" cho mọi câu hỏi.
struct Orders;

#[autoxide_kernel::async_trait]
impl MailRecheck for Orders {
    async fn still_wanted(&self, _: &TenantContext, _: &str) -> Result<bool, Error> {
        Ok(false)
    }
}

impl Module for Orders {
    fn manifest(&self) -> Manifest {
        Manifest::new("orders", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn MailRecheck>(Arc::new(Orders))
    }
}

/// `mail` đứng TRƯỚC các module gửi, như ở binary.
fn builder<'a>(test: &'a TestDatabase, outbox: &Outbox) -> TestAppBuilder<'a> {
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.join("mail").to_str().unwrap())
        .setting("AUTOXIDE_MAIL_TENANT_PER_HOUR", "0")
        .tenant("a")
        .tenant("b")
        .module(crate::module())
}

async fn refuse_in(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    transaction
        .sql(
            "INSERT INTO news_refusal (tenant_id, id) VALUES (:tenant, :id) ON CONFLICT DO NOTHING",
        )
        .bind("id", id)
        .execute()
        .await?;
    Ok(())
}

/// Người nhận từ chối: thay đổi của module, trong transaction của nó.
async fn refuse(tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    refuse_in(&transaction, id).await?;
    transaction.commit().await
}

fn key(id: Uuid) -> String {
    format!("news.issue:{id}")
}

fn issue(to: &str, id: Uuid) -> Mail {
    Mail::new(to, "News", "x").dedupe_key(key(id)).recheck()
}

async fn drain(app: &TestApp) {
    for _ in 0..100 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep coming back");
}

/// Trạng thái các thư của khách, theo thứ tự vào hàng.
async fn statuses(tenant: &TenantContext) -> Vec<String> {
    let mut rows = tenant.db().read_latest().find::<MailMessage>().all().await.unwrap();
    rows.sort_by_key(|row| row.id);
    rows.into_iter().map(|row| row.status).collect()
}

/// Từ chối commit thì thư đang chờ không đi, ở cả hai cách xếp; rollback thì vẫn đi. Thư không cần hỏi lại của cùng
/// module, thư của module khác và thư cùng khoá của khách khác không đổi gì.
#[tokio::test]
async fn tu_choi_cung_transaction_chi_cham_dung_thu() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let answers = Arc::new(Answers::default());
        let app = builder(test, &outbox).module(News(answers.clone())).module(Orders);
        let app = app.build().await.unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let mailer = app.api::<dyn Mailer>().unwrap();
        let ids: Vec<Uuid> = (0..4).map(|_| Uuid::now_v7()).collect();
        mailer.send(&a, issue("refused@example.com", ids[0])).await.unwrap();
        let transaction = a.db().begin_write().await.unwrap();
        mailer.send_in(&transaction, &a, issue("in@example.com", ids[1])).await.unwrap();
        transaction.commit().await.unwrap();
        mailer.send(&a, issue("kept@example.com", ids[2])).await.unwrap();
        mailer.send(&a, issue("changed-mind@example.com", ids[3])).await.unwrap();
        // Cùng khoá ở khách B; thư giao dịch của `news`; thư của `orders` (module đó trả lời "không" cho thư của nó).
        mailer.send(&b, issue("tenant-b@example.com", ids[0])).await.unwrap();
        let receipt = Mail::new("receipt@example.com", "Receipt", "x");
        mailer.send(&a, receipt.dedupe_key(format!("news.receipt:{}", ids[0]))).await.unwrap();
        let shipped = Mail::new("shipped@example.com", "Shipped", "x").dedupe_key("orders.sent:1");
        mailer.send(&a, shipped.recheck()).await.unwrap();

        for id in &ids[..2] {
            refuse(&a, *id).await.unwrap();
        }
        let transaction = a.db().begin_write().await.unwrap();
        refuse_in(&transaction, ids[3]).await.unwrap();
        transaction.rollback().await.unwrap();
        drain(&app).await;

        for (address, sent) in [
            ("refused@example.com", 0),
            ("in@example.com", 0),
            ("kept@example.com", 1),
            ("changed-mind@example.com", 1),
            ("tenant-b@example.com", 1),
            ("receipt@example.com", 1),
            ("shipped@example.com", 0),
        ] {
            assert_eq!(outbox.sent_to(address), sent, "{address}");
        }
        let mut seen = statuses(&a).await;
        seen.sort();
        assert_eq!(seen, ["sent", "sent", "sent", "withdrawn", "withdrawn", "withdrawn"]);
        assert_eq!(statuses(&b).await, ["sent"]);
        // `news` chỉ bị hỏi về thư cần hỏi lại của chính nó: một lần khi "không", hai lần khi thư đi (trước hạn mức, trước
        // lúc trao cho máy chủ thư).
        assert_eq!(answers.asked.lock().unwrap().len(), 2 + 2 * 3);
        // Gửi lại cùng khoá sau khi đã rút: vẫn là thư cũ.
        mailer.send(&a, issue("refused@example.com", ids[0])).await.unwrap();
        drain(&app).await;
        assert_eq!(outbox.sent_to("refused@example.com"), 0);
    })
    .await
    .unwrap();
}

/// Thư đang chờ hạn mức mà bị từ chối: không đi và không tốn lượt của thư còn cần gửi. Mức đang áp đọc được qua `rate`.
#[tokio::test]
async fn thu_cho_han_muc_bi_tu_choi_khong_ton_luot() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = builder(test, &outbox)
            .setting("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "2")
            .user_in("b", "admin-b", 2, &["kernel.settings.manage"])
            .module(News(Arc::default()))
            .build()
            .await
            .unwrap();
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        let mailer = app.api::<dyn Mailer>().unwrap();
        assert_eq!(mailer.rate(&a).await.unwrap(), MailRate::new(Some(2), None));
        for (name, value, expected) in [
            ("per_minute", "1", MailRate::new(Some(1), None)),
            ("per_hour", "30", MailRate::new(Some(1), Some(30))),
        ] {
            let path = format!("/api/v1/kernel/settings/mail.rate.{name}");
            let set = app.put(&path).token("admin-b").json(json!({"value": value})).send();
            let set = set.await.unwrap();
            assert!(set.status_code().is_success(), "{}", set.text());
            assert_eq!(mailer.rate(&b).await.unwrap(), expected);
        }
        assert_eq!(mailer.rate(&a).await.unwrap(), MailRate::new(Some(2), None));

        let ids: Vec<Uuid> = (0..6).map(|_| Uuid::now_v7()).collect();
        for (index, id) in ids.iter().enumerate() {
            mailer.send(&a, issue(&format!("n{index}@example.com"), *id)).await.unwrap();
        }
        drain(&app).await;
        let waiting = statuses(&a).await;
        assert_eq!(waiting.iter().filter(|status| *status == "sent").count(), 2, "{waiting:?}");
        assert_eq!(waiting.iter().filter(|status| *status == "waiting").count(), 4);
        // Hai thư đang chờ bị từ chối; hai thư còn lại đi trọn trong cửa sổ sau.
        let mut refused = 0;
        for (index, id) in ids.iter().enumerate() {
            if outbox.sent_to(&format!("n{index}@example.com")) == 0 && refused < 2 {
                refuse(&a, *id).await.unwrap();
                refused += 1;
            }
        }
        // Mọi thư chờ tới hạn ngay khi cửa sổ đếm mở lại.
        app.clock().advance(Duration::from_mins(5));
        drain(&app).await;
        let mut done = statuses(&a).await;
        done.sort();
        assert_eq!(done, ["sent", "sent", "sent", "sent", "withdrawn", "withdrawn"]);
    })
    .await
    .unwrap();
}

/// Máy chủ thư hỏng: thư chờ thử lại mà bị từ chối thì lần thử sau không gửi nữa. Module lỗi hay đã tắt: không gửi, thư ở
/// lại hàng.
#[tokio::test]
async fn thu_cho_thu_lai_bi_tu_choi_va_khong_hoi_duoc() {
    TestDatabase::run(async |test| {
        // Đồng hồ đứng yên, chỉ bài này chỉnh: để nó trôi thì trên máy chậm lượt thử lại tới hạn ngay trong một lần `drain`, thành thừa một
        // lần thử.
        test.clock().set(Timestamp::now());
        let outbox = Outbox::new();
        let answers = Arc::new(Answers::default());
        // Cổng vừa đóng: mọi lần gửi bị từ chối kết nối (lỗi tạm).
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let app = builder(test, &outbox)
            .setting("AUTOXIDE_MAIL_SMTP_URL", &format!("smtp://{closed}"))
            .module(News(answers.clone()))
            .build()
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let id = Uuid::now_v7();
        mailer.send(&a, issue("ada@example.com", id)).await.unwrap();
        drain(&app).await;
        assert_eq!(statuses(&a).await, ["queued"]);
        answers.broken.store(true, Ordering::SeqCst);
        app.clock().advance(Duration::from_mins(1));
        drain(&app).await;
        assert_eq!(statuses(&a).await, ["queued"]);
        answers.broken.store(false, Ordering::SeqCst);
        refuse(&a, id).await.unwrap();
        app.clock().advance(Duration::from_mins(1));
        drain(&app).await;
        assert_eq!(statuses(&a).await, ["withdrawn"]);
        // Lần thử đầu hỏi hai lần (trước hạn mức, sát lúc gửi); lần cuối bị từ chối ngay câu đầu.
        assert_eq!(answers.asked(&key(id)), [true, true, false]);
        app.clock().advance(Duration::from_hours(2));
        drain(&app).await;
        assert_eq!(answers.asked(&key(id)).len(), 3, "a withdrawn mail is done");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn module_da_tat_thi_thu_o_lai_hang() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", outbox.0.join("mail").to_str().unwrap())
            .module(crate::module())
            .module(News(Arc::default()))
            .build()
            .await
            .unwrap();
        let a = app.default_tenant();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let id = Uuid::now_v7();
        mailer.send(&a, issue("ada@example.com", id)).await.unwrap();
        let ordinary = Mail::new("bob@example.com", "Hi", "x").dedupe_key("news.receipt:1");
        mailer.send(&a, ordinary).await.unwrap();
        let transaction = a.db().begin_write().await.unwrap();
        mailer.send_in(&transaction, &a, issue("eve@example.com", Uuid::now_v7())).await.unwrap();
        transaction.commit().await.unwrap();

        // Tiến trình khác, `news` không chạy, trên cùng database.
        let (modules, _database) = crate::rate_tests::restart(
            test,
            &[("AUTOXIDE_MAIL_FILE_DIR", outbox.0.join("mail").to_str().unwrap())],
        )
        .await;
        let worker = modules.worker(1).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(outbox.sent_to("bob@example.com"), 1);
        assert_eq!(outbox.sent_to("ada@example.com"), 0);
        // Hoãn, không tốn lần thử nào.
        let held: Vec<(i32,)> = all_tenants(app.database())
            .read_latest()
            .sql("SELECT attempts FROM mail_jobs WHERE completed_at IS NULL AND kind = 'mail.send'")
            .all()
            .await
            .unwrap();
        assert_eq!(held, [(0,), (0,)]);
        // Module chạy lại: thư đi.
        app.clock().advance(Duration::from_hours(2));
        drain(&app).await;
        assert_eq!(outbox.sent_to("ada@example.com"), 1);
        assert_eq!(outbox.sent_to("eve@example.com"), 1);

        // Module không bao giờ chạy lại: quá 30 ngày thì thư thất bại có mã, không nằm mãi trong hàng.
        mailer.send(&a, issue("late@example.com", Uuid::now_v7())).await.unwrap();
        app.clock().advance(Duration::from_hours(24 * 31));
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(outbox.sent_to("late@example.com"), 0);
        let rows = a.db().read_latest().find::<MailMessage>().all().await.unwrap();
        let failed: Vec<_> =
            rows.iter().filter(|row| row.status == "failed").map(|row| &row.failure).collect();
        assert_eq!(failed, [&Some(crate::recheck::SENDER_ABSENT.to_owned())]);
    })
    .await
    .unwrap();
}

/// Từ chối commit sau câu hỏi đầu (thư đang lấy lượt, đang đọc đính kèm): vẫn kịp. Từ chối commit sau câu hỏi cuối: thư đang
/// được trao cho máy chủ thư, vẫn đi, đúng một lần.
#[tokio::test]
async fn tu_choi_sat_nut() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let answers = Arc::new(Answers::default());
        answers.refuse_after.store(1, Ordering::SeqCst);
        let app = builder(test, &outbox)
            .user_in("a", "ada", 0xada, &["files.upload"])
            .publish_users()
            .provide::<dyn Files>(Arc::new(AnyFile))
            .module(News(answers.clone()))
            .build()
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let (plain, attached) = (Uuid::now_v7(), Uuid::now_v7());
        mailer.send(&a, issue("plain@example.com", plain)).await.unwrap();
        let file = Uuid::now_v7();
        let ada =
            Principal::new(Uuid::from_u128(0xada), ["files.upload".to_owned()]).in_tenant(a.id());
        let mail = issue("attached@example.com", attached).attach(file).on_behalf_of(&ada);
        mailer.send(&a, mail).await.unwrap();
        drain(&app).await;
        assert_eq!(outbox.sent_to("plain@example.com"), 0);
        assert_eq!(answers.asked(&key(plain)), [true, false]);
        assert_eq!(outbox.sent_to("attached@example.com"), 0);
        assert_eq!(answers.asked(&key(attached)), [true, false]);
        assert_eq!(statuses(&a).await, ["withdrawn", "withdrawn"]);

        answers.refuse_after.store(2, Ordering::SeqCst);
        let leaving = Uuid::now_v7();
        mailer.send(&a, issue("leaving@example.com", leaving)).await.unwrap();
        drain(&app).await;
        assert_eq!(outbox.sent_to("leaving@example.com"), 1);
        assert_eq!(answers.asked(&key(leaving)), [true, true]);
    })
    .await
    .unwrap();
}

/// Kho file giả: mọi ID là một file nhỏ ai cũng xem được.
struct AnyFile;

#[autoxide_kernel::async_trait]
impl Files for AnyFile {
    async fn find(&self, _: &TenantContext, _: &Principal, id: Uuid) -> Result<FileInfo, Error> {
        Ok(FileInfo::new(id, "terms.txt", "text/plain", 5, "", Timestamp::now()))
    }

    async fn open(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        id: Uuid,
    ) -> Result<OpenedFile, Error> {
        let content = Box::pin(futures_util::stream::iter([Ok("terms".into())]));
        Ok(OpenedFile::new(self.find(tenant, caller, id).await?, content))
    }

    async fn open_cleaned(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        id: Uuid,
    ) -> Result<OpenedFile, Error> {
        self.open(tenant, caller, id).await
    }

    async fn cleaned_size(&self, _: &TenantContext, _: &Principal, _: Uuid) -> Result<u64, Error> {
        Ok(5)
    }

    async fn public_files(
        &self,
        _: &TenantContext,
        _: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, PublicFile>, Error> {
        Ok(std::collections::HashMap::new())
    }

    async fn public_now(
        &self,
        _: &TenantContext,
        _: &[Uuid],
    ) -> Result<std::collections::HashSet<Uuid>, Error> {
        Ok(std::collections::HashSet::new())
    }
}

/// Bốn worker gửi trong lúc người nhận từ chối: mỗi thư đi đúng một lần hoặc không đi, thư chỉ đi khi câu trả lời cuối là
/// "còn muốn", và thư đã từ chối trước khi worker chạy thì không bao giờ đi.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tu_choi_dua_voi_nhieu_worker() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let answers = Arc::new(Answers::default());
        let app = builder(test, &outbox)
            .setting("AUTOXIDE_MAIL_TENANT_PER_MINUTE", "1000")
            .module(News(answers.clone()))
            .build()
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let ids: Vec<Uuid> = (0..24).map(|_| Uuid::now_v7()).collect();
        for (index, id) in ids.iter().enumerate() {
            mailer.send(&a, issue(&format!("r{index}@example.com"), *id)).await.unwrap();
        }
        for id in &ids[..8] {
            refuse(&a, *id).await.unwrap();
        }
        let workers: Vec<_> = (0..4).map(|_| app.modules().worker(4).unwrap()).collect();
        let refusing = async {
            for id in &ids[8..16] {
                refuse(&a, *id).await.unwrap();
                answers.committed.lock().unwrap().insert(*id);
            }
        };
        let (one, two, three, four, ()) = tokio::join!(
            workers[0].run_once(),
            workers[1].run_once(),
            workers[2].run_once(),
            workers[3].run_once(),
            refusing,
        );
        for ran in [one, two, three, four] {
            ran.unwrap();
        }
        drain(&app).await;
        for (index, id) in ids.iter().enumerate() {
            let sent = outbox.sent_to(&format!("r{index}@example.com"));
            let last = answers.asked(&key(*id)).last().copied().unwrap();
            assert_eq!(sent, usize::from(last), "{index}");
            assert!(index >= 8 || sent == 0, "{index}");
            assert!(index < 16 || sent == 1, "{index}");
        }
    })
    .await
    .unwrap();
}

/// Thư riêng tư cũng hỏi lại được; rút thì nội dung bị xoá như khi gửi xong. Thư cần hỏi lại mà không ai trả lời được, hay
/// là thư tài khoản, bị từ chối ngay lúc xếp — ở `FakeMailer` cũng vậy.
#[tokio::test]
async fn thu_rieng_tu_va_loi_lap_trinh() {
    TestDatabase::run(async |test| {
        let outbox = Outbox::new();
        let app = builder(test, &outbox).module(News(Arc::default())).build().await.unwrap();
        let a = app.tenant("a").await.unwrap();
        let mailer = app.api::<dyn Mailer>().unwrap();
        let id = Uuid::now_v7();
        mailer.send(&a, issue("secret@example.com", id).private_recipient()).await.unwrap();
        refuse(&a, id).await.unwrap();
        drain(&app).await;
        assert_eq!(outbox.sent_to("secret@example.com"), 0);
        assert!(statuses(&a).await.is_empty());
        let rows =
            a.db().read_latest().find::<crate::private::entity::PrivateRecipient>().all().await;
        let rows = rows.unwrap();
        assert_eq!((rows[0].status.as_str(), rows[0].mail.as_str()), ("withdrawn", ""));

        let plain = || Mail::new("ada@example.com", "Hi", "x").recheck();
        let fake = FakeMailer::new();
        for wrong in [plain(), plain().dedupe_key("issue-1"), issue("a@example.com", id).account()]
        {
            let error = mailer.send(&a, wrong.clone()).await.unwrap_err();
            assert_eq!(error.code(), "internal_error", "{wrong:?}");
            assert_eq!(fake.send(&a, wrong).await.unwrap_err().code(), "internal_error");
        }
        let nobody = plain().dedupe_key("orders.sent:1");
        let transaction = a.db().begin_write().await.unwrap();
        let error = mailer.send_in(&transaction, &a, nobody.clone()).await.unwrap_err();
        assert_eq!(error.code(), "internal_error");
        drop(transaction);

        // `FakeMailer` hỏi đúng module qua app, và báo khi không có module trả lời.
        let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
        fake.send(&a, issue("one@example.com", first)).await.unwrap();
        fake.send(&a, issue("two@example.com", second)).await.unwrap();
        fake.send(&a, Mail::new("three@example.com", "Hi", "x")).await.unwrap();
        assert_eq!(fake.wanted(&app, &a).await.unwrap().len(), 3);
        refuse(&a, first).await.unwrap();
        let left = fake.wanted(&app, &a).await.unwrap();
        let left: Vec<&str> = left.iter().map(|mail| mail.to.as_str()).collect();
        assert_eq!(left, ["two@example.com", "three@example.com"]);
        assert!(fake.wanted(&app, &app.tenant("b").await.unwrap()).await.unwrap().is_empty());
        fake.send(&a, nobody).await.unwrap();
        assert_eq!(fake.wanted(&app, &a).await.unwrap_err().code(), "internal_error");
        assert_eq!(fake.rate(&a).await.unwrap(), MailRate::default());
        fake.set_rate(MailRate::new(Some(5), Some(100)));
        assert_eq!(fake.rate(&a).await.unwrap().per_hour, Some(100));
    })
    .await
    .unwrap();
}
