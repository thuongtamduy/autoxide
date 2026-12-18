//! SMS tới tài khoản, cả SQLite và Postgres: kênh `sms` của tin tới `Recipient::User` dùng số đã xác minh mà `auth`
//! công bố (`VerifiedPhones`); không có số, tài khoản bị khoá, số bị gỡ / thay trước lúc gửi, hay không có `auth` thì
//! `no_address` — kể cả tin gửi lại sau khi hỏng, tin chờ giờ yên lặng; gom tin (digest) không giữ SMS. Người dùng và số là bản giả (test của module không dựng module khác).

use std::sync::RwLock;

use autoxide_kernel::unstable::sms::PhoneNumber;

use super::*;

/// Số đã xác minh giả, sửa được giữa chừng (như người dùng gỡ / đổi số).
#[derive(Default)]
struct Phones(RwLock<HashMap<Uuid, String>>, std::sync::atomic::AtomicUsize);

#[autoxide_kernel::async_trait]
impl autoxide_auth::api::VerifiedPhones for Phones {
    async fn verified_phone(
        &self,
        _tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<PhoneNumber>, Error> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let phones = self.0.read().map_err(|_| Error::internal("phones lock"))?;
        Ok(phones.get(&user_id).and_then(|raw| PhoneNumber::parse(raw, "84")))
    }
}

/// Tài khoản giả, khoá được giữa chừng.
struct Accounts(RwLock<HashMap<Uuid, User>>);

#[autoxide_kernel::async_trait]
impl Users for Accounts {
    async fn find(&self, _tenant: &TenantContext, id: Uuid) -> Result<Option<User>, Error> {
        Ok(self.0.read().map_err(|_| Error::internal("accounts lock"))?.get(&id).cloned())
    }
}

#[autoxide_kernel::async_trait]
impl TenantAdmins for Accounts {
    async fn admins(&self, _tenant: &TenantContext) -> Result<Vec<User>, Error> {
        Ok(Vec::new())
    }
}

impl Accounts {
    fn lock(&self, id: u128) {
        let mut accounts = self.0.write().unwrap();
        let user = accounts.remove(&Uuid::from_u128(id)).unwrap();
        accounts.insert(Uuid::from_u128(id), user.disabled_at(Some(Timestamp::now())));
    }
}

const ALICE: u128 = 2;
const CAROL: u128 = 7;
const DAVE: u128 = 8;

const ALERTED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Sms, Channel::InApp],
    template("shop.alerted", "Order {code}", "Order {code} is ready.", "Order {code} ready"),
);

/// Loại có cả email và SMS: gom tin giữ email, SMS vẫn đi ngay.
const SHIPPED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email, Channel::Sms],
    template("shop.shipped", "Order {code}", "Order {code} shipped.", "Order {code} shipped"),
);

async fn app(
    test: &TestDatabase,
    phones: Option<Arc<Phones>>,
    sms: Option<Arc<FakeSmsSender>>,
) -> (TestApp, Arc<Accounts>) {
    build(test, phones, sms.map(|fake| fake as Arc<dyn SmsSender>)).await
}

async fn build(
    test: &TestDatabase,
    phones: Option<Arc<Phones>>,
    sms: Option<Arc<dyn SmsSender>>,
) -> (TestApp, Arc<Accounts>) {
    let at = Timestamp::now();
    let accounts = Arc::new(Accounts(RwLock::new(HashMap::from([
        (Uuid::from_u128(ALICE), user(ALICE, "alice@example.com")),
        // Bị khoá: không nhận SMS dù có số đã xác minh.
        (Uuid::from_u128(CAROL), user(CAROL, "carol@example.com").disabled_at(Some(at))),
        // Không có số đã xác minh.
        (Uuid::from_u128(DAVE), user(DAVE, "dave@example.com")),
    ]))));
    let users: Arc<dyn Users> = accounts.clone();
    let admins: Arc<dyn TenantAdmins> = accounts.clone();
    let mut builder = TestApp::builder(test)
        .user("admin", 1, ADMIN_PERMISSIONS)
        // Alice tự đặt giờ yên lặng / gom tin của mình (`/me/delivery-settings`).
        .user("alice", ALICE, &[])
        .provide::<dyn Users>(users)
        .provide::<dyn TenantAdmins>(admins);
    if let Some(sender) = sms {
        builder = builder.provide::<dyn SmsSender>(sender);
    }
    let mailer: Arc<dyn Mailer> = Arc::new(FakeMailer::new());
    builder = builder.provide::<dyn Mailer>(mailer);
    if let Some(phones) = phones {
        let phones: Arc<dyn autoxide_auth::api::VerifiedPhones> = phones;
        builder = builder.provide::<dyn autoxide_auth::api::VerifiedPhones>(phones);
    }
    let app = builder.module(crate::module()).build().await.unwrap();
    app.api::<dyn Notifier>().unwrap().declare(ALERTED).unwrap();
    app.api::<dyn Notifier>().unwrap().declare(SHIPPED).unwrap();
    (app, accounts)
}

