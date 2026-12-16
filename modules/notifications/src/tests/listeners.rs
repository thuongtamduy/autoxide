//! Tin cho event của `auth` và `privacy` (module giả chỉ khai event): đổi mật khẩu → mail bảo mật tới chính chủ, tài
//! khoản đã xoá thì bỏ qua; hạn yêu cầu chủ thể dữ liệu / báo vi phạm → người giữ `privacy.requests.manage` /
//! `privacy.breaches.manage` ở gốc của đúng khách nhận (người giữ quyền giả là `FakeHolders`), không ai giữ hay không có
//! bên tra người giữ quyền thì quản trị viên nhận (không sang khách khác); nhân sự xin vào dữ liệu → quản trị viên nhận
//! một tin mỗi yêu cầu; chủ thể không tài khoản xin lại link → thư tới địa chỉ `privacy` trả (`privacy` giả). Event giao
//! lại không sinh tin thứ hai. Chạy trên SQLite và Postgres.

use super::*;

use autoxide_kernel::access::Permission;
use autoxide_kernel::event::{Actor, Delivered, Event, EventInfo, Outbox};
use autoxide_kernel::tenancy::{OrgId, root_of};
use autoxide_kernel::unstable::access::{HolderKind, HolderQuery, PermissionHolders};
use autoxide_testkit::FakeHolders;
use std::collections::HashSet;
use std::sync::Mutex;

use crate::listeners;
use crate::service::NotificationsService;
use autoxide_kernel::module::{Manifest, Module};

/// Module giả `name`: chỉ khai `events` và bảng event của nó.
struct Emitter {
    name: &'static str,
    events: Vec<EventInfo>,
    permissions: Vec<Permission>,
}

impl Module for Emitter {
    fn manifest(&self) -> Manifest {
        let name = self.name;
        Manifest::new(name, "")
            .events(self.events.clone())
            .permissions(self.permissions.clone())
            .migrations(move || {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    move |plan| {
                        autoxide_kernel::migration::helper_tables(
                            plan,
                            name,
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                    move |plan| {
                        autoxide_kernel::migration::drop_helper_tables(
                            plan,
                            name,
                            &[autoxide_kernel::migration::HelperTable::Events],
                        );
                    },
                )]
            })
    }
}

fn auth() -> Emitter {
    Emitter {
        name: "auth",
        events: vec![
            EventInfo::new("auth.password_changed", "A user's password was changed.")
                .about_tenant(),
            EventInfo::new("auth.support_access_requested", "Platform staff asked to enter.")
                .about_tenant(),
        ],
        permissions: Vec::new(),
    }
}

// Cùng tên với permission thật của `privacy` (module giả khai lại để danh mục permission có chúng). Mô tả chép câu
// của permission `notifications` (đã có bản dịch): test không khai bản dịch riêng cho câu của module khác.
const REQUESTS_MANAGE: Permission = Permission::new(
    "privacy.requests.manage",
    "Send security and transactional notifications of a declared kind to people of the tenant.",
);
const BREACHES_MANAGE: Permission = Permission::new(
    "privacy.breaches.manage",
    "Platform staff: send a notice to the admins of every tenant (in-app and email).",
);

fn privacy() -> Emitter {
    Emitter {
        name: "privacy",
        events: vec![
            EventInfo::new("privacy.request_deadline", "A request deadline.").about_tenant(),
            EventInfo::new("privacy.breach_deadline", "A breach deadline.").about_tenant(),
        ],
        permissions: vec![REQUESTS_MANAGE, BREACHES_MANAGE],
    }
}

/// Payload tuỳ ý dưới tên `NAME`.
#[derive(serde::Serialize)]
#[serde(transparent)]
struct Raw<const N: usize>(Value);

impl Event for Raw<0> {
    const NAME: &'static str = "auth.password_changed";
}
impl Event for Raw<1> {
    const NAME: &'static str = "auth.support_access_requested";
}
impl Event for Raw<2> {
    const NAME: &'static str = "privacy.request_deadline";
}
impl Event for Raw<3> {
    const NAME: &'static str = "privacy.breach_deadline";
}

/// Người dùng giả theo từng khách: quản trị viên là người có email bắt đầu bằng `admin`.
struct Directory(HashMap<TenantId, Vec<User>>);

