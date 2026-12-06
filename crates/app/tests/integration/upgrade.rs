//! Test nâng cấp từ bản phát hành trước (đặc tả 31 B1).
//!
//! Bản cũ chạy bằng image Docker của nó (`TEST_UPGRADE_IMAGE`), ghi dữ liệu mẫu qua API thật, dừng
//! êm; rồi bản hiện tại (binary vừa build) chạy trên **cùng database và cùng thư mục dữ liệu**:
//! `migrate up`, `doctor`, `serve`, đọc lại mọi bản ghi, dùng lại token cũ, ghi thêm vài thứ, chạy
//! `task media.refresh_variants`.
//!
//! Chưa đặt `TEST_UPGRADE_IMAGE` thì test in "skipped" và qua (giống test S3 với
//! `TEST_S3_ENDPOINT`): nó cần Docker và một image đã build, nên không chạy trong `./gate.sh`.
//! `cargo xtask upgrade-test` chuẩn bị image rồi chạy test này trên SQLite và Postgres.
//!
//! Container chạy với `--network host` (chỉ Linux): bản cũ gọi được Postgres của test và test gọi
//! được bản cũ ở `127.0.0.1` mà không cần ánh xạ port.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use autoxide_testkit::TestDatabase;

// Kịch bản chỉ chạy từ bản phát hành ngay trước (ma trận nâng cấp của CI).
mod matrix;
use autoxide_kernel::config::DatabaseBackend;
use serde_json::{Value, json};

const IMAGE_VARIABLE: &str = "TEST_UPGRADE_IMAGE";
const EMAIL: &str = "admin@example.com";
const PASSWORD: &str = "correct horse battery staple";
/// Ảnh PNG thật (48 × 32) dùng chung với hướng dẫn.
const PHOTO: &[u8] = include_bytes!("../../../../docs/guides/files/photo.png");

/// Token để so dữ liệu sau nâng cấp: dùng lại `old` nếu bản mới còn nhận; nếu bản mới từ chối đúng
/// `401 auth.invalid_token` (token cũ thiếu `sid` / `tid`, cố ý không còn được chấp nhận) thì đăng nhập
/// lại bằng tài khoản cũ và đòi token mới dùng được. Mọi trả lời khác là lỗi.
async fn access_after_upgrade(api: &Api, old: &str) -> String {
    let probe = api.get("/api/v1/auth/me", old).await;
    match (probe.status, probe.body["code"].as_str()) {
        (200, _) => old.to_owned(),
        (401, Some("auth.invalid_token")) => {
            let (fresh, _) = api.login().await;
            let again = api.get("/api/v1/auth/me", &fresh).await;
            assert_eq!(again.status, 200, "the new token after signing in again: {}", again.body);
            fresh
        }
        _ => panic!("old access token after the upgrade: {} {}", probe.status, probe.body),
    }
}

/// Thư mục làm việc của một lần chạy: `data/` của nó là `/var/lib/autoxide/data` trong container,
/// và binary hiện tại chạy với thư mục này làm thư mục hiện tại — hai bản thấy cùng `data/`.
struct WorkDir(PathBuf);

impl WorkDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("autoxide-upgrade-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(path.join("data")).unwrap();
        WorkDir(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Container của bản cũ đang chạy; bị gỡ khi ra khỏi phạm vi (cả lúc test hỏng giữa chừng).
struct Container(String);

impl Drop for Container {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.0]).output();
    }
}