fn to(user: u128, key: &str) -> Notification {
    Notification::new(
        ALERTED.key(),
        Recipient::User(Uuid::from_u128(user)),
        json!({"code": "A1"}),
        key,
    )
}

/// Có số đã xác minh: SMS tới đúng số; không số, tài khoản bị khoá: `no_address` (tin trong ứng dụng vẫn tới người có
/// tài khoản hoạt động).
#[tokio::test]
async fn sms_toi_so_da_xac_minh_cua_tai_khoan() {
    TestDatabase::run(async |test| {
        let phones = Arc::new(Phones::default());
        {
            let mut map = phones.0.write().unwrap();
            map.insert(Uuid::from_u128(ALICE), "+84912345678".to_owned());
            map.insert(Uuid::from_u128(CAROL), "+84912000111".to_owned());
        }
        let sms = Arc::new(FakeSmsSender::new());
        let (app, _) = app(test, Some(phones), Some(sms.clone())).await;
        let notifier = app.api::<dyn Notifier>().unwrap();
        for (user, key) in [(ALICE, "a"), (CAROL, "c"), (DAVE, "d")] {
            notifier.notify(DEFAULT_TENANT, to(user, key)).await.unwrap();
        }
        run_jobs(&app).await;
        assert_eq!(sms.last_text("+84912345678").as_deref(), Some("Order A1 ready"));
        assert_eq!(sms.sent.lock().unwrap().len(), 1);
        assert_eq!(statuses(&app, "a").await["sms"], ("sent".to_owned(), String::new()));
        for key in ["c", "d"] {
            let row = &statuses(&app, key).await["sms"];
            assert_eq!(row, &("skipped".to_owned(), "no_address".to_owned()), "{key}");
        }
    })
    .await
    .unwrap();
}

/// Số bị gỡ hay đổi, hay tài khoản bị khoá, sau khi tin được xếp hàng (tin chờ / gửi lại): kiểm lại lúc gửi — không
/// gửi tới số cũ.
#[tokio::test]
async fn so_bi_go_hay_doi_truoc_luc_gui_thi_khong_gui() {
    TestDatabase::run(async |test| {
        let phones = Arc::new(Phones::default());
        let alice = Uuid::from_u128(ALICE);
        phones.0.write().unwrap().insert(alice, "+84912345678".to_owned());
        let sms = Arc::new(FakeSmsSender::new());
        let (app, accounts) = app(test, Some(phones.clone()), Some(sms.clone())).await;
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.notify(DEFAULT_TENANT, to(ALICE, "changed")).await.unwrap();
        phones.0.write().unwrap().insert(alice, "+84987654321".to_owned());
        notifier.notify(DEFAULT_TENANT, to(ALICE, "removed")).await.unwrap();
        phones.0.write().unwrap().remove(&alice);
        // Số còn đó nhưng tài khoản bị khoá sau khi tin được xếp hàng.
        phones.0.write().unwrap().insert(Uuid::from_u128(DAVE), "+84911111111".to_owned());
        notifier.notify(DEFAULT_TENANT, to(DAVE, "locked")).await.unwrap();
        accounts.lock(DAVE);
        run_jobs(&app).await;
        assert!(sms.sent.lock().unwrap().is_empty());
        for key in ["changed", "removed", "locked"] {
            let row = &statuses(&app, key).await["sms"];
            assert_eq!(row, &("skipped".to_owned(), "no_address".to_owned()), "{key}");
        }
    })
    .await
    .unwrap();
}