#[autoxide_kernel::async_trait]
impl Users for Directory {
    async fn find(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<User>, Error> {
        Ok(self.0.get(&tenant.id()).and_then(|users| users.iter().find(|u| u.id == id)).cloned())
    }
}

#[autoxide_kernel::async_trait]
impl TenantAdmins for Directory {
    async fn admins(&self, tenant: &TenantContext) -> Result<Vec<User>, Error> {
        Ok(self
            .0
            .get(&tenant.id())
            .map(|users| users.iter().filter(|u| u.email.starts_with("admin")).cloned().collect())
            .unwrap_or_default())
    }
}

struct Setup {
    app: TestApp,
    mails: Arc<FakeMailer>,
    directory: Shared,
}

/// Khách mặc định: quản trị viên 1, người thường 2 (Alice), người xử lý yêu cầu 3 (`dpo`), người xử lý vi phạm 4
/// (`breach`); khách `other`: quản trị viên 11, người xử lý yêu cầu 12 (`dpo-other`). Không có bên tra người giữ quyền.
async fn setup(test: &TestDatabase) -> Setup {
    setup_with(test, None, None).await
}

/// Như [`setup`], với bên tra người giữ quyền `holders` (nếu có) và trần số người nhận `max` (nếu có).
async fn setup_with(
    test: &TestDatabase,
    holders: Option<Arc<dyn PermissionHolders>>,
    max: Option<&str>,
) -> Setup {
    let mails = Arc::new(FakeMailer::new());
    let mailer: Arc<dyn Mailer> = mails.clone();
    // Danh bạ tra theo ID khách, mà ID khách `other` chỉ có sau khi app dựng xong: điền sau, qua một ô dùng chung.
    let directory = Arc::new(std::sync::RwLock::new(HashMap::new()));
    let shared = Shared(directory.clone());
    let users: Arc<dyn Users> = Arc::new(shared.clone());
    let admins: Arc<dyn TenantAdmins> = Arc::new(shared.clone());
    let mut builder = TestApp::builder(test)
        .tenant("other")
        .user("admin", 1, &[])
        .user("alice", 2, &[])
        .user("dpo", 3, &[])
        .user("breach", 4, &[])
        .user_in("other", "admin-other", 11, &[])
        .user_in("other", "dpo-other", 12, &[])
        .provide::<dyn Users>(users)
        .provide::<dyn TenantAdmins>(admins)
        .provide::<dyn Mailer>(mailer);
    if let Some(holders) = holders {
        builder = builder.provide::<dyn PermissionHolders>(holders);
    }
    if let Some(max) = max {
        builder = builder.setting("AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS", max);
    }
    let app =
        builder.module(auth()).module(crate::module()).module(privacy()).build().await.unwrap();
    let other = app.tenant("other").await.unwrap();
    let mut map = directory.write().unwrap();
    map.insert(
        app.default_tenant().id(),
        vec![
            user(1, "admin@example.com"),
            user(2, "alice@example.com"),
            user(3, "dpo@example.com"),
            user(4, "breach@example.com"),
        ],
    );
    map.insert(
        other.id(),
        vec![user(11, "admin-other@example.com"), user(12, "dpo-other@example.com")],
    );
    drop(map);
    Setup { app, mails, directory: shared }
}

/// Danh bạ dùng chung, điền sau khi app dựng xong.
#[derive(Clone)]
struct Shared(Arc<std::sync::RwLock<HashMap<TenantId, Vec<User>>>>);

impl Shared {
    fn now(&self) -> Directory {
        Directory(self.0.read().unwrap().clone())
    }
}

#[autoxide_kernel::async_trait]
impl Users for Shared {
    async fn find(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<User>, Error> {
        self.now().find(tenant, id).await
    }
}

#[autoxide_kernel::async_trait]
impl TenantAdmins for Shared {
    async fn admins(&self, tenant: &TenantContext) -> Result<Vec<User>, Error> {
        self.now().admins(tenant).await
    }
}

async fn record<E: Event + serde::Serialize>(
    tenant: &TenantContext,
    module: &'static str,
    subject: Option<String>,
    event: &E,
) {
    let outbox = Outbox::standalone(module, []);
    let transaction = tenant.db().begin_write().await.unwrap();
    outbox.record(&transaction, tenant, Actor::system(), subject, event).await.unwrap();
    transaction.commit().await.unwrap();
}

/// Giao mọi event rồi chạy job gửi.
async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
    run_jobs(app).await;
}

/// Giao lại đúng một event (cùng ID) hai lần thẳng vào listener, như khi bộ phát giao lại sau khi máy chết giữa chừng.
async fn twice(app: &TestApp, event: &Delivered) {
    use autoxide_kernel::event::EventHandler;
    let service = app.api::<NotificationsService>().unwrap();
    let handler: Box<dyn EventHandler> = match event.name.as_str() {
        "auth.password_changed" => Box::new(listeners::PasswordChangedListener(service)),
        "auth.support_access_requested" => Box::new(listeners::SupportRequestListener(service)),
        _ => Box::new(listeners::PrivacyDeadlineListener(service)),
    };
    handler.handle(event).await.unwrap();
    handler.handle(event).await.unwrap();
    run_jobs(app).await;
}

async fn inbox(app: &TestApp, who: &str) -> Vec<Value> {
    let (status, inbox) = call(app, "GET", "/me/inbox", who, None).await;
    assert_eq!(status, StatusCode::OK, "{inbox}");
    inbox["data"].as_array().unwrap().clone()
}

fn mails_to(mails: &FakeMailer, to: &str) -> Vec<autoxide_kernel::unstable::mail::Mail> {
    mails.sent().into_iter().filter(|mail| mail.to == to).collect()
}

#[tokio::test]
async fn doi_mat_khau_gui_mail_bao_mat_cho_chinh_chu() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let alice = Uuid::from_u128(2);
        record(&tenant, "auth", Some(format!("auth.user:{alice}")), &Raw::<0>(json!({}))).await;
        // Tài khoản đã xoá (không còn trong danh bạ): bỏ qua, không lỗi.
        let gone = Uuid::from_u128(77);
        record(&tenant, "auth", Some(format!("auth.user:{gone}")), &Raw::<0>(json!({}))).await;
        deliver(&app).await;

