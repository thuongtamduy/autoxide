//! Lệnh ghi có `Idempotency-Key` chỉ xác thực người gọi MỘT lần (lớp idempotency xác thực trước để biết khoá thuộc về
//! ai, rồi cất kết quả cho handler dùng lại), và kết quả cất đó đã qua đủ bước kiểm của handler: ở chế độ `multi`,
//! credential của khách A trỏ sang khách B vẫn bị từ chối, nhân sự nền tảng vẫn vào được. Chạy trên cả SQLite và
//! Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::{Authenticator, Principal};
use autoxide_kernel::config::{ConfigReader, ConfigSource, HttpConfig};
use autoxide_kernel::error::Error;
use autoxide_kernel::http;
use autoxide_kernel::idempotency::{Begin, IdempotencyStore, StoredResponse};
use autoxide_kernel::response::Data;
use autoxide_kernel::tenancy::{
    DEFAULT_TENANT, DatabaseRegistry, MAIN_PLACEMENT, TenancyConfig, TenancyMode, TenantContext,
    TenantHint, TenantId,
};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::tenancy::{control, tenant};

/// Token → bên gọi; đếm số lần được gọi. Token `slow` ngủ 3 giây ở lần gọi đầu tiên.
struct Counting {
    tokens: HashMap<&'static str, Principal>,
    calls: AtomicUsize,
}

/// Số lần handler chạy cho người gọi `SLOW` (bài hết giờ xác thực; các bài khác chạy song song không đếm vào).
static HANDLED: AtomicUsize = AtomicUsize::new(0);
const SLOW: Uuid = Uuid::from_u128(0x5104);

#[async_trait::async_trait]
impl Authenticator for Counting {
    async fn authenticate(
        &self,
        authorization: Option<&str>,
        _: &TenantHint,
    ) -> Result<Principal, Error> {
        let earlier = self.calls.fetch_add(1, Ordering::SeqCst);
        // Chậm ở lần đầu (lớp idempotency), nhanh ở lần sau (handler): trường hợp nguy hiểm khi hết giờ bị coi là
        // "không xác thực được".
        if authorization == Some("Bearer slow") && earlier == 0 {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
        authorization
            .and_then(|value| value.strip_prefix("Bearer "))
            .and_then(|token| self.tokens.get(token))
            .cloned()
            .ok_or_else(|| Error::unauthenticated("auth.missing_token", "Sign in."))
    }
}

/// Kho idempotency trong bộ nhớ: (phạm vi, khoá) → kết quả đã lưu.
#[derive(Default)]
struct Memory(
    Mutex<HashMap<(String, String), Option<StoredResponse>>>,
    Mutex<HashMap<Uuid, (String, String)>>,
);

#[async_trait::async_trait]
impl IdempotencyStore for Memory {
    async fn begin(
        &self,
        _: &TenantContext,
        scope: &str,
        key: &str,
        _: &str,
        _: Timestamp,
    ) -> Result<Begin, Error> {
        let mut rows = self.0.lock().unwrap();
        let slot = (scope.to_owned(), key.to_owned());
        match rows.get(&slot) {
            Some(Some(stored)) => Ok(Begin::Replay(stored.clone())),
            Some(None) => Ok(Begin::InProgress),
            None => {
                rows.insert(slot.clone(), None);
                let id = Uuid::now_v7();
                self.1.lock().unwrap().insert(id, slot);
                Ok(Begin::Started { id })
            }
        }
    }

    async fn complete(
        &self,
        _: &TenantContext,
        id: Uuid,
        response: StoredResponse,
    ) -> Result<(), Error> {
        let slot = self.1.lock().unwrap().remove(&id).unwrap();
        self.0.lock().unwrap().insert(slot, Some(response));
        Ok(())
    }

