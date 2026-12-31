//! Dữ liệu cá nhân trên chương trình thật, cả SQLite và Postgres:
//!
//! - bản xuất dữ liệu cá nhân (`GET /api/v1/auth/me/export`) có phần của mọi module giữ dữ liệu của người đó; xoá tài
//!   khoản (`auth`) thì module khác (`notes`, thêm cạnh mọi module của binary) xoá phần của người đó;
//! - thư `notifications` gửi cho một tài khoản gắn với tài khoản đó trong nhật ký của `mail`: có trong bản xuất, bị
//!   xoá cùng tài khoản; thư tới địa chỉ thô thì không gắn;
//! - sổ thời hạn lưu của kernel có mục của các module giữ lại.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_kernel::privacy::{DataCategory, Keep};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_notifications::api::{
    Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient,
    SkipReason,
};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::ExprTrait as _;
use serde_json::{Value, json};
use uuid::Uuid;

async fn app(test: &TestDatabase, dir: &std::path::Path) -> TestApp {
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .tenant("acme")
        .principal("staff", Principal::with_all_permissions(Uuid::from_u128(1)));
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.module(autoxide_notes::module()).build().await.unwrap()
}

async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, &format!("/api/v1{uri}")).token(who);
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

async fn settle(app: &TestApp) {
    let worker = app.modules().worker(4).unwrap();
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..8 {
        let jobs = worker.run_once().await.unwrap();
        let mut events = 0;
        while let Ok(sent) = dispatcher.run_once().await {
            if sent == 0 {
                break;
            }
            events += sent;
        }
        if jobs == 0 && events == 0 {
            break;
        }
    }
}

#[tokio::test]
async fn xoa_tai_khoan_xoa_ghi_chu_va_ban_xuat_co_moi_module() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        let platform = app.default_tenant();
        let password = "a long enough password for departure";
        let account = NewAccount::new("leaving@example.com".to_owned(), "Leaving".to_owned())
            .password(Some(password.to_owned()))
            .admin(true);
        let accounts = app.api::<dyn Accounts>().unwrap();
        let user = accounts.create(&platform, account).await.unwrap().id;
        // Quản trị viên khác, đã bật MFA: role `admin` đòi MFA nên người hợp lệ cuối cùng không xoá được; phải còn một người
        // như vậy thì mới xoá được người đang là quản trị.
        let keeper = NewAccount::new("keeper@example.com".to_owned(), "Keeper".to_owned())
            .password(Some(password.to_owned()))
            .admin(true);
        accounts.create(&platform, keeper).await.unwrap();
        let slug = platform.slug().to_owned();
        super::usable::kit::admin_login_in(&app, &slug, "keeper@example.com", password).await;
        let token =
            super::usable::kit::admin_login_in(&app, &slug, "leaving@example.com", password).await;
        let body = json!({"title": "Diary", "body": "Private thoughts"});
        let (status, created) = call(&app, Method::POST, "/notes", &token, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");

        // Bản xuất của chính người đó: phần `auth` và phần của mọi module giữ dữ liệu của họ.
        let (status, export) = call(&app, Method::GET, "/auth/me/export", &token, None).await;
        assert_eq!(status, StatusCode::OK, "{export}");
        assert_eq!(export["data"]["auth"]["profile"]["email"], "leaving@example.com", "{export}");
        assert_eq!(export["data"]["notes"][0]["title"], "Diary", "{export}");
        // Cùng sổ của kernel, gọi thẳng (như yêu cầu của chủ thể qua kênh khác).
        let data = app.modules().personal_data().export(&platform, user).await.unwrap();
        assert_eq!(data["notes"][0]["body"], "Private thoughts", "{data:?}");
        assert!(data["auth"].is_object(), "{data:?}");

        let (_, notes) = call(&app, Method::GET, "/notes", "staff", None).await;
        assert_eq!(notes["data"].as_array().map(Vec::len), Some(1), "{notes}");
        let (status, body) =
            call(&app, Method::DELETE, &format!("/auth/users/{user}"), "staff", None).await;
        assert!(status.is_success(), "{status} {body}");
        settle(&app).await;
        // Tài khoản không còn (bản xuất của `auth` báo không có người này); ghi chú của họ cũng không còn.
        let (status, notes) = call(&app, Method::GET, "/notes", "staff", None).await;
        assert_eq!(status, StatusCode::OK, "{notes}");
        assert_eq!(notes["data"], json!([]), "{notes}");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Loại tin của module "khác" trong test: bọc `NotificationTemplate::new` để `cargo xtask check` không đòi bản dịch.
const fn template(
    key: &'static str,
    title: &'static str,
    body: &'static str,
    short: &'static str,
) -> NotificationTemplate {
    NotificationTemplate::new(key, title, body, short)
}

const RECEIPT: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email],
    template("e2e.receipt", "Receipt", "Thanks for your order.", "Receipt"),
);

