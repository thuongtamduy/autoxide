//! Hạn tuyệt đối của phiên đăng nhập (`AUTOXIDE_AUTH_SESSION_MAX_DAYS`, mặc định 30 ngày; khách siết bằng
//! `auth.session_max_days`): refresh không kéo dài phiên quá mốc tính từ lần đăng nhập mở phiên. Test dời mốc bắt đầu
//! phiên về quá khứ thay cho đồng hồ giả. Chạy trên cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_organizations::api::OrgDirectory;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::http::test_support::{PASSWORD, app_built, call, call_with};
use crate::registration_tests::OrgValues;
use crate::session::entity::RefreshTokenRow;

const HOME: [(&str, &str); 1] = [("autoxide-tenant", "default")];

async fn setup(test: &TestDatabase) -> (TestApp, TenantContext, Arc<OrgValues>) {
    let orgs = Arc::new(OrgValues::default());
    let provided: Arc<dyn OrgDirectory> = orgs.clone();
    let (app, services) =
        app_built(test, false, |builder| builder.provide::<dyn OrgDirectory>(provided)).await;
    (app, services.tenant, orgs)
}

async fn login(app: &TestApp) -> Value {
    let body = json!({"email": "ada@example.com", "password": PASSWORD});
    let (status, _, login) = call_with(app, "POST", "/login", &HOME, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{login}");
    login["data"].clone()
}

async fn refresh(app: &TestApp, tokens: &Value) -> (StatusCode, Value) {
    let body = json!({"refresh_token": tokens["refresh_token"]});
    let (status, _, answer) = call_with(app, "POST", "/refresh", &HOME, Some(body)).await;
    (status, answer)
}

async fn me(app: &TestApp, tokens: &Value) -> (StatusCode, Value) {
    let bearer = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
    let (status, _, answer) = call(app, "GET", "/me", Some(&bearer), None).await;
    (status, answer)
}

fn refresh_expiry(tokens: &Value) -> Timestamp {
    tokens["refresh_token_expires_at"].as_str().unwrap().parse().unwrap()
}

/// Dời lúc bắt đầu của phiên `session` (mọi dòng của họ) về `started`; `None`: như dòng tạo trước khi có cột.
async fn start_session_at(tenant: &TenantContext, session: &str, started: Option<Timestamp>) {
    let family: uuid::Uuid = session.parse().unwrap();
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<RefreshTokenRow>()
        .set(RefreshTokenRow::SESSION_STARTED_AT, started)
        .filter(RefreshTokenRow::FAMILY_ID.eq(family))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Claim `exp` (giây Unix) của access token trong `tokens`.
fn access_exp(tokens: &Value) -> i64 {
    use base64::Engine as _;
    let token = tokens["access_token"].as_str().unwrap();
    let payload = token.split('.').nth(1).unwrap();
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).unwrap();
    serde_json::from_slice::<Value>(&payload).unwrap()["exp"].as_i64().unwrap()
}

/// Đặt lúc bắt đầu và hạn của mọi dòng của phiên `session`.
async fn age_session(
    tenant: &TenantContext,
    session: &str,
    started: Timestamp,
    expires: Timestamp,
) {
    let family: uuid::Uuid = session.parse().unwrap();
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<RefreshTokenRow>()
        .set(RefreshTokenRow::SESSION_STARTED_AT, Some(started))
        .set(RefreshTokenRow::EXPIRES_AT, expires)
        .filter(RefreshTokenRow::FAMILY_ID.eq(family))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

fn days_ago(days: i64) -> Timestamp {
    Timestamp::now() - Duration::from_days(days)
}

#[tokio::test]
async fn refresh_truoc_tran_duoc_sau_tran_bi_tu_choi_va_ket_thuc_phien() {
    TestDatabase::run(async |test| {
        let (app, tenant, _) = setup(test).await;
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        // Phiên mới: token đầu không sống quá 30 ngày (mặc định).
        assert!(refresh_expiry(&tokens) <= Timestamp::now() + Duration::from_days(30));

        // Phiên đã mở 29 ngày: refresh được, nhưng token mới hết hạn ở mốc 30 ngày, không trượt thêm 30 ngày.
        let started = days_ago(29);
        start_session_at(&tenant, &session, Some(started)).await;
        let (status, renewed) = refresh(&app, &tokens).await;
        assert_eq!(status, StatusCode::OK, "{renewed}");
        let renewed = renewed["data"].clone();
        let deadline = started + Duration::from_days(30);
        assert!(refresh_expiry(&renewed) <= deadline, "{renewed}");
        assert!(
            refresh_expiry(&renewed) > Timestamp::now() + Duration::from_hours(23),
            "{renewed}"
        );
        assert_eq!(me(&app, &renewed).await.0, StatusCode::OK);

        // Quá mốc: từ chối bằng mã riêng và kết thúc phiên.
        start_session_at(&tenant, &session, Some(days_ago(30) - Duration::from_secs(1))).await;
        let (status, refused) = refresh(&app, &renewed).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_expired")),
            "{refused}"
        );
        let (status, ended) = me(&app, &renewed).await;
        assert_eq!(
            (status, ended["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_ended"))
        );
        let (status, again) = refresh(&app, &renewed).await;
        assert_eq!(
            (status, again["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.invalid_refresh_token")),
            "{again}"
        );
    })
    .await
    .unwrap();
}

/// Sát mốc: access token mới cũng hết hạn ở mốc của phiên (không sống thêm một vòng access token).
#[tokio::test]
async fn access_token_khong_song_qua_tran_cua_phien() {
    TestDatabase::run(async |test| {
        let (app, tenant, _) = setup(test).await;
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        let started = days_ago(30) + Duration::from_secs(120);
        start_session_at(&tenant, &session, Some(started)).await;
        let (status, renewed) = refresh(&app, &tokens).await;
        assert_eq!(status, StatusCode::OK, "{renewed}");
        let renewed = renewed["data"].clone();
        let expires_in = renewed["expires_in"].as_u64().unwrap();
        assert!(expires_in <= 120, "{renewed}");
        // Claim `exp` của chính JWT cũng dừng ở mốc.
        let exp = access_exp(&renewed);
        assert!(exp <= (started + Duration::from_days(30)).as_unix_seconds(), "{exp}");
        assert!(refresh_expiry(&renewed) <= started + Duration::from_days(30), "{renewed}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_siet_duoc_han_phien_nhung_khong_noi_duoc() {
    TestDatabase::run(async |test| {
        let (app, tenant, orgs) = setup(test).await;

        // Khách siết còn 1 ngày: token đầu và lượt refresh đều theo mốc 1 ngày.
        orgs.set(tenant.id(), "auth.session_max_days", json!(1));
        let tokens = login(&app).await;
        assert!(refresh_expiry(&tokens) <= Timestamp::now() + Duration::from_days(1), "{tokens}");
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        start_session_at(&tenant, &session, Some(days_ago(1) - Duration::from_secs(1))).await;
        let (status, refused) = refresh(&app, &tokens).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_expired")),
            "{refused}"
        );

        // Khách đặt dài hơn máy chủ (90 > 30): bị bỏ qua, phiên vẫn hết ở mốc 30 ngày.
        orgs.set(tenant.id(), "auth.session_max_days", json!(90));
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        start_session_at(&tenant, &session, Some(days_ago(31))).await;
        let (status, refused) = refresh(&app, &tokens).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_expired")),
            "{refused}"
        );
    })
    .await
    .unwrap();
}

/// Dòng cũ không có lúc bắt đầu phiên: tính từ lúc cấp chính dòng đó, và ghi mốc đó vào token mới.
#[tokio::test]
async fn dong_cu_khong_co_luc_bat_dau_tinh_tu_luc_cap() {
    TestDatabase::run(async |test| {
        let (app, tenant, _) = setup(test).await;
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        let family: uuid::Uuid = session.parse().unwrap();
        start_session_at(&tenant, &session, None).await;
        let issued = tenant
            .db()
            .read_latest()
            .find::<RefreshTokenRow>()
            .filter(RefreshTokenRow::FAMILY_ID.eq(family))
            .one()
            .await
            .unwrap()
            .unwrap();
        let (status, renewed) = refresh(&app, &tokens).await;
        assert_eq!(status, StatusCode::OK, "{renewed}");
        let live = tenant
            .db()
            .read_latest()
            .find::<RefreshTokenRow>()
            .filter(RefreshTokenRow::FAMILY_ID.eq(family))
            .filter(RefreshTokenRow::USED_AT.is_null())
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(live.session_started_at, Some(issued.created_at));

        // Dòng cũ cấp đã quá 30 ngày (còn hạn theo cột `expires_at`): bị từ chối.
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        let family: uuid::Uuid = session.parse().unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::SESSION_STARTED_AT, None::<Timestamp>)
            .set(RefreshTokenRow::CREATED_AT, days_ago(31))
            .filter(RefreshTokenRow::FAMILY_ID.eq(family))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let (status, refused) = refresh(&app, &tokens).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_expired")),
            "{refused}"
        );
    })
    .await
    .unwrap();
}