    async fn abandon(&self, _: &TenantContext, id: Uuid) -> Result<(), Error> {
        if let Some(slot) = self.1.lock().unwrap().remove(&id) {
            self.0.lock().unwrap().remove(&slot);
        }
        Ok(())
    }
}

/// Tạo một ghi chú: trả khách của request.
#[utoipa::path(post, path = "/", responses((status = 200, description = "Created.")))]
async fn create(tenant: TenantContext, principal: Principal) -> Result<Data<Value>, Error> {
    if principal.user_id() == SLOW {
        HANDLED.fetch_add(1, Ordering::SeqCst);
    }
    Ok(Data {
        data: json!({
            "tenant": tenant.slug(),
            "operator_from": principal.operator_from().map(|id| id.to_string()),
        }),
    })
}

fn app(registry: DatabaseRegistry, authenticator: Arc<Counting>) -> Router {
    app_with(registry, authenticator, &[])
}

// Router dựng tay bằng `http::build` (không qua `TestApp`): bài cần bộ xác thực đếm số lần được gọi và kho idempotency
// trong bộ nhớ, thứ `TestApp` không cho thay.
fn app_with(
    registry: DatabaseRegistry,
    authenticator: Arc<Counting>,
    settings: &[(&str, &str)],
) -> Router {
    let mut pairs = vec![("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")];
    pairs.extend_from_slice(settings);
    let source = ConfigSource::from_pairs(pairs);
    let mut reader = ConfigReader::new(&source);
    let config = HttpConfig::read(&mut reader);
    let config = reader.finish(config).unwrap().0;
    let routes = OpenApiRouter::new().routes(routes!(create));
    let authenticator: Arc<dyn Authenticator> = authenticator;
    http::build(
        &config,
        OpenApiRouter::new(),
        vec![("notes", routes)],
        http::Extras::default()
            .authenticator(Some(authenticator))
            .idempotency(Some(Arc::new(Memory::default())))
            .tenancy(registry),
    )
    .router
    .into_axum()
}

async fn post(app: &Router, headers: &[(&str, &str)]) -> (StatusCode, Value, bool) {
    let mut request = Request::post("/api/v1/notes").header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = app.clone().oneshot(request.body(Body::from("{}")).unwrap()).await.unwrap();
    let status = response.status();
    let replayed = response.headers().contains_key("idempotent-replayed");
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap(), replayed)
}

