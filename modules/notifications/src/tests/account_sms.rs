//! SMS tới tài khoản, cả SQLite và Postgres: kênh `sms` của tin tới `Recipient::User` dùng số đã xác minh mà `auth`
//! công bố (`VerifiedPhones`); không có số, tài khoản bị khoá, số bị gỡ / thay trước lúc gửi, hay không có `auth` thì
//! `no_address`. Người dùng và số là bản giả (test của module không dựng module khác).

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

async fn app(
    test: &TestDatabase,
    phones: Option<Arc<Phones>>,
    sms: Option<Arc<FakeSmsSender>>,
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
        .provide::<dyn Users>(users)
        .provide::<dyn TenantAdmins>(admins);
    if let Some(sms) = sms {
        let sender: Arc<dyn SmsSender> = sms;
        builder = builder.provide::<dyn SmsSender>(sender);
    }
    if let Some(phones) = phones {
        let phones: Arc<dyn autoxide_auth::api::VerifiedPhones> = phones;
        builder = builder.provide::<dyn autoxide_auth::api::VerifiedPhones>(phones);
    }
    let app = builder.module(crate::module()).build().await.unwrap();
    app.api::<dyn Notifier>().unwrap().declare(ALERTED).unwrap();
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