/// Hết mốc tự nhiên: token cuối của phiên đã hết hạn đúng ở mốc. Refresh sau đó vẫn nhận mã riêng và phiên kết thúc;
/// access token của phiên không còn dùng được dù chưa tới `exp`.
#[tokio::test]
async fn het_moc_tu_nhien_bao_session_expired_va_access_token_dung_theo() {
    TestDatabase::run(async |test| {
        let (app, tenant, _) = setup(test).await;
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        age_session(&tenant, &session, days_ago(31), days_ago(1)).await;
        // Token cuối đã hết hạn: access token cấp kèm cũng không được coi là của phiên còn sống.
        let (status, ended) = me(&app, &tokens).await;
        assert_eq!(
            (status, ended["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_ended")),
            "{ended}"
        );
        let (status, refused) = refresh(&app, &tokens).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_expired")),
            "{refused}"
        );
        let family: uuid::Uuid = session.parse().unwrap();
        let rows = tenant
            .db()
            .read_latest()
            .find::<RefreshTokenRow>()
            .filter(RefreshTokenRow::FAMILY_ID.eq(family))
            .all()
            .await
            .unwrap();
        assert!(rows.iter().all(|row| row.revoked_at.is_some()), "{rows:?}");
        // Audit biết vì sao phiên kết thúc.
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let names = tenant
            .db()
            .read_latest()
            .sql("SELECT name FROM auth_events WHERE tenant_id = :tenant ORDER BY id")
            .all::<(String,)>()
            .await
            .unwrap();
        assert!(names.iter().any(|(name,)| name == "auth.session_expired"), "{names:?}");
    })
    .await
    .unwrap();
}

