//! Refresh token OAuth đã xoay vòng bị gửi lại: grant bị thu hồi, ghi `auth.oauth_refresh_token_reused`, người đã
//! duyệt client nhận đúng một thư (không lộ token); client chỉ nhận `invalid_grant` chung. Cả SQLite và Postgres.

use super::*;
use crate::testing::Services;

const SUBJECT: &str = "An app's access to your account was revoked for safety";

/// Giao hết event đang chờ (và job do chúng sinh ra).
pub(super) async fn settle(app: &TestApp) {
    let worker = app.modules().worker(2).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..10 {
        let events = dispatcher.run_once().await.unwrap();
        if worker.run_once().await.unwrap() + events == 0 {
            break;
        }
    }
}

/// Số event `auth.oauth_refresh_token_reused` đã ghi trong khách mặc định.
async fn reuse_events(services: &Services) -> usize {
    reuse_payloads(&services.tenant).await.len()
}

/// Payload của các event `auth.oauth_refresh_token_reused` đã ghi trong khách `tenant`.
pub(super) async fn reuse_payloads(tenant: &TenantContext) -> Vec<Value> {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let rows: Vec<(String,)> = tenant
        .db()
        .read_latest()
        .sql(
            "SELECT payload FROM auth_events WHERE tenant_id = :tenant \
             AND name = 'auth.oauth_refresh_token_reused'",
        )
        .all()
        .await
        .unwrap();
    rows.into_iter().map(|(payload,)| serde_json::from_str(&payload).unwrap()).collect()
}

/// Thư tới boss, sau khi bỏ mọi thư cũ.
pub(super) fn take(services: &Services) -> Vec<autoxide_kernel::unstable::mail::Mail> {
    let mails = services.mails.to("boss@example.com");
    services.mails.clear();
    mails
}

/// Duyệt một client mới và đổi mã: trả `client_id` và câu trả lời token.
pub(super) async fn connected(app: &TestApp, session: &str) -> (String, Value) {
    let (client_id, code) = approved_code(app, session, &["notes.write"]).await;
    let (status, tokens) = exchange(app, &client_id, &code, pkce_verifier()).await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    (client_id, tokens)
}

pub(super) fn refreshing<'a>(refresh: &'a str, client_id: &'a str) -> [(&'a str, &'a str); 3] {
    [("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", client_id)]
}

#[tokio::test]
async fn refresh_token_da_xoay_vong_gui_lai_thu_hoi_grant_va_mot_thu() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let (client_id, tokens) = connected(&app, &session).await;
        let first = tokens["refresh_token"].as_str().unwrap().to_owned();
        let (status, renewed) = form(&app, "/oauth/token", &refreshing(&first, &client_id)).await;
        assert_eq!(status, StatusCode::OK, "{renewed}");
        let access = renewed["access_token"].as_str().unwrap().to_owned();
        let newest = renewed["refresh_token"].as_str().unwrap().to_owned();
        settle(&app).await;
        services.mails.clear();

        // Kẻ cầm token cũ gửi lại: lỗi chuẩn, y như token lạ — không lộ là token đã dùng.
        let (status, refused) = form(&app, "/oauth/token", &refreshing(&first, &client_id)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        let unknown = format!("{first}x");
        let (_, stranger) = form(&app, "/oauth/token", &refreshing(&unknown, &client_id)).await;
        assert_eq!(refused, stranger);
        assert_eq!(refused["error"], "invalid_grant");
        // Cả chuỗi grant bị thu hồi: access token và refresh token mới nhất cũng chết.
        assert_eq!(stored(&services.tenant).await, (0, 1));
        assert_eq!(mcp_status(&app, &access).await, StatusCode::UNAUTHORIZED);
        let (status, _) = form(&app, "/oauth/token", &refreshing(&newest, &client_id)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reuse_events(&services).await, 1);

        settle(&app).await;
        let mails = take(&services);
        assert_eq!(mails.len(), 1, "{:#?}", mails.iter().map(|m| &m.subject).collect::<Vec<_>>());
        let mail = &mails[0];
        assert_eq!(mail.subject, SUBJECT);
        assert!(mail.text.contains("\"Test client\""), "{}", mail.text);
        // Client đăng ký động: không có địa chỉ web.
        assert!(mail.text.contains("identifies itself with: -."), "{}", mail.text);
        assert!(mail.text.contains("If it was NOT you"), "{}", mail.text);
        assert!(mail.dedupe_key.is_some());
        for secret in [&first, &newest, &access] {
            assert!(!mail.text.contains(secret.as_str()), "không lộ token");
            assert!(!mail.subject.contains(secret.as_str()));
        }

        // Gửi lại lần nữa: grant đã thu hồi, token đã xoá — không event mới, không thư mới.
        let (status, _) = form(&app, "/oauth/token", &refreshing(&first, &client_id)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        settle(&app).await;
        assert_eq!(reuse_events(&services).await, 1);
        assert!(take(&services).is_empty());
    })
    .await
    .unwrap();
}