        let sent = mails_to(&mails, "alice@example.com");
        assert_eq!(sent.len(), 1, "{:?}", mails.sent());
        assert_eq!(sent[0].subject, "Your password was changed");
        assert!(sent[0].text.contains("alice@example.com"), "{}", sent[0].text);
        assert!(sent[0].text.contains("Forgot password"), "{}", sent[0].text);
        assert_eq!(mails.sent().len(), 1, "only the owner gets it: {:?}", mails.sent());
        // Chỉ email: không vào hộp thư.
        assert!(inbox(&app, "alice").await.is_empty());

        // Cùng một event giao hai lần: một mail.
        let event = Delivered::new(tenant.clone(), "auth", "auth.password_changed", json!({}))
            .subject(Some(format!("auth.user:{alice}")));
        twice(&app, &event).await;
        assert_eq!(
            mails.sent().len(),
            2,
            "one more mail for the new event only: {:?}",
            mails.sent()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn han_privacy_bao_quan_tri_vien_dung_khach() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let (request, breach) = (Uuid::now_v7(), Uuid::now_v7());
        let due = "2026-12-12T08:30:00Z";
        record(
            &tenant,
            "privacy",
            Some(format!("privacy.request:{request}")),
            &Raw::<2>(json!({"id": request, "due_at": due, "overdue": true})),
        )
        .await;
        record(
            &tenant,
            "privacy",
            Some(format!("privacy.breach:{breach}")),
            &Raw::<3>(json!({"id": breach, "due_at": due, "overdue": false})),
        )
        .await;
        deliver(&app).await;

        let rows = inbox(&app, "admin").await;
        assert_eq!(rows.len(), 2, "{rows:?}");
        let titles: Vec<&str> = rows.iter().filter_map(|row| row["title"].as_str()).collect();
        assert!(titles.contains(&"A data subject request is overdue"), "{titles:?}");
        assert!(titles.contains(&"A personal data breach must be reported soon"), "{titles:?}");
        for row in &rows {
            assert_eq!(row["reason"], "role", "{row}");
            assert_eq!(row["category"], "security", "{row}");
            assert!(row["body"].as_str().unwrap().contains("2026-12-12 08:30"), "{row}");
        }
        assert!(
            rows.iter().any(|row| row["body"].as_str().unwrap().contains(&request.to_string()))
        );
        assert!(rows.iter().any(|row| row["body"].as_str().unwrap().contains(&breach.to_string())));
        assert_eq!(mails_to(&mails, "admin@example.com").len(), 2);
        // Không phải quản trị viên, và quản trị viên khách khác: không nhận.
        assert!(inbox(&app, "alice").await.is_empty());
        assert!(inbox(&app, "admin-other").await.is_empty());
        assert!(mails_to(&mails, "admin-other@example.com").is_empty());
        assert!(mails_to(&mails, "alice@example.com").is_empty());

        // Cùng một event giao hai lần: một tin mỗi kênh.
        let event = Delivered::new(
            tenant.clone(),
            "privacy",
            "privacy.request_deadline",
            json!({"id": request, "due_at": due, "overdue": false}),
        );
        twice(&app, &event).await;
        assert_eq!(inbox(&app, "admin").await.len(), 3, "delivered twice: one new item");
        assert_eq!(mails_to(&mails, "admin@example.com").len(), 3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn han_privacy_cua_khach_khac_chi_toi_khach_do() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let other = app.tenant("other").await.unwrap();
        let request = Uuid::now_v7();
        record(
            &other,
            "privacy",
            None,
            &Raw::<2>(json!({"id": request, "due_at": "2026-12-12T08:30:00Z", "overdue": false})),
        )
        .await;
        deliver(&app).await;

        let rows = inbox(&app, "admin-other").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["title"], "A data subject request is due soon");
        assert_eq!(mails_to(&mails, "admin-other@example.com").len(), 1);
        assert!(inbox(&app, "admin").await.is_empty());
        assert!(mails_to(&mails, "admin@example.com").is_empty());
    })
    .await
    .unwrap();
}

