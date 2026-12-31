//! `/oauth/token`, `/oauth/revoke`, `/oauth/register` khi máy chủ chưa trả lời được thật: database bận là lỗi tạm (503), không phải
//! "token sai" hay "đã thu hồi", và nguyên nhân vào log; khách tạm khoá thì theo RFC 6749 / 7009, dù request kèm credential của khách
//! đó và một `Idempotency-Key`.

use std::sync::{Arc, Mutex};

use super::super::OAuthError;
use super::setup::oauth_services;
use super::*;

/// Giữ chữ của mọi dòng log mức WARN trở lên.
#[derive(Clone, Default)]
struct Warnings(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for Warnings {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::WARN
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        struct Text(String);
        impl tracing::field::Visit for Text {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.push_str(&format!("{field}={value:?} "));
            }
        }
        let mut text = Text(String::new());
        event.record(&mut text);
        self.0.lock().unwrap().push(text.0);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn loi_tam_ghi_nguyen_nhan_vao_log_khong_vao_cau_tra_loi() {
    let warnings = Warnings::default();
    let _guard = autoxide_testkit::thread_subscriber(warnings.clone());
    let cause =
        autoxide_kernel::error::Error::unavailable("auth.oidc_provider_unavailable", "Busy.")
            .with_retry_after(5)
            .with_source("the pool is empty");
    let answer = OAuthError::from(cause);
    assert_eq!((answer.status, answer.error), (503, "temporarily_unavailable"));
    assert_eq!(answer.retry_after, Some(5));
    assert!(!answer.description.contains("the pool is empty"), "{answer:?}");
    let logged = warnings.0.lock().unwrap().join("\n");
    assert!(
        logged.contains("the pool is empty") && logged.contains("auth.oidc_provider_unavailable"),
        "{logged}"
    );
}

/// Sổ khách chưa đọc được: client giữ token và thử lại, không nghe "token sai" (bỏ token) hay "đã thu hồi" (token còn sống).
#[tokio::test]
async fn database_ban_khong_thanh_token_sai_hay_da_thu_hoi() {
    TestDatabase::run(async |test| {
        let (app, _, services) = oauth_services(test, |builder| {
            builder.tenant("shop").setting("AUTOXIDE_DATABASE_WAIT_SECONDS", "2")
        })
        .await;
        let (shop, _, client, tokens) = shop_grant(&app, &services).await;
        let refresh = tokens["refresh_token"].as_str().unwrap();
        let refreshing = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", client.as_str()),
        ];
        let revoking = [("token", refresh), ("client_id", client.as_str())];
        // Mọi kết nối đọc đều bận, và bản nhớ của khách vừa hết hạn.
        let mut held = Vec::new();
        for _ in 0..app.database().read_pool_size() {
            held.push(app.default_tenant().db().begin_snapshot().await.unwrap());
        }
        app.registry().invalidate(shop.id());
        for (path, body) in [("/oauth/token", &refreshing[..]), ("/oauth/revoke", &revoking)] {
            let (status, answer) = form(&app, path, body).await;
            assert_eq!(
                (status, answer["error"].as_str()),
                (StatusCode::SERVICE_UNAVAILABLE, Some("temporarily_unavailable")),
                "{path}: {answer}"
            );
        }
        // Access token còn tốt cũng không bị nói là sai (401): client sẽ bỏ nó và xin duyệt lại.
        let access = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
        let answer = app.get("/api/v1/auth/me").header("authorization", &access);
        let answer = answer.unchecked().send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::SERVICE_UNAVAILABLE, "{}", answer.text());
        for snapshot in held {
            snapshot.finish().await.unwrap();
        }
        let (status, renewed) = form(&app, "/oauth/token", &refreshing).await;
        assert_eq!(status, StatusCode::OK, "the refresh token is still good: {renewed}");
    })
    .await
    .unwrap();
}

/// Cấp token hỏng giữa chừng (sau khi đã đánh dấu refresh token, mã là đã dùng): client gửi lại đúng thứ đó thì nhận token, không bị
/// coi là dùng lại và mất cả lần duyệt.
#[tokio::test]
async fn cap_token_hong_giua_chung_thi_gui_lai_duoc() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let (app, _, services) = oauth_services(test, |builder| builder.tenant("shop")).await;
        let (_, session, client, tokens) = shop_grant(&app, &services).await;
        let (second, code) = approved_code(&app, &session, &["auth.roles.read"]).await;
        let run = async |sql: &str| {
            let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            write.sql(sql).execute().await.unwrap();
            write.commit().await.unwrap();
        };
        // Đã có một access token, nên ghi thêm một cái nữa thì hỏng; đánh dấu đã dùng vẫn được.
        run(
            "CREATE UNIQUE INDEX auth_test_fault ON auth_oauth_tokens (kind) WHERE kind = 'access'",
        )
        .await;
        let refresh = tokens["refresh_token"].as_str().unwrap();
        let refreshing = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", client.as_str()),
        ];
        let (status, answer) = form(&app, "/oauth/token", &refreshing).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
        let (status, answer) = exchange(&app, &second, &code, pkce_verifier()).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
        run("DROP INDEX auth_test_fault").await;
        let (status, answer) = form(&app, "/oauth/token", &refreshing).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (status, answer) = exchange(&app, &second, &code, pkce_verifier()).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    })
    .await
    .unwrap();
}