async fn reauth(app: &TestApp, tokens: &Value) -> (StatusCode, Value) {
    let bearer = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
    let body = json!({"method": "password", "password": PASSWORD});
    let (status, _, answer) = call(app, "POST", "/me/reauth", Some(&bearer), Some(body)).await;
    (status, answer)
}

/// Xác nhận lại không kéo dài phiên: sát mốc thì access token mới dừng ở mốc; khách siết hạn khi phiên đã quá mốc mới
/// thì xác nhận lại kết thúc phiên.
#[tokio::test]
async fn xac_nhan_lai_khong_keo_dai_phien() {
    TestDatabase::run(async |test| {
        let (app, tenant, orgs) = setup(test).await;
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        let started = days_ago(30) + Duration::from_secs(120);
        age_session(&tenant, &session, started, started + Duration::from_days(30)).await;
        let (status, confirmed) = reauth(&app, &tokens).await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        let exp = access_exp(&confirmed["data"]);
        assert!(exp <= (started + Duration::from_days(30)).as_unix_seconds(), "{confirmed}");

        // Phiên mở 2 ngày (token còn hạn 28 ngày), rồi khách siết còn 1 ngày: phiên dừng ngay ở request kế (kể cả xác
        // nhận lại); lần refresh kế kết thúc hẳn họ (`auth.session_expired`).
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        start_session_at(&tenant, &session, Some(days_ago(2))).await;
        orgs.set(tenant.id(), "auth.session_max_days", json!(1));
        let (status, refused) = reauth(&app, &tokens).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_ended")),
            "{refused}"
        );
        let (status, ended) = me(&app, &tokens).await;
        assert_eq!(
            (status, ended["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_ended"))
        );
        let (status, expired) = refresh(&app, &tokens).await;
        assert_eq!(
            (status, expired["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_expired")),
            "{expired}"
        );
    })
    .await
    .unwrap();
}