/// Bên tra giả ghi lại mọi câu hỏi nhận được, trả lời bằng `inner`.
struct Recording {
    inner: Arc<FakeHolders>,
    queries: Mutex<Vec<HolderQuery>>,
}

#[autoxide_kernel::async_trait]
impl PermissionHolders for Recording {
    async fn holders(
        &self,
        tenant: &TenantContext,
        query: &HolderQuery,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<autoxide_kernel::unstable::access::Holder>, Error>
    {
        self.queries.lock().unwrap().push(*query);
        self.inner.holders(tenant, query, page).await
    }

    async fn members(
        &self,
        tenant: &TenantContext,
        query: &autoxide_kernel::unstable::access::MemberQuery,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<autoxide_kernel::unstable::access::Holder>, Error>
    {
        self.inner.members(tenant, query, page).await
    }
}

/// `count` người giữ `privacy.requests.manage` ở gốc khách mặc định (user 1000…), có trong danh bạ.
fn many_holders(app: &TestApp, directory: &Shared, holders: &FakeHolders, count: u128) {
    let tenant = app.default_tenant().id();
    let mut map = directory.0.write().unwrap();
    let people = map.entry(tenant).or_default();
    for n in 1000..1000 + count {
        hold_at_root(holders, tenant, &REQUESTS_MANAGE, n);
        people.push(user(n, &format!("holder{n}@example.com")));
    }
}

async fn request_due(app: &TestApp) {
    record(
        &app.default_tenant(),
        "privacy",
        None,
        &Raw::<2>(
            json!({"id": Uuid::now_v7(), "due_at": "2026-12-12T08:30:00Z", "overdue": false}),
        ),
    )
    .await;
    deliver(app).await;
    // Mỗi người một job gửi mail: chạy tới khi hết việc (`run_jobs` chỉ chạy vài lô).
    let worker = app.modules().worker(64).unwrap().blocked_delay(Duration::ZERO);
    while worker.run_once().await.unwrap() > 0 {}
}

/// Hơn một trang (50) người giữ quyền: mọi người nhận đúng một tin.
#[tokio::test]
async fn han_privacy_nhieu_trang_nguoi_giu_deu_nhan() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let Setup { app, mails, directory } =
            setup_with(test, Some(holders.clone() as Arc<dyn PermissionHolders>), None).await;
        many_holders(&app, &directory, &holders, 80);
        request_due(&app).await;
        let sent = mails.sent();
        assert_eq!(sent.len(), 80, "{sent:?}");
        let to: HashSet<&str> = sent.iter().map(|mail| mail.to.as_str()).collect();
        assert_eq!(to.len(), 80);
        assert!(mails_to(&mails, "admin@example.com").is_empty());
    })
    .await
    .unwrap();
}

/// Trần số người nhận (`AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` nhỏ hơn trần riêng): không ai quá trần nhận, kể
/// cả trong trang đầu.
#[tokio::test]
async fn han_privacy_dung_o_tran_so_nguoi_nhan() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let Setup { app, mails, directory } =
            setup_with(test, Some(holders.clone() as Arc<dyn PermissionHolders>), Some("10")).await;
        many_holders(&app, &directory, &holders, 60);
        request_due(&app).await;
        assert_eq!(mails.sent().len(), 10, "{:?}", mails.sent());
    })
    .await
    .unwrap();
}

/// `user` của khách `tenant` giữ `permission` ở gốc của khách đó.
fn hold_at_root(holders: &FakeHolders, tenant: TenantId, permission: &Permission, user: u128) {
    holders.hold(tenant, permission, root_of(tenant), Uuid::from_u128(user), HolderKind::Person);
}