/// Khách `shop`: quản trị viên của nó đã duyệt một client. Trả khách, phiên của người đó, `client_id` và các token.
async fn shop_grant(
    app: &TestApp,
    services: &crate::testing::Services,
) -> (TenantContext, String, String, Value) {
    let shop = app.tenant("shop").await.unwrap();
    let owner = crate::testing::person(services, &shop, "owner@example.com").await;
    crate::testing::grant_admin(&shop, owner).await;
    crate::testing::admin_without_mfa(&shop).await;
    let session = crate::testing::sign_in(app, "shop", "owner@example.com").await;
    let session = format!("Bearer {session}");
    let (client, code) = approved_code(app, &session, &["auth.roles.read"]).await;
    let (status, tokens) = exchange(app, &client, &code, pkce_verifier()).await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    (shop, session, client, tokens)
}

/// Khách tạm khoá, request kèm phiên của khách đó và một `Idempotency-Key`. Ba endpoint này không xác thực người gọi bằng
/// `Authorization` (client công khai, RFC 6749 §2.1), và một credential của khách tạm khoá không xác thực được ai: key không được
/// giữ, request được trả lời theo RFC như khi không có key. Không cần key để an toàn: refresh token dùng một lần, thu hồi lặp lại
/// được (RFC 7009 §2.2), và thu hồi phải làm được cả lúc khách tạm khoá.
#[tokio::test]
async fn khach_tam_khoa_van_thu_hoi_duoc_va_key_khong_giu_cau_tra_loi() {
    TestDatabase::run(async |test| {
        let (app, _, services) = oauth_services(test, |builder| builder.tenant("shop")).await;
        let (shop, session, client, tokens) = shop_grant(&app, &services).await;
        let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
        set_status(&app, &shop, "suspended").await;
        let send = async |path: &str, body: String, kind: &str| {
            let request = app.post(&format!("/api/v1/auth{path}")).header("content-type", kind);
            let request = request.header("authorization", &session);
            let request = request.header("idempotency-key", "one-key").bytes(body).unchecked();
            let answer = request.send().await.unwrap();
            let body = serde_json::from_slice(answer.body()).unwrap_or(Value::Null);
            (answer.status_code(), body)
        };
        let form = "application/x-www-form-urlencoded";
        let refreshing = format!(
            "grant_type=refresh_token&refresh_token={refresh}&client_id={}",
            encode(&client)
        );
        // Khách tạm khoá không được cấp token mới; hỏi lại cùng key vẫn là câu trả lời của lúc này.
        for _ in 0..2 {
            let (status, answer) = send("/oauth/token", refreshing.clone(), form).await;
            assert_eq!(
                (status, answer["error"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_grant")),
                "{answer}"
            );
        }
        // Mỗi lần đăng ký là một client mới, như khi không có key (RFC 7591 không có chống gửi trùng).
        let registration = json!({"redirect_uris": [REDIRECT], "client_name": "Again"}).to_string();
        let mut clients = std::collections::BTreeSet::new();
        for _ in 0..2 {
            let (status, made) =
                send("/oauth/register", registration.clone(), "application/json").await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
            clients.insert(made["client_id"].as_str().unwrap().to_owned());
        }
        assert_eq!(clients.len(), 2);
        // Thu hồi có hiệu lực ngay lúc khách tạm khoá, gọi lại vẫn 200.
        let revoking = format!("token={refresh}&client_id={}", encode(&client));
        for _ in 0..2 {
            let (status, answer) = send("/oauth/revoke", revoking.clone(), form).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        assert_eq!(stored(&shop).await, (0, 1));
        set_status(&app, &shop, "active").await;
        // Khách mở lại: token đã thu hồi không sống lại, và câu trả lời không phải bản lưu của key đó.
        let (status, answer) = send("/oauth/token", refreshing, form).await;
        assert_eq!(
            (status, answer["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_grant")),
            "{answer}"
        );
    })
    .await
    .unwrap();
}

async fn set_status(app: &TestApp, tenant: &TenantContext, status: &str) {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let update = write.sql("UPDATE kernel_tenants SET status = :status WHERE id = :id");
    let update = update.bind("status", status.to_owned()).bind("id", tenant.id().as_uuid());
    update.execute().await.unwrap();
    write.commit().await.unwrap();
    app.registry().invalidate(tenant.id());
}