/// Không có `auth` công bố số (auth tắt): SMS tới tài khoản là `no_address`, không lỗi.
#[tokio::test]
async fn khong_co_auth_thi_khong_co_sms_toi_tai_khoan() {
    TestDatabase::run(async |test| {
        let sms = Arc::new(FakeSmsSender::new());
        let (app, _) = app(test, None, Some(sms.clone())).await;
        let outcome = app
            .api::<dyn Notifier>()
            .unwrap()
            .notify(DEFAULT_TENANT, to(ALICE, "x"))
            .await
            .unwrap();
        assert!(
            outcome
                .skipped
                .iter()
                .any(|skip| skip.channel == Channel::Sms && skip.reason == SkipReason::NoAddress)
        );
        run_jobs(&app).await;
        assert!(sms.sent.lock().unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Máy chủ không có bên gửi SMS: tin tới tài khoản không tra số (không tốn query sang `auth`) và nhật ký gửi không giữ số;
/// lý do bỏ là `channel_disabled`.
#[tokio::test]
async fn khong_tra_so_khi_sms_se_khong_gui() {
    TestDatabase::run(async |test| {
        let phones = Arc::new(Phones::default());
        phones.0.write().unwrap().insert(Uuid::from_u128(ALICE), "+84912345678".to_owned());
        let (app, _) = app(test, Some(phones.clone()), None).await;
        app.api::<dyn Notifier>().unwrap().notify(DEFAULT_TENANT, to(ALICE, "off")).await.unwrap();
        run_jobs(&app).await;
        assert_eq!(phones.1.load(std::sync::atomic::Ordering::SeqCst), 0);
        let row = &statuses(&app, "off").await["sms"];
        assert_eq!(row, &("skipped".to_owned(), "channel_disabled".to_owned()));
        let (_, page) = call(&app, "GET", "/messages?channel=sms", "admin", None).await;
        assert!(!page.to_string().contains("912345678"), "{page}");
        assert_eq!(page["data"].as_array().unwrap().len(), 1, "{page}");
    })
    .await
    .unwrap();
}

/// Bên gửi SMS từ chối (lỗi vĩnh viễn, tin thành `failed` ngay) khi bật `refuse`; tắt thì gửi như bản giả thường.
#[derive(Default)]
struct Refusing {
    inner: FakeSmsSender,
    refuse: std::sync::atomic::AtomicBool,
}

#[autoxide_kernel::async_trait]
impl SmsSender for Refusing {
    fn provider(&self) -> &'static str {
        "fake"
    }

    async fn send(
        &self,
        message: autoxide_kernel::unstable::sms::SmsMessage,
    ) -> Result<autoxide_kernel::unstable::sms::SmsReceipt, Error> {
        if self.refuse.load(std::sync::atomic::Ordering::SeqCst) {
            // Lỗi `Validation` có sẵn của module: nhà cung cấp từ chối hẳn (không thử lại).
            return Err(crate::service::recipient_unknown());
        }
        self.inner.send(message).await
    }
}

/// Một tin SMS `failed` của Alice (nhà cung cấp từ chối lần đầu); trả ID của tin.
async fn failed_sms(
    app: &TestApp,
    notifier: &dyn Notifier,
    sender: &Refusing,
    key: &str,
) -> String {
    sender.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    notifier.notify(DEFAULT_TENANT, to(ALICE, key)).await.unwrap();
    run_jobs(app).await;
    sender.refuse.store(false, std::sync::atomic::Ordering::SeqCst);
    let (_, page) = call(app, "GET", "/messages?channel=sms&limit=200", "admin", None).await;
    let row = page["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["dedupe_key"] == key)
        .cloned()
        .unwrap();
    assert_eq!(row["status"], "failed", "{row}");
    row["id"].as_str().unwrap().to_owned()
}

async fn retry(app: &TestApp, id: &str) {
    let (status, body) = call(app, "POST", &format!("/messages/{id}/retry"), "admin", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    run_jobs(app).await;
}

/// Gửi lại tin SMS `failed` (`POST /messages/{id}/retry`): số kiểm lại lúc gửi lại. Số còn nguyên thì gửi tới đúng
/// số đó; số bị gỡ, đổi, hay tài khoản bị khoá giữa lần hỏng và lần gửi lại thì `no_address`, không gửi.
#[tokio::test]
async fn gui_lai_tin_sms_hong_kiem_lai_so() {
    TestDatabase::run(async |test| {
        let phones = Arc::new(Phones::default());
        let alice = Uuid::from_u128(ALICE);
        phones.0.write().unwrap().insert(alice, "+84912345678".to_owned());
        let sender = Arc::new(Refusing::default());
        let (app, accounts) = build(test, Some(phones.clone()), Some(sender.clone())).await;
        let notifier = app.api::<dyn Notifier>().unwrap();

        // Số còn nguyên: gửi lại tới đúng số.
        let kept = failed_sms(&app, notifier.as_ref(), &sender, "kept").await;
        retry(&app, &kept).await;
        assert_eq!(statuses(&app, "kept").await["sms"].0, "sent");
        assert_eq!(sender.inner.last_text("+84912345678").as_deref(), Some("Order A1 ready"));

        // Đổi số: không gửi tới số cũ, cũng không tới số mới (tin chụp số cũ).
        let changed = failed_sms(&app, notifier.as_ref(), &sender, "changed").await;
        phones.0.write().unwrap().insert(alice, "+84987654321".to_owned());
        retry(&app, &changed).await;
        let row = &statuses(&app, "changed").await["sms"];
        assert_eq!(row, &("skipped".to_owned(), "no_address".to_owned()));

        // Gỡ số.
        phones.0.write().unwrap().insert(alice, "+84912345678".to_owned());
        let removed = failed_sms(&app, notifier.as_ref(), &sender, "removed").await;
        phones.0.write().unwrap().remove(&alice);
        retry(&app, &removed).await;
        let row = &statuses(&app, "removed").await["sms"];
        assert_eq!(row, &("skipped".to_owned(), "no_address".to_owned()));

        // Tài khoản bị khoá, số vẫn đó.
        phones.0.write().unwrap().insert(alice, "+84912345678".to_owned());
        let locked = failed_sms(&app, notifier.as_ref(), &sender, "locked").await;
        accounts.lock(ALICE);
        retry(&app, &locked).await;
        let row = &statuses(&app, "locked").await["sms"];
        assert_eq!(row, &("skipped".to_owned(), "no_address".to_owned()));
        assert_eq!(sender.inner.sent.lock().unwrap().len(), 1, "chỉ lần gửi lại đầu rời máy chủ");
    })
    .await
    .unwrap();
}

/// Giờ yên lặng của Alice (UTC) chứa lúc này: từ một giờ trước tới hai giờ sau.
async fn quiet_now(app: &TestApp) {
    let hour = Timestamp::now().as_unix_seconds().div_euclid(3600).rem_euclid(24);
    let quiet = json!({
        "quiet_start": format!("{:02}:00", (hour + 23) % 24),
        "quiet_end": format!("{:02}:00", (hour + 2) % 24),
        "time_zone": "UTC",
    });
    let (status, body) = call(app, "PUT", "/me/delivery-settings", "alice", Some(quiet)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// Giờ yên lặng giữ tin SMS tới tài khoản tới lúc hết; lúc đó số kiểm lại: còn nguyên thì gửi, bị gỡ / đổi / tài khoản
/// bị khoá trong lúc chờ thì `no_address`.
#[tokio::test]
async fn gio_yen_lang_giu_sms_roi_kiem_lai_so_luc_gui() {
    TestDatabase::run(async |test| {
        let phones = Arc::new(Phones::default());
        let alice = Uuid::from_u128(ALICE);
        phones.0.write().unwrap().insert(alice, "+84912345678".to_owned());
        let sms = Arc::new(FakeSmsSender::new());
        let (app, accounts) = app(test, Some(phones.clone()), Some(sms.clone())).await;
        quiet_now(&app).await;
        let notifier = app.api::<dyn Notifier>().unwrap();

        notifier.notify(DEFAULT_TENANT, to(ALICE, "held")).await.unwrap();
        run_jobs(&app).await;
        assert!(sms.sent.lock().unwrap().is_empty(), "giờ yên lặng: chưa gửi");
        assert_eq!(statuses(&app, "held").await["sms"].0, "queued");
        // Hết giờ yên lặng, số còn nguyên: gửi.
        super::schedule::make_due(&app, "notifications.deliver").await;
        run_jobs(&app).await;
        assert_eq!(statuses(&app, "held").await["sms"].0, "sent");
        assert_eq!(sms.last_text("+84912345678").as_deref(), Some("Order A1 ready"));

        // Mỗi ca một lượt gửi riêng (ca sau không che ca trước): đổi số, gỡ số, khoá tài khoản trong lúc chờ.
        let held_then = async |key: &str| {
            notifier.notify(DEFAULT_TENANT, to(ALICE, key)).await.unwrap();
            run_jobs(&app).await;
            assert_eq!(statuses(&app, key).await["sms"].0, "queued", "{key}");
        };
        let sent_after = async |key: &str| {
            super::schedule::make_due(&app, "notifications.deliver").await;
            run_jobs(&app).await;
            let row = &statuses(&app, key).await["sms"];
            assert_eq!(row, &("skipped".to_owned(), "no_address".to_owned()), "{key}");
        };
        held_then("changed").await;
        phones.0.write().unwrap().insert(alice, "+84987654321".to_owned());
        sent_after("changed").await;
        held_then("removed").await;
        phones.0.write().unwrap().remove(&alice);
        sent_after("removed").await;
        phones.0.write().unwrap().insert(alice, "+84912345678".to_owned());
        held_then("locked").await;
        accounts.lock(ALICE);
        sent_after("locked").await;
        assert_eq!(sms.sent.lock().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Gom tin (digest) chỉ áp cho email: SMS tới tài khoản bật gom vẫn đi ngay (không `batched`), và vẫn kiểm số lúc gửi.
#[tokio::test]
async fn gom_tin_khong_giu_sms() {
    TestDatabase::run(async |test| {
        let phones = Arc::new(Phones::default());
        let alice = Uuid::from_u128(ALICE);
        phones.0.write().unwrap().insert(alice, "+84912345678".to_owned());
        let sms = Arc::new(FakeSmsSender::new());
        let (app, _) = app(test, Some(phones.clone()), Some(sms.clone())).await;
        let digest = json!({"digest": "hourly"});
        let (status, body) =
            call(&app, "PUT", "/me/delivery-settings", "alice", Some(digest)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.notify(DEFAULT_TENANT, to(ALICE, "now")).await.unwrap();
        run_jobs(&app).await;
        assert_eq!(statuses(&app, "now").await["sms"].0, "sent");
        assert_eq!(sms.last_text("+84912345678").as_deref(), Some("Order A1 ready"));
        let (_, batched) = call(&app, "GET", "/messages?status=batched", "admin", None).await;
        assert!(batched["data"].as_array().unwrap().is_empty(), "{batched}");

        // Cùng một tin có email và SMS: email chờ gom, SMS đi ngay.
        let shipped =
            Notification::new(SHIPPED.key(), Recipient::User(alice), json!({"code": "B2"}), "both");
        notifier.notify(DEFAULT_TENANT, shipped).await.unwrap();
        run_jobs(&app).await;
        let rows = statuses(&app, "both").await;
        assert_eq!(rows["sms"].0, "sent", "{rows:?}");
        assert_eq!(rows["email"].0, "batched", "{rows:?}");
        assert_eq!(sms.last_text("+84912345678").as_deref(), Some("Order B2 shipped"));
    })
    .await
    .unwrap();
}