#[tokio::test]
async fn tao_moi_co_khoa_chi_xac_thuc_mot_lan() {
    TestDatabase::run(async |test| {
        let (database, _) = control(test).await;
        let counting = Arc::new(Counting {
            tokens: HashMap::from([("a", Principal::new(Uuid::now_v7(), []))]),
            calls: AtomicUsize::new(0),
        });
        let app = app(DatabaseRegistry::single(database), counting.clone());
        let calls = || counting.calls.swap(0, Ordering::SeqCst);

        let headers = [("authorization", "Bearer a"), ("idempotency-key", "k1")];
        let (status, body, replayed) = post(&app, &headers).await;
        assert_eq!((status, replayed), (StatusCode::OK, false), "{body}");
        assert_eq!(calls(), 1, "the idempotency layer and the handler share one authentication");
        // Gửi lại cùng khoá: trả bản đã lưu, vẫn một lần xác thực.
        let (status, again, replayed) = post(&app, &headers).await;
        assert_eq!((status, replayed), (StatusCode::OK, true));
        assert_eq!(again, body);
        assert_eq!(calls(), 1);
        // Không khoá: như trước, một lần.
        assert_eq!(post(&app, &[("authorization", "Bearer a")]).await.0, StatusCode::OK);
        assert_eq!(calls(), 1);
        // Token sai có khoá: 401 của handler, không xác thực lại.
        let (status, body, _) =
            post(&app, &[("authorization", "Bearer x"), ("idempotency-key", "k2")]).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("auth.missing_token"))
        );
        assert_eq!(calls(), 1);
        // Không đăng nhập có khoá: lớp idempotency không xác thực, handler báo thiếu đăng nhập.
        let (status, _, _) = post(&app, &[("idempotency-key", "k3")]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn multi_ket_qua_xac_thuc_cat_lai_van_kiem_khach() {
    TestDatabase::run(async |test| {
        let (database, base) = control(test).await;
        let main = MAIN_PLACEMENT.as_uuid();
        let a = tenant(&database, "a", "active", main).await;
        let b = tenant(&database, "b", "active", main).await;
        tenant(&database, "c", "active", main).await;
        let user = |tenant: TenantId, permissions: &[&str]| {
            Principal::new(Uuid::now_v7(), permissions.iter().map(|p| (*p).to_owned()))
                .in_tenant(tenant)
        };
        let counting = Arc::new(Counting {
            tokens: HashMap::from([
                ("a", user(a, &[])),
                ("b", user(b, &[])),
                ("staff", user(DEFAULT_TENANT, &["kernel.tenants.operate"])),
            ]),
            calls: AtomicUsize::new(0),
        });
        let config = TenancyConfig::with_mode(TenancyMode::Multi);
        let app =
            app(autoxide_kernel::host::tenancy::registry(database, base, config), counting.clone());

        // Credential của khách A trỏ sang khách B: từ chối như khi không có khoá, không lưu gì.
        for key in ["m1", "m1"] {
            let (status, body, replayed) = post(
                &app,
                &[
                    ("authorization", "Bearer a"),
                    ("autoxide-tenant", "b"),
                    ("idempotency-key", key),
                ],
            )
            .await;
            assert_eq!(
                (status, body["code"].as_str(), replayed),
                (StatusCode::FORBIDDEN, Some("tenant_mismatch"), false)
            );
        }
        // Nhân sự nền tảng vào khách B: lệnh chạy trong khách B, ghi lại từ đâu tới.
        let (status, body, _) = post(
            &app,
            &[
                ("authorization", "Bearer staff"),
                ("autoxide-tenant", "b"),
                ("idempotency-key", "m2"),
            ],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["tenant"], "b");
        assert_eq!(body["data"]["operator_from"], DEFAULT_TENANT.to_string());
        // Nhân sự nền tảng dùng lại đúng khoá và thân ở khách C: lệnh khác (phạm vi theo khách đang vào), không phát
        // lại kết quả của khách B.
        let (status, body, replayed) = post(
            &app,
            &[
                ("authorization", "Bearer staff"),
                ("autoxide-tenant", "c"),
                ("idempotency-key", "m2"),
            ],
        )
        .await;
        assert_eq!(
            (status, body["data"]["tenant"].as_str(), replayed),
            (StatusCode::OK, Some("c"), false),
            "{body}"
        );
        // Cùng khoá ở hai khách là hai lệnh khác nhau.
        let (_, first, _) =
            post(&app, &[("authorization", "Bearer a"), ("idempotency-key", "m3")]).await;
        let (_, second, replayed) =
            post(&app, &[("authorization", "Bearer b"), ("idempotency-key", "m3")]).await;
        assert_eq!(
            (first["data"]["tenant"].as_str(), second["data"]["tenant"].as_str(), replayed),
            (Some("a"), Some("b"), false)
        );
        counting.calls.swap(0, Ordering::SeqCst);
        let _ = post(&app, &[("authorization", "Bearer a"), ("idempotency-key", "m4")]).await;
        assert_eq!(counting.calls.load(Ordering::SeqCst), 1);
    })
    .await
    .unwrap();
}

/// Giới hạn theo API key đếm đúng một lần cho lệnh có khoá (lớp idempotency và handler dùng chung một lần xác thực),
/// và lệnh bị 429 không để lại dòng idempotency.
#[tokio::test]
async fn gioi_han_api_key_dem_mot_lan() {
    TestDatabase::run(async |test| {
        let (database, _) = control(test).await;
        let robot = Principal::new(Uuid::now_v7(), []).via_api_key(Uuid::now_v7());
        let counting = Arc::new(Counting {
            tokens: HashMap::from([("robot", robot)]),
            calls: AtomicUsize::new(0),
        });
        // Hai request mỗi phút, burst 2: đếm hai lần mỗi request thì lệnh thứ hai đã bị 429.
        let app = app_with(
            DatabaseRegistry::single(database),
            counting,
            &[
                ("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE", "2"),
                ("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST", "2"),
            ],
        );
        for key in ["r1", "r2"] {
            let (status, body, _) =
                post(&app, &[("authorization", "Bearer robot"), ("idempotency-key", key)]).await;
            assert_eq!(status, StatusCode::OK, "{key}: {body}");
        }
        let (status, _, _) =
            post(&app, &[("authorization", "Bearer robot"), ("idempotency-key", "r3")]).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        // Gửi lại khoá bị 429: vẫn 429, không phải bản trả lại.
        let (status, _, replayed) =
            post(&app, &[("authorization", "Bearer robot"), ("idempotency-key", "r3")]).await;
        assert_eq!((status, replayed), (StatusCode::TOO_MANY_REQUESTS, false));
    })
    .await
    .unwrap();
}

/// Xác thực ở lớp idempotency quá `request_timeout`: trả 503 ngay, handler không chạy (không có lệnh ghi nào chạy mà
/// thiếu dòng chống chạy lặp).
#[tokio::test]
async fn xac_thuc_qua_gio_tra_503_khong_chay_lenh() {
    TestDatabase::run(async |test| {
        let (database, _) = control(test).await;
        let counting = Arc::new(Counting {
            tokens: HashMap::from([("slow", Principal::new(SLOW, []))]),
            calls: AtomicUsize::new(0),
        });
        let app = app_with(
            DatabaseRegistry::single(database),
            counting,
            &[("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "1")],
        );
        let (status, body, _) =
            post(&app, &[("authorization", "Bearer slow"), ("idempotency-key", "t1")]).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("request_timeout")),
            "{body}"
        );
        assert_eq!(HANDLED.load(Ordering::SeqCst), 0, "the handler must not run");
    })
    .await
    .unwrap();
}