#[tokio::test]
async fn han_privacy_chi_toi_nguoi_giu_permission() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let recording = Arc::new(Recording { inner: holders.clone(), queries: Mutex::default() });
        let Setup { app, mails, .. } =
            setup_with(test, Some(recording.clone() as Arc<dyn PermissionHolders>), None).await;
        let tenant = app.default_tenant();
        let other = app.tenant("other").await.unwrap();
        hold_at_root(&holders, tenant.id(), &REQUESTS_MANAGE, 3);
        hold_at_root(&holders, tenant.id(), &BREACHES_MANAGE, 4);
        // Người giữ cùng permission ở khách khác: không bao giờ nhận tin của khách này.
        hold_at_root(&holders, other.id(), &REQUESTS_MANAGE, 12);
        hold_at_root(&holders, other.id(), &BREACHES_MANAGE, 12);
        // Grant ở một nhánh (không phải gốc) không đủ: `privacy` đòi quyền ở gốc. `FakeHolders` không mô phỏng cây (chỉ
        // khớp đúng nút được hỏi), nên phần kiểm thật là câu hỏi gửi bên tra (`Recording`, bên dưới).
        holders.hold(
            tenant.id(),
            &REQUESTS_MANAGE,
            OrgId::from_uuid(Uuid::now_v7()),
            Uuid::from_u128(2),
            HolderKind::Person,
        );
        let (request, breach) = (Uuid::now_v7(), Uuid::now_v7());
        let due = "2026-12-12T08:30:00Z";
        record(
            &tenant,
            "privacy",
            None,
            &Raw::<2>(json!({"id": request, "due_at": due, "overdue": true})),
        )
        .await;
        record(
            &tenant,
            "privacy",
            None,
            &Raw::<3>(json!({"id": breach, "due_at": due, "overdue": false})),
        )
        .await;
        deliver(&app).await;

        let requests = inbox(&app, "dpo").await;
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(requests[0]["title"], "A data subject request is overdue");
        assert_eq!(requests[0]["reason"], "role");
        assert!(requests[0]["body"].as_str().unwrap().contains(&request.to_string()));
        let breaches = inbox(&app, "breach").await;
        assert_eq!(breaches.len(), 1, "{breaches:?}");
        assert_eq!(breaches[0]["title"], "A personal data breach must be reported soon");
        assert_eq!(mails_to(&mails, "dpo@example.com").len(), 1);
        assert_eq!(mails_to(&mails, "breach@example.com").len(), 1);
        // Quản trị viên (không giữ permission), người giữ ở nhánh, khách khác: không nhận.
        for who in ["admin", "alice", "admin-other", "dpo-other"] {
            assert!(inbox(&app, who).await.is_empty(), "{who}");
        }
        assert_eq!(mails.sent().len(), 2, "{:?}", mails.sent());
        // Đúng như `require_at_root` của `privacy`: chỉ membership ở chính gốc của khách, không thừa hưởng, không
        // tính nhánh dưới (`FakeHolders` không mô phỏng cây, nên kiểm thẳng câu hỏi gửi bên tra).
        let queries = recording.queries.lock().unwrap().clone();
        assert!(!queries.is_empty());
        for query in &queries {
            assert_eq!(query.unit, root_of(tenant.id()), "{query:?}");
            assert!(!query.inherited && !query.below && !query.service_accounts, "{query:?}");
        }

        // Cùng một event giao hai lần: một tin mỗi kênh.
        let event = Delivered::new(
            tenant.clone(),
            "privacy",
            "privacy.request_deadline",
            json!({"id": request, "due_at": due, "overdue": false}),
        );
        twice(&app, &event).await;
        assert_eq!(inbox(&app, "dpo").await.len(), 2, "delivered twice: one new item");
        assert_eq!(mails_to(&mails, "dpo@example.com").len(), 2);
        // Giao lại lần nữa sau khi tin đã gửi xong: không thêm gì.
        twice(&app, &event).await;
        assert_eq!(inbox(&app, "dpo").await.len(), 2);
        assert_eq!(mails_to(&mails, "dpo@example.com").len(), 2);
        assert!(inbox(&app, "admin").await.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn han_privacy_khong_ai_giu_permission_thi_quan_tri_vien_nhan() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let Setup { app, mails, .. } =
            setup_with(test, Some(holders.clone() as Arc<dyn PermissionHolders>), None).await;
        let tenant = app.default_tenant();
        let other = app.tenant("other").await.unwrap();
        // Chỉ người xử lý yêu cầu; không ai giữ quyền xử lý vi phạm ở khách này (khách khác có, không tính).
        hold_at_root(&holders, tenant.id(), &REQUESTS_MANAGE, 3);
        hold_at_root(&holders, other.id(), &BREACHES_MANAGE, 12);
        // Người giữ quyền mà tài khoản đã xoá (không còn trong danh bạ): bị bỏ, không tính là đã có người nhận.
        hold_at_root(&holders, tenant.id(), &BREACHES_MANAGE, 99);
        let breach = Uuid::now_v7();
        record(
            &tenant,
            "privacy",
            None,
            &Raw::<3>(json!({"id": breach, "due_at": "2026-12-12T08:30:00Z", "overdue": true})),
        )
        .await;
        deliver(&app).await;

        let rows = inbox(&app, "admin").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["title"], "A personal data breach notification is overdue");
        assert_eq!(mails_to(&mails, "admin@example.com").len(), 1);
        for who in ["dpo", "alice", "admin-other", "dpo-other"] {
            assert!(inbox(&app, who).await.is_empty(), "{who}");
        }

        // Giao lại cùng event: quản trị viên vẫn một tin mỗi event.
        let event = Delivered::new(
            tenant.clone(),
            "privacy",
            "privacy.breach_deadline",
            json!({"id": breach, "due_at": "2026-12-12T08:30:00Z", "overdue": true}),
        );
        twice(&app, &event).await;
        assert_eq!(inbox(&app, "admin").await.len(), 2, "delivered twice: one new item");
        assert_eq!(mails_to(&mails, "admin@example.com").len(), 2);
        twice(&app, &event).await;
        assert_eq!(
            inbox(&app, "admin").await.len(),
            2,
            "delivered again after sending: nothing new"
        );
    })
    .await
    .unwrap();
}

