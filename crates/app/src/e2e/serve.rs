//! Đồ dùng chung của test đầu-cuối chạy chương trình thật (`Runtime` như `autoxide serve`): khởi động trên một
//! database, tạo quản trị viên rồi lấy token, gọi REST qua router thật (ghi lại cho độ phủ API).

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::database::Database;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::config::ConfigSource;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use serde_json::Value;
use tower::ServiceExt as _;

use crate::runtime::{self, Migrations, Runtime};

/// PNG nhỏ nhất mà đúng định dạng, `width` × `height`.
pub(crate) fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    bytes.extend(width.to_be_bytes());
    bytes.extend(height.to_be_bytes());
    bytes.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes.extend(b"\x00\x00\x00\x00IEND\xaeB`\x82");
    bytes
}

pub(crate) async fn start(database_url: &str, storage: &[(&'static str, String)]) -> Runtime {
    let mut pairs = vec![("DATABASE_URL", database_url.to_owned())];
    pairs.extend(storage.iter().cloned());
    // Mail file mặc định là `data/mail` trong thư mục chạy test: cho một thư mục tạm.
    if !pairs.iter().any(|(name, _)| *name == "AUTOXIDE_MAIL_FILE_DIR") {
        let mail = std::env::temp_dir().join(format!("autoxide-mail-{}", uuid::Uuid::now_v7()));
        pairs.push(("AUTOXIDE_MAIL_FILE_DIR", mail.display().to_string()));
    }
    let source =
        ConfigSource::from_pairs(pairs.iter().map(|(name, value)| (*name, value.as_str())));
    let settings = crate::settings::read(&source).unwrap();
    let migrator = settings.modules.migrator().unwrap();
    // Chép database mẫu đã migrate khi được; `up` làm phần còn lại.
    autoxide_testkit::prepare_from_template(&settings.config.database, &migrator).await;
    let database = Database::connect(&settings.config.database).await.unwrap();
    migrator.up(&database).await.unwrap();
    database.close().await.unwrap();
    runtime::start(settings, Migrations::RequireApplied).await.unwrap()
}

/// Quản trị viên mới và access token của họ (đã bật TOTP như người thật: role `admin` đòi MFA).
pub(crate) async fn admin_token(runtime: &Runtime, email: &str) -> String {
    admin_session(runtime, email).await.0
}

/// Như [`admin_token`], kèm TOTP của quản trị viên (đăng nhập lại: `kit::totp_sign_in`).
pub(crate) async fn admin_session(
    runtime: &Runtime,
    email: &str,
) -> (String, super::usable::kit::Totp) {
    let accounts = runtime.modules.api::<dyn Accounts>().unwrap();
    let account = NewAccount::new(email.to_owned(), "Admin".to_owned())
        .password(Some(ADMIN_PASSWORD.to_owned()))
        .admin(true);
    accounts.create(&TenantContext::default_on(runtime.database.clone()), account).await.unwrap();
    super::usable::kit::admin_sign_in(runtime_post(runtime), email, ADMIN_PASSWORD).await
}

/// Mật khẩu của quản trị viên [`admin_token`] tạo.
pub(crate) const ADMIN_PASSWORD: &str = "correct horse battery staple";

/// `POST` JSON tới `runtime`, kèm access token nếu có: (mã trạng thái, thân) — cho các luồng đăng nhập của `kit`.
pub(crate) fn runtime_post(
    runtime: &Runtime,
) -> impl AsyncFn(&str, Option<&str>, Value) -> (u16, Value) + '_ {
    async move |path: &str, token: Option<&str>, body: Value| {
        let bearer = token.map(|token| format!("Bearer {token}"));
        let mut headers = vec![("content-type", "application/json")];
        if let Some(bearer) = &bearer {
            headers.push(("authorization", bearer.as_str()));
        }
        let (status, _, answer) =
            call(runtime, "POST", path, &headers, body.to_string().into_bytes()).await;
        (status.as_u16(), answer)
    }
}

pub(crate) async fn call(
    runtime: &Runtime,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> (StatusCode, HeaderMap, Value) {
    let (status, headers, bytes) = raw(runtime, method, uri, headers, body).await;
    (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

pub(crate) async fn raw(
    runtime: &Runtime,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    // Như SDK: `POST` không có key thì gửi một key mới (máy chủ bắt key với `POST` đã đăng nhập).
    if method.eq_ignore_ascii_case("post")
        && !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("idempotency-key"))
    {
        request = request.header("idempotency-key", uuid::Uuid::new_v4().to_string());
    }
    let response = runtime
        .api
        .router
        .clone()
        .into_axum()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    autoxide_testkit::record_response(&runtime.api.openapi, method, uri, parts.status.as_u16());
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec();
    (parts.status, parts.headers, bytes)
}