/// Hai lượt làm mới đồng thời với CÙNG một refresh token: nhiều nhất một lượt nhận token (và token đó chết theo grant),
/// grant bị thu hồi, đúng một event và một thư.
#[tokio::test]
async fn hai_lan_lam_moi_dong_thoi_mot_event_mot_thu() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let (client_id, tokens) = connected(&app, &session).await;
        let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
        settle(&app).await;
        services.mails.clear();
        let pairs = refreshing(&refresh, &client_id);
        let (first, second) =
            tokio::join!(form(&app, "/oauth/token", &pairs), form(&app, "/oauth/token", &pairs));
        assert_only_dead_tokens(&app, &services.tenant, [first, second]).await;
        assert_eq!(reuse_events(&services).await, 1);
        settle(&app).await;
        let mails = take(&services);
        assert_eq!(mails.len(), 1, "{:#?}", mails.iter().map(|m| &m.subject).collect::<Vec<_>>());
        assert_eq!(mails[0].subject, SUBJECT);
    })
    .await
    .unwrap();
}

/// Refresh token của nhiều client bị gửi lại trong cùng giờ: mỗi lần một event, chỉ một thư (không ngập hộp thư).
#[tokio::test]
async fn nhieu_client_dung_lai_trong_mot_gio_mot_thu() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        for _ in 0..2 {
            let (client_id, tokens) = connected(&app, &session).await;
            let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
            let pairs = refreshing(&refresh, &client_id);
            assert_eq!(form(&app, "/oauth/token", &pairs).await.0, StatusCode::OK);
            assert_eq!(form(&app, "/oauth/token", &pairs).await.0, StatusCode::BAD_REQUEST);
        }
        assert_eq!(reuse_events(&services).await, 2);
        settle(&app).await;
        let mails: Vec<_> = take(&services).into_iter().filter(|m| m.subject == SUBJECT).collect();
        assert_eq!(mails.len(), 1);
    })
    .await
    .unwrap();
}

/// Mã uỷ quyền dùng lại vẫn thu hồi grant nhưng không gửi thư (client gửi lại lệnh đổi mã là chuyện thường).
#[tokio::test]
async fn ma_dung_lai_khong_gui_thu() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let (client_id, code) = approved_code(&app, &session, &["notes.write"]).await;
        assert_eq!(exchange(&app, &client_id, &code, pkce_verifier()).await.0, StatusCode::OK);
        assert_eq!(
            exchange(&app, &client_id, &code, pkce_verifier()).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(stored(&services.tenant).await, (0, 1));
        assert_eq!(reuse_events(&services).await, 0);
        settle(&app).await;
        assert!(take(&services).iter().all(|m| m.subject != SUBJECT));
    })
    .await
    .unwrap();
}