/// Bên tra người giữ quyền từ chối hẳn (403), như `auth` với khách tạm khoá (`tenant_suspended`). Lỗi 403 lấy từ
/// kernel (người không giữ permission), không tự đặt mã lỗi trong test.
struct Refusing;

#[autoxide_kernel::async_trait]
impl PermissionHolders for Refusing {
    async fn holders(
        &self,
        _tenant: &TenantContext,
        _query: &HolderQuery,
        _page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<autoxide_kernel::unstable::access::Holder>, Error>
    {
        let nobody =
            autoxide_kernel::access::Principal::new(Uuid::from_u128(98), Vec::<String>::new());
        nobody.require(&REQUESTS_MANAGE)?;
        Err(Error::internal("a principal without permissions passed a permission check"))
    }

    async fn members(
        &self,
        _tenant: &TenantContext,
        _query: &autoxide_kernel::unstable::access::MemberQuery,
        _page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<autoxide_kernel::unstable::access::Holder>, Error>
    {
        let nobody =
            autoxide_kernel::access::Principal::new(Uuid::from_u128(98), Vec::<String>::new());
        nobody.require(&REQUESTS_MANAGE)?;
        Err(Error::internal("a principal without permissions passed a permission check"))
    }
}

#[tokio::test]
async fn han_privacy_ben_tra_tu_choi_thi_quan_tri_vien_nhan() {
    TestDatabase::run(async |test| {
        let refusing: Arc<dyn PermissionHolders> = Arc::new(Refusing);
        let Setup { app, mails, .. } = setup_with(test, Some(refusing), None).await;
        let tenant = app.default_tenant();
        record(
            &tenant,
            "privacy",
            None,
            &Raw::<2>(
                json!({"id": Uuid::now_v7(), "due_at": "2026-12-12T08:30:00Z", "overdue": false}),
            ),
        )
        .await;
        deliver(&app).await;
        assert_eq!(inbox(&app, "admin").await.len(), 1);
        assert_eq!(mails_to(&mails, "admin@example.com").len(), 1);
        assert!(inbox(&app, "admin-other").await.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn yeu_cau_ho_tro_bao_quan_tri_vien_mot_lan_moi_yeu_cau() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let request = Uuid::now_v7();
        let payload = json!({"after": {
            "request_id": request,
            "staff_user_id": Uuid::now_v7(),
            "staff_name": "Sam Support",
            "role_id": Uuid::now_v7(),
            "scope": "read",
            "hours": 4,
            "reason": "Customer reported\n\na broken invoice",
            "ticket_reference": "T-42",
            "expires_at": "2999-12-11T09:00:00Z",
        }});
        // `auth` có thể ghi event hai lần cho cùng một yêu cầu (hai ID event khác nhau).
        record(&tenant, "auth", None, &Raw::<1>(payload.clone())).await;
        record(&tenant, "auth", None, &Raw::<1>(payload)).await;
        deliver(&app).await;

        let rows = inbox(&app, "admin").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["title"], "Platform support asks to enter your workspace");
        assert_eq!(rows[0]["reason"], "role");
        let body = rows[0]["body"].as_str().unwrap();
        for part in [
            "Sam Support",
            "`read`",
            "4 hours",
            "reported a broken invoice",
            "T-42",
            "2999-12-11 09:00",
        ] {
            assert!(body.contains(part), "{part}: {body}");
        }
        assert_eq!(mails_to(&mails, "admin@example.com").len(), 1);
        assert!(inbox(&app, "alice").await.is_empty());
        assert!(inbox(&app, "admin-other").await.is_empty());

        // Giao lại cùng event: vẫn một tin.
        let event = Delivered::new(
            tenant.clone(),
            "auth",
            "auth.support_access_requested",
            json!({"after": {"request_id": request, "staff_name": "Sam Support"}}),
        );
        twice(&app, &event).await;
        assert_eq!(inbox(&app, "admin").await.len(), 1);
        assert_eq!(mails_to(&mails, "admin@example.com").len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn yeu_cau_ho_tro_da_het_han_khong_bao() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let payload = json!({"after": {
            "request_id": Uuid::now_v7(),
            "staff_name": "Sam Support",
            "scope": "read",
            "hours": 4,
            "reason": "Late event",
            "expires_at": "2020-01-01T00:00:00Z",
        }});
        record(&tenant, "auth", None, &Raw::<1>(payload)).await;
        deliver(&app).await;
        assert!(inbox(&app, "admin").await.is_empty());
        assert!(mails.sent().is_empty());
    })
    .await
    .unwrap();
}

// Loại chỉ máy chủ gửi (mọi loại `notifications` tự khai, mọi loại bảo mật kể cả do module khác khai, loại khai
// `server_only()`): gửi tay (REST hay MCP, cùng service; cả `POST /messages` và `POST /messages/email`) bị từ chối, để
// người giữ `notifications.send` không gửi được thư mang lời của hệ thống kèm link của mình. Loại giao dịch do module
// khai vẫn gửi tay được; `GET /kinds` báo trước loại nào chỉ máy chủ gửi.
#[tokio::test]
async fn loai_tu_dong_khong_gui_tay_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        const SERVER_ONLY: NotificationKind = NotificationKind::new(
            Category::Transactional,
            &[Channel::Email, Channel::InApp],
            template("shop.account_closed", "Account closed", "Your account was closed.", "Closed"),
        )
        .server_only();
        fx.notifier.declare(SERVER_ONLY).unwrap();
        assert!(crate::registry::BUILT_IN.iter().all(NotificationKind::is_server_only));
        let mut refused: Vec<&str> = crate::registry::BUILT_IN.iter().map(|kind| kind.key()).collect();
        // Viết thẳng khoá (không chỉ qua danh sách nội bộ), loại bảo mật của module khác, loại khai `server_only()`.
        refused.extend(["notifications.platform_notice", SIGN_IN.key(), SERVER_ONLY.key()]);
        for key in refused {
            for path in ["/messages", "/messages/email"] {
                let body = json!({
                    "kind": key,
                    "recipient": {"email": "x@example.com"},
                    "params": {"title": "t", "body": "b"},
                    "link": "https://example.com",
                    "dedupe_key": format!("auto-{path}"),
                });
                let (status, problem) = call(&fx.app, "POST", path, "admin", Some(body)).await;
                assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path} {key}: {problem}");
                assert_eq!(problem["errors"][0]["code"], "automatic", "{problem}");
            }
        }
        for path in ["/messages", "/messages/email"] {
            let body = json!({
                "kind": SHIPPED.key(),
                "recipient": {"email": "x@example.com"},
                "params": {"code": "DH001"},
                "dedupe_key": format!("ok-{path}"),
            });
            let (status, answer) = call(&fx.app, "POST", path, "admin", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        }
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 2);

        let (status, kinds) = call(&fx.app, "GET", "/kinds?limit=100", "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{kinds}");
        let server_only = |key: &str| {
            kinds["data"].as_array().unwrap().iter().find(|kind| kind["key"] == key).unwrap()["server_only"]
                .clone()
        };
        assert_eq!(server_only("notifications.platform_notice"), true);
        assert_eq!(server_only(SIGN_IN.key()), true);
        assert_eq!(server_only(SERVER_ONLY.key()), true);
        assert_eq!(server_only(SHIPPED.key()), false);
    })
    .await
    .unwrap();
}

