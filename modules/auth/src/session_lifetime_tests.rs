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

/// Hết mốc tự nhiên: token cuối của phiên đã hết hạn đúng ở mốc. Refresh sau đó vẫn nhận mã riêng và phiên kết thúc; access
/// token của phiên không còn dùng được dù chưa tới `exp`.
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

        // Phiên mở 2 ngày (token còn hạn 28 ngày), rồi khách siết còn 1 ngày.
        let tokens = login(&app).await;
        let session = tokens["session_id"].as_str().unwrap().to_owned();
        start_session_at(&tenant, &session, Some(days_ago(2))).await;
        orgs.set(tenant.id(), "auth.session_max_days", json!(1));
        let (status, refused) = reauth(&app, &tokens).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_expired")),
            "{refused}"
        );
        let (status, ended) = me(&app, &tokens).await;
        assert_eq!(
            (status, ended["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.session_ended"))
        );
    })
    .await
    .unwrap();
}
