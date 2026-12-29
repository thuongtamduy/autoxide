//! Ai đã xoá tài khoản và không còn tài khoản ở khách nào, hỏi trên bản cài nhiều khách (`auth` + `privacy` thật): tiến trình chạy nhầm chế độ
//! một khách, database khôi phục từ bản cũ. Người còn tài khoản không bao giờ bị dọn; người đã xoá thì được dọn. Cả SQLite và Postgres.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::privacy::{
    ConsentChannel, Subject as Person, SubjectConsent, SubjectConsents,
};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Duration};
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_privacy::api::Subjects;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use serde_json::{Value, json};
use uuid::Uuid;

const PASSWORD: &str = "correct horse battery staple";

fn base(test: &TestDatabase) -> TestAppBuilder<'_> {
    let dir = std::env::temp_dir().join(format!("autoxide-installation-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
}
fn real(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    builder
        .module(autoxide_mail::module())
        .module(autoxide_auth::module())
        .module(autoxide_privacy::module())
}
fn all() -> Principal {
    Principal::with_all_permissions(Uuid::from_u128(0xd90))
}

async fn fresh(app: &TestApp, slug: &str) -> TenantContext {
    let id = app.tenant(slug).await.unwrap().id();
    app.registry().invalidate(id);
    app.tenant(slug).await.unwrap()
}
async fn call(
    app: &TestApp,
    method: Method,
    path: &str,
    token: &str,
    tenant: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app
        .request(method, &format!("/api/v1{path}"))
        .header("autoxide-tenant", tenant)
        .token(token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    (status, if response.body().is_empty() { Value::Null } else { response.json() })
}
async fn person(app: &TestApp, tenant: &TenantContext, name: &str) -> Uuid {
    let account = NewAccount::new(format!("{name}@people.example"), name.to_owned())
        .password(Some(PASSWORD.to_owned()));
    app.api::<dyn Accounts>().unwrap().create(tenant, account).await.unwrap().id
}
async fn drain(app: &TestApp) {
    for _ in 0..200 {
        if app.run_jobs().await.unwrap() == 0 && app.deliver_events().await.unwrap() == 0 {
            return;
        }
    }
}
async fn days(app: &TestApp, days: i64) {
    for _ in 0..days * 4 {
        app.clock().advance(Duration::from_hours(6));
        drain(app).await;
    }
}
async fn purpose(app: &TestApp, tenant: &str) {
    let body = json!({"key": "offers", "name": "Offers", "notice": "We send offers.", "data_kinds": ["email"]});
    let (status, body) =
        call(app, Method::POST, "/privacy/purposes", "dpo", tenant, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}
fn ask(user: Uuid) -> Value {
    json!({"user_id": user, "kind": "access", "channel": "paper", "details": "By letter."})
}
/// Đồng ý kèm giấy tờ, ngày sinh (qua module khác), rồi yêu cầu qua nhân sự.
async fn fill(app: &TestApp, tenant: &TenantContext, user: Uuid) {
    let who = Person::User(user);
    app.api::<dyn Subjects>()
        .unwrap()
        .record_birth_date(tenant, &who, Date::new(1990, 2, 3).unwrap())
        .await
        .unwrap();
    let grant = SubjectConsent::grant("offers", 1, ConsentChannel::Paper).evidence("form 12");
    app.api::<dyn SubjectConsents>()
        .unwrap()
        .record_subject_consent(tenant, &who, grant)
        .await
        .unwrap();
    let (status, body) =
        call(app, Method::POST, "/privacy/requests", "dpo", tenant.slug(), Some(ask(user))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}
async fn n(db: &Database, table: &str, column: &str, user: Uuid, extra: &str) -> i64 {
    let select = Query::select()
        .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new(column)).eq(user))
        .and_where(Expr::cust(extra.to_owned()))
        .to_owned();
    db.write().query_one(&select).await.unwrap().unwrap().try_get("", "n").unwrap()
}
/// (trạng thái, yêu cầu còn chữ, dòng chủ thể, giấy tờ không hạn)
async fn kept(tenant: &TenantContext, user: Uuid) -> [i64; 4] {
    let db = tenant.database();
    [
        n(db, "privacy_consent_state", "user_id", user, "1=1").await,
        n(db, "privacy_request", "user_id", user, "details <> ''").await,
        n(db, "privacy_subject", "subject_id", user, "1=1").await,
        n(db, "privacy_consent", "user_id", user, "evidence IS NOT NULL AND proof_until IS NULL")
            .await,
    ]
}
const FULL: [i64; 4] = [1, 1, 1, 1];
const GONE: [i64; 4] = [0; 4];
/// Tài khoản bị xoá, có dấu, mà không event nào tới ai: phần còn lại là việc của lượt quét.
async fn deleted(tenant: &TenantContext, user: Uuid) {
    vanish(tenant, user).await;
    super::privacy_deletion::deleted_account(tenant, user).await;
}
/// Dòng tài khoản biến mất, không có dấu nào của một lần xoá: như database khôi phục từ bản cũ.
async fn vanish(tenant: &TenantContext, user: Uuid) {
    let delete = Query::delete()
        .from_table(Alias::new("auth_user"))
        .and_where(Expr::col(Alias::new("id")).eq(user))
        .to_owned();
    assert_eq!(tenant.database().write().execute(&delete).await.unwrap().rows_affected(), 1);
}
/// Bản cài nhiều khách mà tiến trình chạy ở chế độ một khách (quên `AUTOXIDE_TENANCY_MODE=multi`).
#[tokio::test]
async fn che_do_mot_khach_tren_ban_cai_nhieu_khach() {
    TestDatabase::run(async |test| {
        let key = "a-configured-secret-that-is-long-enough-0123";
        let app = real(
            base(test)
                .setting("AUTOXIDE_SECRET_KEY", key)
                .tenant("far")
                .principal("dpo", all()),
        )
        .build()
        .await
        .unwrap();
        let far = fresh(&app, "far").await;
        let t = app.default_tenant();
        purpose(&app, t.slug()).await;
        let who = person(&app, &far, "who").await;
        fill(&app, &t, who).await;
        days(&app, 2).await;
        assert_eq!(kept(&t, who).await, FULL, "nhiều khách");
        let single = real(base(test).setting("AUTOXIDE_SECRET_KEY", key).principal("dpo", all()))
            .build()
            .await
            .unwrap();
        let presence = single.api::<dyn AccountPresence>().unwrap();
        assert!(presence.gone(&single.default_tenant(), &[who]).await.unwrap().is_empty());
        days(&single, 2).await;
        assert_eq!(n(far.database(), "auth_user", "id", who, "1=1").await, 1);
        assert_eq!(kept(&t, who).await, FULL, "người còn tài khoản ở khách khác bị dọn");
    })
    .await
    .unwrap();
}

/// Database chính khôi phục từ bản sao lưu cũ hơn: tài khoản tạo sau bản đó không còn, không ai xoá nó. Dữ liệu của họ giữ
/// nguyên; người thật sự đã xoá tài khoản thì được dọn.
#[tokio::test]
async fn khoi_phuc_ban_cu_khong_phai_la_xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let app =
            real(base(test).tenant("shop").principal_in("shop", "dpo", all())).build().await.unwrap();
        let (home, shop) = (app.default_tenant(), fresh(&app, "shop").await);
        purpose(&app, "shop").await;
        let mut people = Vec::new();
        for name in ["lost", "left", "local"] {
            let at = if name == "local" { &shop } else { &home };
            let id = person(&app, at, name).await;
            fill(&app, &shop, id).await;
            people.push(id);
        }
        drain(&app).await;
        vanish(&home, people[0]).await;
        deleted(&home, people[1]).await;
        vanish(&shop, people[2]).await;
        days(&app, 3).await;
        assert_eq!(kept(&shop, people[0]).await, FULL, "tài khoản không còn, không ai xoá");
        assert_eq!(kept(&shop, people[1]).await, GONE, "đã xoá tài khoản");
        assert_eq!(kept(&shop, people[2]).await, FULL, "tài khoản của chính khách này");
    })
    .await
    .unwrap();
}