/// Tiến trình `serve` của bản hiện tại; bị dừng khi ra khỏi phạm vi.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Cấu hình chung của hai bản: cùng database, cùng khoá ký access token (token cũ phải còn
/// dùng được), cùng chiều rộng ảnh nhỏ (ảnh mẫu 48 px thì có một bản 24 px).
fn environment(database_url: &str, port: u16) -> Vec<(String, String)> {
    [
        ("DATABASE_URL", database_url.to_owned()),
        // Không phải secret thật: chỉ sống trong lần chạy test này.
        ("AUTOXIDE_AUTH_TOKEN_SECRET", "upgrade-test-".repeat(4)),
        ("AUTOXIDE_MEDIA_IMAGE_WIDTHS", "24".to_owned()),
        ("AUTOXIDE_HTTP_ADDRESS", format!("127.0.0.1:{port}")),
        ("AUTOXIDE_LOG_FORMAT", "json".to_owned()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn text(output: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn id(flag: &str) -> String {
    let output = Command::new("id").arg(flag).output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Số dòng của `table` trong database `url`; `None` khi bảng không có (module chưa có ở bản cũ).
async fn rows(url: &str, table: &str) -> Option<i64> {
    use sea_orm::ConnectionTrait as _;
    let connection = sea_orm::Database::connect(url).await.unwrap();
    let backend = connection.get_database_backend();
    let sql = format!("SELECT COUNT(*) FROM {table}");
    let count = match connection
        .query_one_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
    {
        Ok(Some(row)) => Some(row.try_get_by_index::<i64>(0).unwrap()),
        _ => None,
    };
    connection.close().await.unwrap();
    count
}

/// `docker run` image cũ với cấu hình chung. `detach` thì chạy nền với tên `name`.
fn docker(
    image: &str,
    directory: &Path,
    environment: &[(String, String)],
    arguments: &[&str],
    input: Option<&str>,
    name: Option<&str>,
) -> Output {
    use std::io::Write;

    let mut command = Command::new("docker");
    command.arg("run").args(["--network", "host"]);
    // Image chạy bằng uid 10001; dùng uid của máy để file trong thư mục gắn vào ghi được và xoá được.
    command.args(["--user", &format!("{}:{}", id("-u"), id("-g"))]);
    command.args(["-v", &format!("{}:/var/lib/autoxide/data", directory.join("data").display())]);
    match name {
        Some(name) => command.args(["-d", "--name", name]),
        None => command.args(["--rm", "-i"]),
    };
    for (key, value) in environment {
        command.args(["-e", &format!("{key}={value}")]);
    }
    command.arg(image).args(arguments);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    if let Some(input) = input {
        stdin.write_all(input.as_bytes()).unwrap();
    }
    drop(stdin);
    child.wait_with_output().unwrap()
}

/// Chạy binary hiện tại trong `directory`, chỉ với các biến `environment`.
fn current(directory: &Path, environment: &[(String, String)], arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_autoxide"))
        .args(arguments)
        .current_dir(directory)
        .env_clear()
        .envs(environment.iter().map(|(key, value)| (key.as_str(), value.as_str())))
        // `doctor` của bản này không hỏi GitHub trong test.
        .env("AUTOXIDE_UPDATE_CHECK", "false")
        .output()
        .unwrap()
}

/// Phiên bản `(major, minor, patch)` từ dòng `autoxide 0.13.0`.
fn parse_version(line: &str) -> (u64, u64, u64) {
    let number = line.split_whitespace().last().unwrap_or_default();
    let parts: Vec<u64> = number.split('.').filter_map(|part| part.parse().ok()).collect();
    match parts.as_slice() {
        [major, minor, patch, ..] => (*major, *minor, *patch),
        _ => panic!("cannot read a version from `{line}`"),
    }
}

/// Một request tới máy chủ đang chạy; thân trả về đọc thành JSON (rỗng: `null`).
struct Api {
    http: reqwest::Client,
    base: String,
}

struct Answer {
    status: u16,
    etag: Option<String>,
    body: Value,
}

enum Body {
    Json(Value),
    Bytes(&'static str, Vec<u8>),
}

impl Api {
    fn new(port: u16) -> Self {
        // reqwest dùng rustls không kèm provider; chương trình chọn `ring` (`kernel::tls`).
        autoxide_kernel::tls::install_crypto_provider();
        Api { http: reqwest::Client::new(), base: format!("http://127.0.0.1:{port}") }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        headers: &[(&str, &str)],
        body: Option<Body>,
    ) -> Answer {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        // POST cần quyền bắt buộc `Idempotency-Key` từ bản này; bản cũ bỏ qua header lạ. Mỗi lượt gọi một khoá
        // mới — bài này không gọi lại cùng một lệnh. Test tự đặt khoá qua `headers` thì dùng khoá đó.
        let sets_key = headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("idempotency-key"));
        let new_key = (method == reqwest::Method::POST && !sets_key)
            .then(|| uuid::Uuid::now_v7().to_string());
        let mut request = self.http.request(method, format!("{}{path}", self.base));
        if let Some(key) = &new_key {
            request = request.header("idempotency-key", key.as_str());
        }
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        match body {
            Some(Body::Json(value)) => {
                request = request
                    .header("content-type", "application/json")
                    .body(serde_json::to_vec(&value).unwrap());
            }
            Some(Body::Bytes(media, bytes)) => {
                request = request.header("content-type", media).body(bytes);
            }
            None => {}
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let etag =
            response.headers().get("etag").and_then(|value| value.to_str().ok()).map(str::to_owned);
        let bytes = response.bytes().await.unwrap();
        let body =
            if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() };
        Answer { status, etag, body }
    }

    async fn get(&self, path: &str, token: &str) -> Answer {
        self.call("GET", path, Some(token), &[], None).await
    }

    async fn post(&self, path: &str, token: Option<&str>, body: Value) -> Answer {
        self.call("POST", path, token, &[], Some(Body::Json(body))).await
    }

    /// Chờ `/health/ready` trả 200 (máy chủ đã nghe và database đã sẵn sàng).
    async fn wait_ready(&self, describe: impl Fn() -> String) {
        let started = Instant::now();
        loop {
            if let Ok(response) = self.http.get(format!("{}/health/ready", self.base)).send().await
                && response.status().as_u16() == 200
            {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "server not ready:\n{}",
                describe()
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    async fn login(&self) -> (String, String) {
        let login = self
            .post("/api/v1/auth/login", None, json!({"email": EMAIL, "password": PASSWORD}))
            .await;
        assert_eq!(login.status, 200, "{}", login.body);
        let data = &login.body["data"];
        (
            data["access_token"].as_str().unwrap().to_owned(),
            data["refresh_token"].as_str().unwrap().to_owned(),
        )
    }

    /// Tải ảnh mẫu lên, cho công khai, rồi chờ job làm xong ảnh nhỏ. Trả ID.
    async fn upload_photo(&self, token: &str, name: &str) -> String {
        let created = self
            .call(
                "POST",
                &format!("/api/v1/media?name={name}"),
                Some(token),
                &[],
                Some(Body::Bytes("image/png", PHOTO.to_vec())),
            )
            .await;
        assert_eq!(created.status, 201, "{}", created.body);
        let id = created.body["data"]["id"].as_str().unwrap().to_owned();
        // Bài đã đăng chỉ được dùng ảnh công khai.
        let public = self
            .call(
                "PATCH",
                &format!("/api/v1/media/{id}"),
                Some(token),
                &[("if-match", "*")],
                Some(Body::Json(json!({"visibility": "public"}))),
            )
            .await;
        assert_eq!(public.status, 200, "make public: {}", public.body);
        let started = Instant::now();
        loop {
            let item = self.get(&format!("/api/v1/media/{id}"), token).await;
            if item.body["data"]["variants"].as_array().is_some_and(|variants| !variants.is_empty())
            {
                return id;
            }
            assert!(started.elapsed() < Duration::from_secs(30), "no variants: {}", item.body);
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

/// `old` là tập con của `new`: mọi trường bản cũ trả về, bản mới trả về y hệt (bản mới được thêm
/// trường). Mảng phải cùng độ dài, so từng phần tử.
fn contained(old: &Value, new: &Value, path: &str, problems: &mut Vec<String>) {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => {
            for (key, value) in old {
                // Lần gửi webhook gần nhất do job nền ghi, lúc nào cũng có thể đổi (bản mới có thể
                // gửi xong lần đầu ngay sau khi khởi động) — không phải dữ liệu bị nâng cấp làm hỏng.
                if key == "last_delivery" {
                    continue;
                }
                // Migration `m0009_endpoint_scope` cố ý tạm dừng mọi endpoint webhook đang bật có từ
                // trước, để người quản lý cả khách rà lại. Chỉ chấp nhận đúng thay đổi đó: endpoint
                // đang bật (null) thành tạm dừng, và bản mới ghi lý do `review_after_upgrade`.
                // Endpoint đổi `disabled_at` với lý do khác vẫn là lỗi.
                if path.starts_with("/api/v1/webhooks/")
                    && matches!(key.as_str(), "disabled_at" | "paused_reason")
                    && value.is_null()
                    && new.get("paused_reason").and_then(Value::as_str)
                        == Some("review_after_upgrade")
                    && new.get("disabled_at").is_some_and(|disabled| !disabled.is_null())
                {
                    continue;
                }
                match new.get(key) {
                    Some(other) => contained(value, other, &format!("{path}.{key}"), problems),
                    None => problems.push(format!("{path}.{key}: missing after the upgrade")),
                }
            }
        }
        (Value::Array(old), Value::Array(new)) if old.len() == new.len() => {
            for (index, (value, other)) in old.iter().zip(new).enumerate() {
                contained(value, other, &format!("{path}[{index}]"), problems);
            }
        }
        _ if old == new => {}
        _ => problems.push(format!("{path}: {old} before, {new} after")),
    }
}

/// Bản cũ đọc lại sau nâng cấp không biết `paused_reason`, nên chưa tự xác nhận được endpoint webhook
/// bị tạm dừng chờ rà (migration `m0009_endpoint_scope`). Hàm này bỏ riêng `disabled_at` khỏi cả hai
/// bên khi và chỉ khi đó là webhook đổi từ null sang có giá trị, và ghi đường dẫn vào `pending`; nơi gọi
/// PHẢI đọc lại các đường dẫn đó qua bản mới và assert `paused_reason == "review_after_upgrade"`
/// (xem `assert_paused_for_review`). Mọi khác biệt khác vẫn đi qua `contained` như thường.
fn except_review_pause(
    old: &Value,
    new: &Value,
    path: &str,
    pending: &mut Vec<String>,
) -> (Value, Value) {
    let (mut old, mut new) = (old.clone(), new.clone());
    if path.starts_with("/api/v1/webhooks/")
        && old["data"]["disabled_at"].is_null()
        && !new["data"]["disabled_at"].is_null()
    {
        for body in [&mut old, &mut new] {
            if let Some(data) = body["data"].as_object_mut() {
                data.remove("disabled_at");
            }
        }
        pending.push(path.to_owned());
    }
    (old, new)
}

/// Webhook đang bật ở bản cũ phải ở trạng thái tạm dừng chờ rà (bản mới trả lý do), không phải bị tắt vì
/// lý do khác.
async fn assert_paused_for_review(api: &Api, access: &str, path: &str) {
    let answer = api.get(path, access).await;
    assert_eq!(answer.status, 200, "{path} after the upgrade: {}", answer.body);
    assert_eq!(
        answer.body["data"]["paused_reason"], "review_after_upgrade",
        "{path} must wait for review: {}",
        answer.body
    );
    assert!(!answer.body["data"]["disabled_at"].is_null(), "{path}: {}", answer.body);
}

/// Ghi dữ liệu mẫu qua API của bản cũ. Trả các đường dẫn để đọc lại và ID của bài đã đăng.
async fn write_sample(api: &Api, token: &str, version: (u64, u64, u64)) -> (Vec<String>, String) {
    let mut paths = Vec::new();
    let created = |answer: Answer, what: &str| -> String {
        assert_eq!(answer.status, 201, "{what}: {}", answer.body);
        answer.body["data"]["id"].as_str().unwrap().to_owned()
    };

    let role = api
        .post(
            "/api/v1/auth/roles",
            Some(token),
            json!({"name": "editor", "permissions": ["content.read"]}),
        )
        .await;
    paths.push(format!("/api/v1/auth/roles/{}", created(role, "role")));

    let photo = api.upload_photo(token, "photo.png").await;
    paths.push(format!("/api/v1/media/{photo}"));

    let draft = api
        .post("/api/v1/content/entries", Some(token), json!({"kind": "post", "title": "A draft"}))
        .await;
    paths.push(format!("/api/v1/content/entries/{}", created(draft, "draft")));

    let body = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": "Before the upgrade."}]},
        {"type": "image", "attrs": {"mediaId": photo, "alt": "A photo"}},
    ]});
    let post = api
        .post(
            "/api/v1/content/entries",
            Some(token),
            json!({"kind": "post", "title": "Published", "body": body, "featured_media_id": photo,
                   "featured_media_alt": "A photo"}),
        )
        .await;
    let post = created(post, "post");
    let published = api
        .call(
            "POST",
            &format!("/api/v1/content/entries/{post}/publish"),
            Some(token),
            &[("if-match", "*")],
            Some(Body::Json(json!({}))),
        )
        .await;
    assert_eq!(published.status, 200, "publish: {}", published.body);
    paths.push(format!("/api/v1/content/entries/{post}"));

    let form = api
        .post(
            "/api/v1/forms",
            Some(token),
            json!({"key": "contact", "name": "Contact", "fields": [
                {"key": "email", "type": "email", "label": {"en": "Email"}, "required": true},
                {"key": "message", "type": "textarea", "label": {"en": "Message", "vi": "Lời nhắn"}},
            ]}),
        )
        .await;
    paths.push(format!("/api/v1/forms/{}", created(form, "form")));

    let list = api
        .post(
            "/api/v1/newsletter/lists",
            Some(token),
            json!({"key": "news", "name": {"en": "News"}}),
        )
        .await;
    paths.push(format!("/api/v1/newsletter/lists/{}", created(list, "newsletter list")));

    let webhook = api
        .post(
            "/api/v1/webhooks",
            Some(token),
            json!({"url": "https://example.com/hook", "events": ["content.entry_published"]}),
        )
        .await;
    paths.push(format!("/api/v1/webhooks/{}", created(webhook, "webhook")));

    // Module `menus` có từ 0.13.0.
    if version >= (0, 13, 0) {
        let menu = api
            .post(
                "/api/v1/menus",
                Some(token),
                json!({"key": "main", "items": [{"label": "Home", "url": "/"}]}),
            )
            .await;
        paths.push(format!("/api/v1/menus/{}", created(menu, "menu")));
    }
    (paths, post)
}

#[tokio::test]
async fn nang_cap_tu_ban_phat_hanh_truoc_giu_nguyen_du_lieu() {
    let Ok(image) = std::env::var(IMAGE_VARIABLE) else {
        eprintln!("skipped: set {IMAGE_VARIABLE} (cargo xtask upgrade-test does it)");
        return;
    };
    TestDatabase::run(async |test| {
        let directory = WorkDir::new();
        // SQLite: một file trong thư mục dữ liệu chung, đường dẫn tương đối như mặc định của
        // chương trình — container (`/var/lib/autoxide/data`) và máy (`<thư mục>/data`) cùng
        // thấy nó. Postgres: database trống của test.
        let database_url = match test.backend() {
            DatabaseBackend::Sqlite => "sqlite://data/autoxide.sqlite".to_owned(),
            DatabaseBackend::Postgres => test.url().to_owned(),
        };
        let port = free_port();
        let environment = environment(&database_url, port);
        let api = Api::new(port);

        // --- bản cũ ---
        let version = docker(&image, directory.path(), &environment, &["--version"], None, None);
        assert!(version.status.success(), "{}", text(&version));
        let old_version = parse_version(String::from_utf8_lossy(&version.stdout).trim());
        // Từ 0.18 module hạng thử nghiệm phải được bật bằng `AUTOXIDE_MODULES` ngay ở bản cũ,
        // nếu không bản cũ không phục vụ `newsletter` để ghi dữ liệu
        // mẫu. Bản mới bên dưới vẫn chạy thiếu dòng này trước, để kiểm `doctor` chỉ đúng dòng cần thêm.
        let mut old_environment = environment.clone();
        if old_version >= (0, 18, 0) {
            old_environment.push(("AUTOXIDE_MODULES".to_owned(), "official,newsletter".to_owned()));
        }
        let migrated =
            docker(&image, directory.path(), &old_environment, &["migrate", "up"], None, None);
        assert!(migrated.status.success(), "old `migrate up`: {}", text(&migrated));
        let user = docker(
            &image,
            directory.path(),
            &old_environment,
            &["user", "create", "--email", EMAIL, "--name", "Admin", "--admin", "--password-stdin"],
            Some(PASSWORD),
            None,
        );
        assert!(user.status.success(), "old `user create`: {}", text(&user));
        let name = format!("autoxide-upgrade-{}", uuid::Uuid::now_v7());
        let started =
            docker(&image, directory.path(), &old_environment, &["serve"], None, Some(&name));
        assert!(started.status.success(), "old `serve`: {}", text(&started));
        let container = Container(name);
        let logs = || text(&Command::new("docker").args(["logs", &container.0]).output().unwrap());
        api.wait_ready(logs).await;

        let (access, refresh) = api.login().await;
        let key = api
            .post(
                "/api/v1/auth/api-keys",
                Some(&access),
                json!({"name": "agent", "permissions": ["content.read"], "current_password": PASSWORD}),
            )
            .await;
        assert_eq!(key.status, 201, "api key: {}", key.body);
        let api_key = key.body["data"]["key"].as_str().unwrap().to_owned();
        let (paths, post) = write_sample(&api, &access, old_version).await;
        let mut before = Vec::new();
        for path in &paths {
            let answer = api.get(path, &access).await;
            assert_eq!(answer.status, 200, "old GET {path}: {}", answer.body);
            before.push(answer.body);
        }

        // Dừng êm (SIGTERM) như khi triển khai bản mới.
        let stop = Command::new("docker").args(["stop", "--time", "30", &container.0]).output().unwrap();
        assert!(stop.status.success(), "{}", text(&stop));
        let stopped = Command::new("docker")
            .args(["inspect", "--format", "{{.State.ExitCode}}", &container.0])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&stopped.stdout).trim(), "0", "{}", logs());
        drop(container);

        // --- backup trước khi nâng ---
        // Binary mới backup database còn ở bản cũ: không đòi migrate trước, giữ đúng schema nguồn. Bản cũ phải
        // restore được bản backup đó vào một database trống — đường quay về khi nâng cấp hỏng.
        // Cùng bộ module như bản cũ chạy (bản mới tắt `newsletter` mặc định và từ chối backup khi module tắt còn dữ
        // liệu). Từ bước 71 G1 thuế, sổ, chứng từ và module thương mại là thử nghiệm:
        // `official` của bản mới không còn gồm chúng, nên nêu tên.
        let mut new_like_old: Vec<(String, String)> =
            environment.iter().filter(|(key, _)| key != "AUTOXIDE_MODULES").cloned().collect();
        new_like_old.push((
            "AUTOXIDE_MODULES".to_owned(),
            "official,tax,ledger,invoices,catalog,inventory,shipping,promotions,orders,customers,newsletter"
                .to_owned(),
        ));
        let backup = current(directory.path(), &new_like_old, &["backup", "data/before-upgrade"]);
        assert!(backup.status.success(), "new `backup` before migrating: {}", text(&backup));
        let restored_url = match test.backend() {
            DatabaseBackend::Sqlite => "sqlite://data/restored.sqlite?mode=rwc".to_owned(),
            DatabaseBackend::Postgres => test.extra_database().await.unwrap(),
        };
        let mut restore_environment: Vec<(String, String)> = old_environment
            .iter()
            .filter(|(key, _)| key != "DATABASE_URL" && key != "AUTOXIDE_FILES_DIR")
            .cloned()
            .collect();
        restore_environment.push(("DATABASE_URL".to_owned(), restored_url.clone()));
        restore_environment.push(("AUTOXIDE_FILES_DIR".to_owned(), "data/restored-files".to_owned()));
        let restored = docker(
            &image,
            directory.path(),
            &restore_environment,
            &["restore", "/var/lib/autoxide/data/before-upgrade"],
            None,
            None,
        );
        assert!(restored.status.success(), "old `restore` of the new binary's backup: {}", text(&restored));
        // Dữ liệu thật có mặt sau restore, không chỉ mã thoát: cùng số dòng ở vài bảng của module đang bật.
        let on_host = |url: &str| match url.strip_prefix("sqlite://") {
            Some(path) => format!("sqlite://{}?mode=rw", directory.path().join(path.split('?').next().unwrap()).display()),
            None => url.to_owned(),
        };
        for (table, written) in [("auth_user", true), ("content_entries", true), ("newsletter_lists", false)] {
            let source = rows(&on_host(&database_url), table).await;
            let copy = rows(&on_host(&restored_url), table).await;
            assert_eq!(copy, source, "`{table}` after the old release restored the backup");
            if written {
                assert!(source.is_some_and(|count| count > 0), "`{table}` has no rows to compare");
            }
        }

        // --- bản hiện tại, cùng database ---
        // Không đặt `AUTOXIDE_MODULES` thì module hạng thử nghiệm không chạy nữa.
        // Bản cũ đã ghi dữ liệu vào một module như vậy (`newsletter`):
        // người nâng cấp không được mất chức năng trong im lặng — `doctor` THẤT BẠI ở `modules_turned_off`
        // (`serve` cũng từ chối khởi động), nêu tên module và đúng dòng cấu hình cần
        // thêm. Test làm như người nâng cấp: thêm đúng dòng đó rồi chạy tiếp, `doctor` xanh.
        // Nâng bằng `autoxide upgrade` (bước 71 G3). `--no-backup`: bản sao lưu đã làm ở trên, và với module đang tắt
        // còn dữ liệu (`newsletter`) bước sao lưu của lệnh từ chối — đúng trường hợp DEPLOY ghi.
        let upgraded = current(directory.path(), &environment, &["upgrade", "--no-backup", "--json"]);
        assert!(upgraded.status.success(), "new `upgrade`: {}", text(&upgraded));
        let upgraded: Value = serde_json::from_slice(&upgraded.stdout).unwrap();
        assert!(matches!(upgraded["outcome"].as_str(), Some("done" | "up_to_date")), "{upgraded}");
        let doctor = current(directory.path(), &environment, &["doctor", "--json"]);
        assert!(!doctor.status.success(), "new `doctor` must fail: {}", text(&doctor));
        let checks: Value = serde_json::from_slice(&doctor.stdout).unwrap();
        let turned_off = checks["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["name"] == "modules_turned_off")
            .cloned()
            .unwrap_or_else(|| panic!("doctor must report the modules: {checks}"));
        assert_eq!(turned_off["status"], "failed", "{turned_off}");
        // `doctor` là bước duy nhất hỏng (`autoxide upgrade` liệt kê nó sau khi nâng).
        let failed: Vec<&Value> = checks["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|check| check["status"] == "failed")
            .collect();
        assert_eq!(failed.len(), 1, "{checks}");
        let report = text(&current(directory.path(), &environment, &["doctor"]));
        assert!(report.contains("modules_turned_off"), "doctor must report the modules: {report}");
        let setting = report
            .split("AUTOXIDE_MODULES=")
            .nth(1)
            .map(|rest| {
                rest.chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ',' | '_' | '-'))
                    .collect::<String>()
            })
            .unwrap_or_else(|| panic!("doctor must give the AUTOXIDE_MODULES line to add: {report}"));
        assert!(
            setting.split(',').any(|name| name == "newsletter"),
            "the line must turn `newsletter` back on: AUTOXIDE_MODULES={setting}"
        );
        let mut environment = environment.clone();
        environment.push(("AUTOXIDE_MODULES".to_owned(), setting));
        for arguments in [&["migrate", "up"][..], &["doctor"]] {
            let output = current(directory.path(), &environment, arguments);
            assert!(output.status.success(), "new `{}`: {}", arguments.join(" "), text(&output));
        }
        let server = Server(
            Command::new(env!("CARGO_BIN_EXE_autoxide"))
                .arg("serve")
                .current_dir(directory.path())
                .env_clear()
                .envs(environment.iter().map(|(key, value)| (key.as_str(), value.as_str())))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        api.wait_ready(|| "the current `serve` did not answer /health/ready".to_owned()).await;

        // Access token do bản cũ cấp có thể không còn hợp lệ theo luật xác thực của bản mới (thiếu `sid` / `tid`):
        // khi đó người dùng đăng nhập lại bằng tài khoản đã tạo ở bản cũ — mật khẩu giữ nguyên.
        let old_access = access;
        let access = access_after_upgrade(&api, &old_access).await;

        // Mọi bản ghi đọc lại được, cùng trường, cùng giá trị.
        let mut problems = Vec::new();
        for (path, old) in paths.iter().zip(&before) {
            let answer = api.get(path, &access).await;
            if answer.status == 200 {
                contained(old, &answer.body, path, &mut problems);
            } else {
                problems.push(format!("{path}: answered {} after the upgrade: {}", answer.status, answer.body));
            }
        }
        assert!(problems.is_empty(), "{} difference(s):\n{}", problems.len(), problems.join("\n"));

        // Webhook mẫu đang bật ở bản cũ phải nằm ở trạng thái tạm dừng chờ rà sau nâng cấp
        // (hành vi có chủ đích của migration `m0009_endpoint_scope`), không phải bị tắt vì lý do khác.
        let webhook_path = paths.iter().find(|path| path.starts_with("/api/v1/webhooks/")).unwrap();
        let webhook = api.get(webhook_path, &access).await;
        assert_eq!(webhook.status, 200, "webhook after the upgrade: {}", webhook.body);
        assert_eq!(
            webhook.body["data"]["paused_reason"], "review_after_upgrade",
            "the sample webhook must wait for review: {}",
            webhook.body
        );
        assert!(!webhook.body["data"]["disabled_at"].is_null(), "paused webhook has disabled_at: {}", webhook.body);

        // Token cũ còn dùng được: access token, refresh token, API key, mật khẩu.
        // Access token cũ: còn dùng được, hoặc bị từ chối đúng một cách (`auth.invalid_token`) — ngoại lệ hẹp.
        let me = api.get("/api/v1/auth/me", &old_access).await;
        assert!(
            me.status == 200 || (me.status == 401 && me.body["code"] == "auth.invalid_token"),
            "old access token: {}",
            me.body
        );
        let refreshed = api.post("/api/v1/auth/refresh", None, json!({"refresh_token": refresh})).await;
        assert_eq!(refreshed.status, 200, "old refresh token: {}", refreshed.body);
        let listed = api.get("/api/v1/content/entries", &api_key).await;
        assert_eq!(listed.status, 200, "old API key: {}", listed.body);
        let (access, _) = api.login().await;

        // Vài lệnh ghi trên dữ liệu cũ và mới.
        let entry = format!("/api/v1/content/entries/{post}");
        let read = api.get(&entry, &access).await;
        let etag = read.etag.unwrap();
        let edited = api
            .call(
                "PATCH",
                &entry,
                Some(&access),
                &[("if-match", &etag)],
                Some(Body::Json(json!({"title": "Published, then upgraded"}))),
            )
            .await;
        assert_eq!(edited.status, 200, "edit: {}", edited.body);
        assert_eq!(edited.body["data"]["title"], "Published, then upgraded");
        api.upload_photo(&access, "after.png").await;
        let role = api
            .post("/api/v1/auth/roles", Some(&access), json!({"name": "reviewer", "permissions": ["content.read"]}))
            .await;
        assert_eq!(role.status, 201, "role: {}", role.body);
        drop(server);

        let task = current(directory.path(), &environment, &["task", "media.refresh_variants"]);
        assert!(task.status.success(), "new `task media.refresh_variants`: {}", text(&task));

        // --- lùi về bản cũ (bước 71 G3) ---
        // Binary mới gỡ migration mà bản cũ không có; bản cũ phải khởi động lại trên đúng database đó và đọc lại dữ
        // liệu đã ghi trước khi nâng.
        let old = format!("{}.{}.{}", old_version.0, old_version.1, old_version.2);
        let rollback = current(
            directory.path(),
            &environment,
            &["rollback", "--to", &old, "--yes", "--accept-data-loss"],
        );
        assert!(rollback.status.success(), "new `rollback --to {old}`: {}", text(&rollback));
        let name = format!("autoxide-rollback-{}", uuid::Uuid::now_v7());
        let started =
            docker(&image, directory.path(), &old_environment, &["serve"], None, Some(&name));
        assert!(started.status.success(), "old `serve` after the rollback: {}", text(&started));
        let container = Container(name);
        let logs = || text(&Command::new("docker").args(["logs", &container.0]).output().unwrap());
        api.wait_ready(logs).await;
        let (access, _) = api.login().await;
        // Cùng nội dung như trước khi nâng; trừ bài viết bản mới đã sửa (lùi bản không lùi dữ liệu): nó mang tiêu đề mới.
        let mut problems = Vec::new();
        for (path, old) in paths.iter().zip(&before) {
            let answer = api.get(path, &access).await;
            assert_eq!(answer.status, 200, "old GET {path} after the rollback: {}", answer.body);
            if *path == entry {
                assert_eq!(answer.body["data"]["title"], "Published, then upgraded", "{path}");
            } else {
                contained(old, &answer.body, path, &mut problems);
            }
        }
        assert!(problems.is_empty(), "{} difference(s) after the rollback:\n{}", problems.len(), problems.join("\n"));
        drop(container);
    })
    .await
    .unwrap();
}