/// `privacy` giả: thư cho từng `link_id` (`None`: không còn gì để gửi), và khách của mỗi lần hỏi.
struct FakeRequestLinks {
    mails: HashMap<Uuid, autoxide_privacy::api::RequestLinkMail>,
    asked: Mutex<Vec<TenantId>>,
}

#[autoxide_kernel::async_trait]
impl autoxide_privacy::api::RequestLinks for FakeRequestLinks {
    async fn request_link_mail(
        &self,
        tenant: &TenantContext,
        link_id: Uuid,
    ) -> Result<Option<autoxide_privacy::api::RequestLinkMail>, Error> {
        self.asked.lock().unwrap().push(tenant.id());
        Ok(self.mails.get(&link_id).cloned())
    }
}

/// Chủ thể không tài khoản xin lại link: thư tới đúng địa chỉ `privacy` trả, mang link (hay token khi khách chưa đặt
/// trang), đúng ngôn ngữ; event giao lại không gửi thư thứ hai; `privacy` trả `None` thì không gửi gì.
#[tokio::test]
async fn xin_link_yeu_cau_gui_thu_toi_dung_dia_chi_mot_lan() {
    use autoxide_kernel::event::EventHandler;
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let expires = Timestamp::now();
        let (with_page, with_token, gone) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let refused = Uuid::now_v7();
        let fake = Arc::new(FakeRequestLinks {
            mails: HashMap::from([
                (
                    with_page,
                    autoxide_privacy::api::RequestLinkMail::new(
                        "guest@example.com",
                        "en",
                        "r1.secret-a",
                        expires,
                        Some("https://app.example/rights?token=r1.secret-a".to_owned()),
                    ),
                ),
                (
                    with_token,
                    autoxide_privacy::api::RequestLinkMail::new(
                        "khach@example.com",
                        "vi",
                        "r1.secret-b",
                        expires,
                        None,
                    ),
                ),
                // Địa chỉ `privacy` nhận mà bên gửi thư không nhận: bỏ, không lỗi (event không thử lại mãi).
                (
                    refused,
                    autoxide_privacy::api::RequestLinkMail::new(
                        "a..b@example.com",
                        "en",
                        "r1.secret-c",
                        expires,
                        None,
                    ),
                ),
            ]),
            asked: Mutex::new(Vec::new()),
        });
        let links: Arc<dyn autoxide_privacy::api::RequestLinks> = fake.clone();
        let listener = listeners::PrivacyRequestLinkListener {
            service: app.api::<NotificationsService>().unwrap(),
            links: autoxide_kernel::module::Later::ready(Some(links)),
        };
        let event = |link_id: Uuid| {
            Delivered::new(
                tenant.clone(),
                "privacy",
                "privacy.request_link_requested",
                json!({"link_id": link_id, "subject_id": Uuid::now_v7()}),
            )
        };

        // Giao hai lần cùng một event: một thư, có link.
        let first = event(with_page);
        listener.handle(&first).await.unwrap();
        listener.handle(&first).await.unwrap();
        listener.handle(&event(with_token)).await.unwrap();
        listener.handle(&event(gone)).await.unwrap();
        listener.handle(&event(refused)).await.unwrap();
        // Event khác tên hay sai dạng: bỏ qua, không hỏi `privacy`.
        let other =
            Delivered::new(tenant.clone(), "privacy", "privacy.request_deadline", json!({}));
        listener.handle(&other).await.unwrap();
        let wrong = Delivered::new(
            tenant.clone(),
            "privacy",
            "privacy.request_link_requested",
            json!({"link_id": "x"}),
        );
        listener.handle(&wrong).await.unwrap();
        run_jobs(&app).await;

        let sent = mails_to(&mails, "guest@example.com");
        assert_eq!(sent.len(), 1, "{:?}", mails.sent());
        assert_eq!(sent[0].subject, "Your link to your personal data requests");
        assert!(
            sent[0].text.contains("https://app.example/rights?token=r1.secret-a"),
            "{}",
            sent[0].text
        );
        let sent = mails_to(&mails, "khach@example.com");
        assert_eq!(sent.len(), 1, "{:?}", mails.sent());
        assert_eq!(sent[0].subject, "Mã để gửi yêu cầu về dữ liệu cá nhân của bạn");
        assert!(sent[0].text.contains("r1.secret-b"), "{}", sent[0].text);
        assert_eq!(mails.sent().len(), 2, "nothing for `gone`: {:?}", mails.sent());
        // Mỗi lần hỏi đúng khách của event.
        let asked = fake.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 5, "{asked:?}");
        assert!(asked.iter().all(|id| *id == tenant.id()));
    })
    .await
    .unwrap();
}