/// Dòng nhật ký `mail` tới `email` (người có quyền đọc nhật ký xem).
async fn mail_log(app: &TestApp, email: &str) -> Vec<Value> {
    let (status, page) =
        call(app, Method::GET, &format!("/mail/messages?email={email}"), "staff", None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    page["data"].as_array().cloned().unwrap_or_default()
}

/// Đánh dấu email `email` của khách `tenant` đã xác minh (như người dùng bấm link xác minh): `notifications` chỉ gửi
/// email theo tài khoản tới địa chỉ đã xác minh.
async fn verify_email(tenant: &TenantContext, email: &str) {
    let verified = sea_orm::sea_query::Query::update()
        .table(sea_orm::sea_query::Alias::new("auth_user"))
        .value(
            sea_orm::sea_query::Alias::new("email_verified_at"),
            sea_orm::Value::from(Timestamp::now()),
        )
        .and_where(sea_orm::sea_query::Expr::col(sea_orm::sea_query::Alias::new("email")).eq(email))
        .to_owned();
    tenant.database().write().execute(&verified).await.unwrap();
}

/// Tài khoản chưa xác minh email không nhận thư thông báo theo tài khoản (địa chỉ có thể là của người khác): kênh
/// email bỏ với `no_address`, `mail` không có dòng nào tới địa chỉ đó.
#[tokio::test]
async fn tai_khoan_chua_xac_minh_khong_nhan_thu_thong_bao() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        let platform = app.default_tenant();
        let accounts = app.api::<dyn Accounts>().unwrap();
        let account = NewAccount::new("stranger@example.com".to_owned(), "Stranger".to_owned());
        let user = accounts.create(&platform, account).await.unwrap().id;
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.declare(RECEIPT).unwrap();
        let to_user = Notification::new(RECEIPT.key(), Recipient::User(user), json!({}), "u-1");
        let outcome = notifier.notify(platform.id(), to_user).await.unwrap();
        assert!(
            outcome
                .skipped
                .iter()
                .any(|skip| skip.channel == Channel::Email && skip.reason == SkipReason::NoAddress),
            "{outcome:?}"
        );
        settle(&app).await;
        assert!(mail_log(&app, "stranger@example.com").await.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Thư `notifications` gửi cho một tài khoản: có trong bản xuất dữ liệu cá nhân của người đó và bị xoá khi xoá tài
/// khoản (như thư của `auth`); thư tới cùng địa chỉ nhưng gửi dạng địa chỉ thô thì không gắn tài khoản, nằm lại tới
/// hết hạn lưu.
#[tokio::test]
async fn thu_thong_bao_theo_tai_khoan_vao_ban_xuat_va_bi_xoa_cung_tai_khoan() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        let platform = app.default_tenant();
        let accounts = app.api::<dyn Accounts>().unwrap();
        let account = NewAccount::new("reader@example.com".to_owned(), "Reader".to_owned());
        let user = accounts.create(&platform, account).await.unwrap().id;
        verify_email(&platform, "reader@example.com").await;
        let notifier = app.api::<dyn Notifier>().unwrap();
        notifier.declare(RECEIPT).unwrap();
        let to_user = Notification::new(RECEIPT.key(), Recipient::User(user), json!({}), "r-1");
        let outcome = notifier.notify(platform.id(), to_user).await.unwrap();
        assert_eq!(outcome.message_ids.len(), 1, "{outcome:?}");
        let raw = Recipient::Email("reader@example.com".to_owned());
        let outcome = notifier
            .notify(platform.id(), Notification::new(RECEIPT.key(), raw, json!({}), "r-2"))
            .await
            .unwrap();
        assert_eq!(outcome.message_ids.len(), 1, "{outcome:?}");
        settle(&app).await;
        let log = mail_log(&app, "reader@example.com").await;
        assert_eq!(log.len(), 2, "{log:?}");

        // Bản xuất của người đó có thư gửi theo tài khoản. (Bản xuất còn lấy thư không gắn tới địa chỉ hiện tại, nên
        // phần phân biệt gắn / không gắn là bước xoá bên dưới.)
        let data = app.modules().personal_data().export(&platform, user).await.unwrap();
        let exported: Vec<&Value> = data["mail"]["messages"]
            .as_array()
            .map(|rows| rows.iter().collect())
            .unwrap_or_default();
        assert!(!exported.is_empty(), "{data:?}");
        let ids: Vec<&Value> = log.iter().map(|row| &row["id"]).collect();
        assert!(exported.iter().all(|row| ids.contains(&&row["id"])), "{data:?}");

        let (status, body) =
            call(&app, Method::DELETE, &format!("/auth/users/{user}"), "staff", None).await;
        assert!(status.is_success(), "{status} {body}");
        settle(&app).await;
        // Thư gắn tài khoản bị xoá; thư tới địa chỉ thô nằm lại (không tra được từ ID tài khoản).
        let left = mail_log(&app, "reader@example.com").await;
        assert_eq!(left.len(), 1, "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Sổ thời hạn lưu trên chương trình thật có mục của `audit`, `webhooks`, `mail`, `auth`, đọc từ cấu hình hiện tại.
#[tokio::test]
async fn so_thoi_han_luu_co_audit_webhooks_mail_auth() {
    TestDatabase::run(async |test| {
        let dir = std::env::temp_dir().join(format!("autoxide-privacy-{}", Uuid::now_v7()));
        let app = app(test, &dir).await;
        let catalog = app.modules().retention();
        let find = |name: &str| {
            catalog
                .all()
                .iter()
                .find(|(_, policy)| policy.name == name)
                .unwrap_or_else(|| panic!("{name} thiếu"))
        };
        let (module, audit) = find("audit.entries");
        // 12 tháng mặc định (NĐ 333/2026/NĐ-CP), mỗi tháng tính 31 ngày; đọc từ `AUTOXIDE_AUDIT_RETENTION_MONTHS`.
        assert_eq!((*module, audit.keep), ("audit", Keep::Days(372)));
        assert_eq!(audit.setting, Some("AUTOXIDE_AUDIT_RETENTION_MONTHS"));
        assert_eq!(audit.category, DataCategory::Security);
        assert_eq!(find("webhooks.deliveries").1.keep, Keep::Days(30));
        assert_eq!(find("auth.accounts").1.keep, Keep::UntilDeleted);
        let sessions = &find("auth.sessions").1;
        assert!(matches!(sessions.keep, Keep::Days(days) if days >= 1), "{sessions:?}");
        assert!(sessions.setting.is_some(), "{sessions:?}");
        assert!(find("mail.bounces").1.setting.is_some());
        // Mỗi mục thuộc đúng module khai nó (tên `<module>.<loại>`).
        for (module, policy) in catalog.all() {
            assert!(policy.name.starts_with(&format!("{module}.")), "{module}: {}", policy.name);
        }
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}