/// Dời mọi phiên của người dùng `user` ở khách `tenant` quá mốc: bắt đầu 31 ngày trước, token cuối hết hạn hôm qua.
async fn expire_sessions_of(tenant: &TenantContext, user: uuid::Uuid) {
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction
        .update::<RefreshTokenRow>()
        .set(RefreshTokenRow::SESSION_STARTED_AT, Some(days_ago(31)))
        .set(RefreshTokenRow::EXPIRES_AT, days_ago(1))
        .filter(RefreshTokenRow::USER_ID.eq(user))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Phiên "xem như" dựa trên phiên đăng nhập của người xem: phiên đó quá mốc thì phiên xem cũng dừng, dù chính nó
/// (30 phút) chưa hết hạn.
#[tokio::test]
async fn xem_nhu_dung_o_moc_phien_cua_nguoi_xem() {
    TestDatabase::run(async |test| {
        let (app, services) = crate::http::test_support::app(test).await;
        let tenant = &services.tenant;
        let root = crate::api::NewAccount {
            email: "root@example.com".to_owned(),
            name: "Root".to_owned(),
            password: Some(PASSWORD.to_owned()),
            admin: true,
        };
        let root =
            crate::api::Accounts::create(services.users.as_ref(), tenant, root).await.unwrap();
        let admin = crate::http::test_support::bearer(&app, "root@example.com", PASSWORD).await;
        let ada = services.users.find_by_email(tenant, "ada@example.com").await.unwrap().unwrap();
        let body = json!({"target_user_id": ada.id});
        let (status, _, opened) = call(&app, "POST", "/view-as", Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        let view = format!("Bearer {}", opened["data"]["token"].as_str().unwrap());
        let (status, _, seen) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::OK, "{seen}");

        expire_sessions_of(tenant, root.id).await;
        let (status, _, ended) = call(&app, "GET", "/me", Some(&view), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{ended}");
    })
    .await
    .unwrap();
}

/// Như trên, với nhân sự nền tảng xem như một người của khách khác bằng lần cấp hỗ trợ: mốc là của phiên đăng nhập
/// ở khách nền tảng.
#[tokio::test]
async fn xem_nhu_bang_lan_cap_ho_tro_dung_o_moc_phien_cua_nguoi_xem() {
    use crate::support_tests::{call as support_call, set_mode, setup_in};
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        set_mode(&setup, "standing").await;
        let role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "support_view".to_owned(),
            description: String::new(),
            permissions: vec!["auth.view_as".to_owned(), "auth.users.read".to_owned()],
            grants: Vec::new(),
        };
        let actor = autoxide_kernel::event::Actor::system();
        let role_id = services.roles.create(&services.tenant, actor, role).await.unwrap().id;
        let clerk = crate::user::NewUser {
            email: "clerk@shop.example".to_owned(),
            name: "Clerk".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let actor = autoxide_kernel::event::Actor::system();
        let clerk = services.users.create(&setup.shop, actor, clerk).await.unwrap().id;
        let grant = json!({
            "tenant_id": setup.shop.id().as_uuid(),
            "staff_user_id": setup.agent_id,
            "role_id": role_id,
            "basis": "support",
            "reason": "Customer asked for help with their accounts",
            "hours": 2,
        });
        let admin = setup.platform_admin.clone();
        let (status, granted) =
            support_call(&setup, "POST", "/support-grants", &admin, None, Some(grant)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let body = json!({"target_user_id": clerk});
        let agent = setup.agent.clone();
        let (status, opened) =
            support_call(&setup, "POST", "/view-as", &agent, Some("shop"), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{opened}");
        let view = opened["data"]["token"].as_str().unwrap().to_owned();
        let (status, seen) = support_call(&setup, "GET", "/me", &view, None, None).await;
        assert_eq!(status, StatusCode::OK, "{seen}");

        expire_sessions_of(&services.tenant, setup.agent_id).await;
        let (status, ended) = support_call(&setup, "GET", "/me", &view, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{ended}");
    })
    .await
    .unwrap();
}

/// Hai lượt refresh đồng thời cùng một token sát mốc: đúng một lượt thắng, token nó nhận và mọi dòng còn sống của phiên
/// không quá mốc. Quá mốc thì cả hai bị từ chối và không còn dòng sống.
#[tokio::test]
async fn refresh_dong_thoi_sat_moc_khong_cap_qua_moc() {
    TestDatabase::run(async |test| {
        let (app, tenant, _) = setup(test).await;
        let live_rows = async |family: uuid::Uuid| {
            tenant
                .db()
                .read_latest()
                .find::<RefreshTokenRow>()
                .filter(RefreshTokenRow::FAMILY_ID.eq(family))
                .filter(RefreshTokenRow::USED_AT.is_null())
                .filter(RefreshTokenRow::REVOKED_AT.is_null())
                .all()
                .await
                .unwrap()
        };

        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        let family: uuid::Uuid = session.parse().unwrap();
        let started = days_ago(30) + Duration::from_secs(120);
        start_session_at(&tenant, &session, Some(started)).await;
        let deadline = started + Duration::from_days(30);
        let (first, second) = tokio::join!(refresh(&app, &tokens), refresh(&app, &tokens));
        let won: Vec<&Value> = [&first, &second]
            .into_iter()
            .filter(|(status, _)| *status == StatusCode::OK)
            .map(|(_, answer)| answer)
            .collect();
        assert!(won.len() <= 1, "{first:?} {second:?}");
        for answer in won {
            assert!(refresh_expiry(&answer["data"]) <= deadline, "{answer}");
        }
        let rows = live_rows(family).await;
        assert!(rows.iter().all(|row| row.expires_at <= deadline), "{rows:?}");

        // Quá mốc: cả hai lượt đồng thời bị từ chối, phiên không còn dòng sống.
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        let family: uuid::Uuid = session.parse().unwrap();
        start_session_at(&tenant, &session, Some(days_ago(31))).await;
        let (first, second) = tokio::join!(refresh(&app, &tokens), refresh(&app, &tokens));
        assert_eq!(first.0, StatusCode::UNAUTHORIZED, "{first:?}");
        assert_eq!(second.0, StatusCode::UNAUTHORIZED, "{second:?}");
        assert!(live_rows(family).await.is_empty());
    })
    .await
    .unwrap();
}

/// Khách siết hạn giữa chừng: "phiên còn sống" mỗi request xét hạn HIỆN TẠI, nên access token cấp trước (và mọi thứ dựa
/// trên phiên) dừng ngay ở request kế, không chờ token hết hạn đã lưu — cả hạn tuyệt đối lẫn hạn không hoạt động.
#[tokio::test]
async fn khach_siet_han_giua_chung_co_hieu_luc_ngay() {
    TestDatabase::run(async |test| {
        let (app, tenant, orgs) = setup(test).await;
        let ended = |answer: (StatusCode, Value)| {
            assert_eq!(
                (answer.0, answer.1["code"].as_str()),
                (StatusCode::UNAUTHORIZED, Some("auth.session_ended")),
                "{}",
                answer.1
            );
        };

        // Hạn tuyệt đối: phiên mở 2 ngày trước, khách siết còn 1 ngày.
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        start_session_at(&tenant, &session, Some(days_ago(2))).await;
        assert_eq!(me(&app, &tokens).await.0, StatusCode::OK, "30 ngày của máy chủ: còn sống");
        orgs.set(tenant.id(), "auth.session_max_days", json!(1));
        ended(me(&app, &tokens).await);
        orgs.set(tenant.id(), "auth.session_max_days", json!(30));

        // Hạn không hoạt động: token cuối tạo 10 phút trước, khách siết còn 5 phút.
        let tokens = login(&app).await;
        let session: uuid::Uuid = tokens["session_id"].as_str().unwrap().parse().unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<RefreshTokenRow>()
            .set(RefreshTokenRow::CREATED_AT, Timestamp::now() - Duration::from_mins(10))
            .filter(RefreshTokenRow::FAMILY_ID.eq(session))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(me(&app, &tokens).await.0, StatusCode::OK);
        orgs.set(tenant.id(), "auth.session_idle_minutes", json!(5));
        ended(me(&app, &tokens).await);
    })
    .await
    .unwrap();
}
