//! Test nâng cấp từ bản phát hành trước.
//!
//! Bản cũ chạy bằng image Docker của nó (`TEST_UPGRADE_IMAGE`), ghi dữ liệu mẫu qua API thật, dừng
//! êm; rồi bản hiện tại (binary vừa build) chạy trên **cùng database và cùng thư mục dữ liệu**:
//! `backup`, `upgrade`, `doctor`, `serve`, đọc lại mọi bản ghi, dùng lại token cũ, ghi thêm vài thứ, chạy
//! một `task`, rồi `rollback --to <bản cũ>` và bản cũ chạy lại.
//!
//! Dữ liệu mẫu chỉ nằm ở module bản hiện tại còn có (`auth`, `files`, `webhooks`, `organizations`). Bản cũ có thể có
//! module mà bản này đã bỏ (từ 09/12/2026 core chỉ giữ module nền): bảng của chúng còn trong database, và bản này phải
//! nâng, phục vụ, lùi mà không chạm vào chúng (`leftover_tables`).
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
// Bảng sót lại của module đã bỏ, module có dữ liệu mà không được chọn.
mod modules;
use autoxide_kernel::config::DatabaseBackend;
use modules::{
    RETIRED, assert_leftovers_untouched, assert_unselected_module_blocks, current_modules, execute,
    leftover_tables, with_modules,
};
use serde_json::{Value, json};

const IMAGE_VARIABLE: &str = "TEST_UPGRADE_IMAGE";
const EMAIL: &str = "admin@example.com";
const PASSWORD: &str = "correct horse battery staple";
/// Nội dung file mẫu của module `files`: vài byte nhị phân (không phải UTF-8), để so từng byte sau khi nâng.
const CONTENT: &[u8] = b"\x89autoxide upgrade sample\x00\xff\r\n";
/// Access token bản cũ cấp phải còn dùng được ở bản mới (từ 0.0.1 token đã mang `sid`): người dùng không bị đăng
/// xuất vì nâng cấp. Trả lại chính token đó.
async fn access_after_upgrade(api: &Api, old: &str) -> String {
    let probe = api.get("/api/v1/auth/me", old).await;
    assert_eq!(probe.status, 200, "old access token after the upgrade: {}", probe.body);
    old.to_owned()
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
/// dùng được). Không đặt `AUTOXIDE_MODULES`: module mẫu đều thuộc `official` ở cả hai bản.
fn environment(database_url: &str, port: u16) -> Vec<(String, String)> {
    [
        ("DATABASE_URL", database_url.to_owned()),
        // Không phải secret thật: chỉ sống trong lần chạy test này.
        ("AUTOXIDE_AUTH_TOKEN_SECRET", "upgrade-test-".repeat(4)),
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
    /// Secret TOTP của quản trị viên (bật sau khi nâng: role `admin` đòi MFA từ `auth/m0011`) và bước 30 giây của mã
    /// vừa dùng — máy chủ không nhận lại mã của bước đã dùng.
    totp: std::sync::Mutex<Option<(String, u64)>>,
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
        Api {
            http: reqwest::Client::new(),
            base: format!("http://127.0.0.1:{port}"),
            totp: std::sync::Mutex::new(None),
        }
    }

    /// Mã TOTP cho lần dùng kế tiếp: bước hiện tại, hay bước sau bước vừa dùng (máy chủ nhận lệch một bước).
    fn totp_code(&self) -> String {
        let mut totp = self.totp.lock().unwrap();
        let (secret, last) = totp.as_mut().expect("two-step sign-in is not on yet");
        let now =
            u64::try_from(autoxide_kernel::time::Timestamp::now().as_unix_seconds()).unwrap() / 30;
        let step = now.max(*last + 1);
        assert!(step <= now + 1, "more than two TOTP codes within 30 seconds");
        *last = step;
        let bytes = totp_rs::Secret::try_from_base32(secret.as_str()).unwrap().as_bytes().to_vec();
        totp_rs::Builder::new().with_secret(bytes).build().unwrap().generate(step * 30).to_string()
    }

    /// Bật TOTP cho quản trị viên đang cầm `token` (`POST /me/mfa/totp` rồi `/confirm`), như người thật sau khi nâng:
    /// role `admin` đòi MFA. Mã xác nhận ở bước 30 giây trước, để lần đăng nhập ngay sau dùng được mã bước hiện tại.
    async fn turn_on_totp(&self, token: &str) {
        let setup = self
            .post("/api/v1/auth/me/mfa/totp", Some(token), json!({"current_password": PASSWORD}))
            .await;
        assert_eq!(setup.status, 200, "turn on TOTP: {}", setup.body);
        let secret = setup.body["data"]["secret"].as_str().unwrap().to_owned();
        let now =
            u64::try_from(autoxide_kernel::time::Timestamp::now().as_unix_seconds()).unwrap() / 30;
        *self.totp.lock().unwrap() = Some((secret, now - 2));
        let code = {
            let mut totp = self.totp.lock().unwrap();
            let (secret, last) = totp.as_mut().unwrap();
            *last = now - 1;
            let bytes =
                totp_rs::Secret::try_from_base32(secret.as_str()).unwrap().as_bytes().to_vec();
            totp_rs::Builder::new()
                .with_secret(bytes)
                .build()
                .unwrap()
                .generate((now - 1) * 30)
                .to_string()
        };
        let confirmed =
            self.post("/api/v1/auth/me/mfa/totp/confirm", Some(token), json!({"code": code})).await;
        assert_eq!(confirmed.status, 200, "confirm TOTP: {}", confirmed.body);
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
        // Sau khi bật TOTP: bước hai `POST /login/mfa`.
        let login = if login.status == 202 {
            let body =
                json!({"mfa_token": login.body["data"]["mfa_token"], "code": self.totp_code()});
            self.post("/api/v1/auth/login/mfa", None, body).await
        } else {
            login
        };
        assert_eq!(login.status, 200, "{}", login.body);
        let data = &login.body["data"];
        (
            data["access_token"].as_str().unwrap().to_owned(),
            data["refresh_token"].as_str().unwrap().to_owned(),
        )
    }

    /// Tải `content` lên module `files`. Trả ID. Bản này: một đường chung — bắt đầu lượt, PUT nội dung tới đích được
    /// cấp (link về chính máy chủ khi lưu trên ổ đĩa, không cần đăng nhập), hoàn tất. Bản cũ chưa có đường đó (bắt đầu
    /// lượt trả 4xx) thì nhận nội dung thô ở `POST /api/v1/files?name=`.
    async fn upload_file(&self, token: &str, name: &str, content: &[u8]) -> String {
        let start = json!({"name": name, "content_type": "application/octet-stream", "size": content.len()});
        let started = self.post("/api/v1/files/uploads", Some(token), start).await;
        if started.status != 201 {
            let created = self
                .call(
                    "POST",
                    &format!("/api/v1/files?name={name}"),
                    Some(token),
                    &[],
                    Some(Body::Bytes("application/octet-stream", content.to_vec())),
                )
                .await;
            assert_eq!(created.status, 201, "upload {name}: {}", created.body);
            return created.body["data"]["id"].as_str().unwrap().to_owned();
        }
        let id = started.body["data"]["id"].as_str().unwrap().to_owned();
        let url = started.body["data"]["target"]["url"].as_str().unwrap();
        let path = url.strip_prefix(&self.base).unwrap_or(url).to_owned();
        let sent = self
            .call(
                "PUT",
                &path,
                None,
                &[],
                Some(Body::Bytes("application/octet-stream", content.to_vec())),
            )
            .await;
        assert_eq!(sent.status, 200, "send {name}: {}", sent.body);
        let done = self
            .call("POST", &format!("/api/v1/files/uploads/{id}/complete"), Some(token), &[], None)
            .await;
        assert_eq!(done.status, 200, "complete {name}: {}", done.body);
        id
    }

    /// Nội dung một file (`GET /api/v1/files/{id}/content`): trạng thái và các byte, không đọc thành JSON.
    async fn download(&self, id: &str, token: &str) -> (u16, Vec<u8>) {
        let response = self
            .http
            .get(format!("{}/api/v1/files/{id}/content", self.base))
            .header("authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        (status, response.bytes().await.unwrap().to_vec())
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

/// Dữ liệu mẫu bản cũ ghi: đường dẫn để đọc lại, role sẽ sửa sau khi nâng, file có nội dung để so.
struct Sample {
    paths: Vec<String>,
    role: String,
    file: String,
}

/// Ghi dữ liệu mẫu qua API của bản cũ, chỉ ở module bản hiện tại còn có.
async fn write_sample(api: &Api, token: &str) -> Sample {
    let mut paths = Vec::new();
    let created = |answer: Answer, what: &str| -> String {
        assert_eq!(answer.status, 201, "{what}: {}", answer.body);
        answer.body["data"]["id"].as_str().unwrap().to_owned()
    };

    let role = api
        .post(
            "/api/v1/auth/roles",
            Some(token),
            json!({"name": "editor", "description": "Reads the user list.", "permissions": ["auth.users.read"]}),
        )
        .await;
    let role = format!("/api/v1/auth/roles/{}", created(role, "role"));
    paths.push(role.clone());

    let file = api.upload_file(token, "sample.bin", CONTENT).await;
    paths.push(format!("/api/v1/files/{file}"));

    // Event có ở mọi bản mà test không bao giờ gây ra: endpoint không nhận lần gửi nào trong lúc test.
    let webhook = api
        .post(
            "/api/v1/webhooks",
            Some(token),
            json!({"url": "https://example.com/hook", "events": ["auth.user_deleted"]}),
        )
        .await;
    paths.push(format!("/api/v1/webhooks/{}", created(webhook, "webhook")));

    // Module `organizations`: một loại nút và một nút dưới nút gốc của khách.
    let kind = api
        .post(
            "/api/v1/organizations/unit-types",
            Some(token),
            json!({"code": "store", "name": "Store"}),
        )
        .await;
    assert_eq!(kind.status, 201, "unit type: {}", kind.body);
    let units = api.get("/api/v1/organizations/units", token).await;
    assert_eq!(units.status, 200, "units: {}", units.body);
    let root = units.body["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|unit| unit["unit_type"] == "tenant")
        .unwrap_or_else(|| panic!("the tenant's root unit: {}", units.body))["id"]
        .clone();
    let unit = api
        .post(
            "/api/v1/organizations/units",
            Some(token),
            json!({"parent_id": root, "unit_type": "store", "name": "Store 1", "code": "s1"}),
        )
        .await;
    paths.push(format!("/api/v1/organizations/units/{}", created(unit, "unit")));
    Sample { paths, role, file }
}

/// Đường dẫn database trên máy (SQLite: file trong `directory`, đọc ghi, không tạo mới).
fn on_host(directory: &Path, url: &str) -> String {
    match url.strip_prefix("sqlite://") {
        Some(path) => format!(
            "sqlite://{}?mode=rw",
            directory.join(path.split('?').next().unwrap()).display()
        ),
        None => url.to_owned(),
    }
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
        let host_url = on_host(directory.path(), &database_url);
        let port = free_port();
        let environment = environment(&database_url, port);
        let api = Api::new(port);

        // --- bản cũ ---
        let version = docker(&image, directory.path(), &environment, &["--version"], None, None);
        assert!(version.status.success(), "{}", text(&version));
        let old_version = parse_version(String::from_utf8_lossy(&version.stdout).trim());
        let old_environment = environment.clone();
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
                json!({"name": "agent", "permissions": ["auth.users.read"], "current_password": PASSWORD}),
            )
            .await;
        assert_eq!(key.status, 201, "api key: {}", key.body);
        let api_key = key.body["data"]["key"].as_str().unwrap().to_owned();
        let sample = write_sample(&api, &access).await;
        let paths = &sample.paths;
        let mut before = Vec::new();
        for path in paths {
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

        // --- bảng của module binary hiện tại không có ---
        // Bản cũ có thể còn module bản này đã bỏ (bảng của chúng nằm lại trong database); thêm một module "đã bỏ" tự
        // tạo để kịch bản luôn có dữ liệu. Binary hiện tại không biết chúng: để nguyên từ `upgrade` tới `rollback`.
        execute(
            &host_url,
            &[
                "CREATE TABLE retired_items (id VARCHAR(36) PRIMARY KEY, name VARCHAR(100) NOT NULL)",
                "INSERT INTO retired_items (id, name) VALUES ('01890000-0000-7000-8000-000000000001', 'kept')",
                "CREATE TABLE retired_migrations (name VARCHAR(100) PRIMARY KEY)",
                "INSERT INTO retired_migrations (name) VALUES ('m0001_create_items')",
            ],
        )
        .await;
        let modules = current_modules(directory.path(), &environment);
        let known: Vec<String> =
            modules.iter().map(|module| module["name"].as_str().unwrap().to_owned()).collect();
        let leftovers = leftover_tables(&host_url, &known).await;
        eprintln!("{} table(s) of modules the current binary does not have", leftovers.len());
        for table in RETIRED {
            assert!(
                leftovers.iter().any(|(name, count)| name == table && *count == Some(1)),
                "{table} is a leftover table with one row: {leftovers:?}"
            );
        }

        // --- backup trước khi nâng ---
        // Binary mới backup database còn ở bản cũ: không đòi migrate trước, giữ đúng schema nguồn. Bản cũ phải
        // restore được bản backup đó vào một database trống — đường quay về khi nâng cấp hỏng.
        // Bảng có dữ liệu của module đã bỏ không chép được (không có migration dựng lại): mặc định `backup` dừng, kể
        // tên bảng và cách đi tiếp; người nâng cấp chọn `--leave-out-unowned` (bảng vẫn nằm nguyên trong database
        // nguồn, `backup.json` ghi nó bị bỏ lại).
        let refused = current(directory.path(), &environment, &["backup", "data/refused"]);
        assert!(!refused.status.success(), "new `backup` must stop on unowned tables: {}", text(&refused));
        let refusal = text(&refused);
        assert!(
            refusal.contains("retired_items (1 rows)") && refusal.contains("--leave-out-unowned"),
            "the refusal names the table and the way on: {refusal}"
        );
        assert!(!directory.path().join("data/refused/backup.json").exists(), "a refused backup is no backup");
        let backup = current(
            directory.path(),
            &environment,
            &["backup", "data/before-upgrade", "--leave-out-unowned"],
        );
        assert!(backup.status.success(), "new `backup` before migrating: {}", text(&backup));
        let manifest: Value = serde_json::from_slice(
            &std::fs::read(directory.path().join("data/before-upgrade/backup.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            manifest["left_out"],
            json!([{"table": "retired_items", "rows": 1}]),
            "the backup lists the table it left out"
        );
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
        // Dữ liệu thật có mặt sau restore, không chỉ mã thoát: cùng số dòng ở các bảng của dữ liệu mẫu.
        for table in ["auth_user", "auth_role", "files_file", "webhooks_endpoint"] {
            let source = rows(&host_url, table).await;
            let copy = rows(&on_host(directory.path(), &restored_url), table).await;
            assert_eq!(copy, source, "`{table}` after the old release restored the backup");
            assert!(source.is_some_and(|count| count > 0), "`{table}` has no rows to compare");
        }

        // --- bản hiện tại, cùng database ---
        // Nâng bằng `autoxide upgrade` với một lựa chọn module bỏ sót `webhooks`. `--no-backup`: bản sao
        // lưu đã làm ở trên.
        let selected: Vec<&str> = modules
            .iter()
            .filter(|module| module["enabled"] == true && module["name"] != "webhooks")
            .map(|module| module["name"].as_str().unwrap())
            .collect();
        let left_out = with_modules(&environment, &selected.join(","));
        let upgraded = current(directory.path(), &left_out, &["upgrade", "--no-backup", "--json"]);
        assert!(upgraded.status.success(), "new `upgrade`: {}", text(&upgraded));
        let upgraded: Value = serde_json::from_slice(&upgraded.stdout).unwrap();
        assert!(matches!(upgraded["outcome"].as_str(), Some("done" | "up_to_date")), "{upgraded}");
        let setting = assert_unselected_module_blocks(directory.path(), &environment, &left_out);
        // Như người nâng cấp: thêm đúng dòng `doctor` đưa rồi chạy tiếp, `doctor` xanh.
        let environment = with_modules(&environment, &setting);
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

        // Access token do bản cũ cấp vẫn dùng được ở bản mới.
        let old_access = access;
        let access = access_after_upgrade(&api, &old_access).await;
        // Role `admin` đòi MFA từ bản này (`auth/m0011`): quản trị viên chưa bật thì chưa có quyền, bật xong thì token cũ
        // dùng lại được ngay.
        let refused = api.get("/api/v1/auth/roles", &access).await;
        assert_eq!(refused.status, 403, "admin without two-step sign-in: {}", refused.body);
        assert_eq!(refused.body["code"], "mfa_enrollment_required", "{}", refused.body);
        api.turn_on_totp(&access).await;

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
        // Nội dung file bản cũ lưu (thư mục dữ liệu chung) tải về được, đúng từng byte.
        assert_eq!(api.download(&sample.file, &access).await, (200, CONTENT.to_vec()), "the old file");
        // Mọi role đọc được, kể cả `admin` dựng sẵn của bản cũ.
        let roles = api.get("/api/v1/auth/roles", &access).await;
        assert_eq!(roles.status, 200, "roles after the upgrade: {}", roles.body);

        // Token cũ còn dùng được: access token, refresh token, API key, mật khẩu.
        let refreshed = api.post("/api/v1/auth/refresh", None, json!({"refresh_token": refresh})).await;
        assert_eq!(refreshed.status, 200, "old refresh token: {}", refreshed.body);
        let listed = api.get("/api/v1/auth/users", &api_key).await;
        assert_eq!(listed.status, 200, "old API key: {}", listed.body);
        let (access, _) = api.login().await;

        // Vài lệnh ghi trên dữ liệu cũ và mới.
        let read = api.get(&sample.role, &access).await;
        let etag = read.etag.unwrap();
        let edited = api
            .call(
                "PUT",
                &sample.role,
                Some(&access),
                &[("if-match", &etag)],
                Some(Body::Json(json!({"name": "editor", "description": "Changed after the upgrade.",
                                       "permissions": ["auth.users.read"]}))),
            )
            .await;
        assert_eq!(edited.status, 200, "edit: {}", edited.body);
        assert_eq!(edited.body["data"]["description"], "Changed after the upgrade.");
        api.upload_file(&access, "after.bin", CONTENT).await;
        let role = api
            .post("/api/v1/auth/roles", Some(&access), json!({"name": "reviewer", "permissions": ["auth.users.read"]}))
            .await;
        assert_eq!(role.status, 201, "role: {}", role.body);
        drop(server);

        // Lệnh `task` khởi động mọi module trên database đã nâng rồi chạy lệnh bảo trì của một module (không đổi gì;
        // chưa cấu hình nơi lưu checkpoint thì nó chỉ báo vậy).
        let task = current(directory.path(), &environment, &["task", "audit.verify_anchors"]);
        assert!(task.status.success(), "new `task audit.verify_anchors`: {}", text(&task));
        assert_leftovers_untouched(&host_url, &known, &leftovers, "after the upgrade").await;

        // --- lùi về bản cũ ---
        // Binary mới gỡ migration mà bản cũ không có; bản cũ phải khởi động lại trên đúng database đó và đọc lại dữ
        // liệu đã ghi trước khi nâng.
        let old = format!("{}.{}.{}", old_version.0, old_version.1, old_version.2);
        let rollback = current(
            directory.path(),
            &environment,
            &["rollback", "--to", &old, "--yes", "--accept-data-loss"],
        );
        assert!(rollback.status.success(), "new `rollback --to {old}`: {}", text(&rollback));
        assert_leftovers_untouched(&host_url, &known, &leftovers, "after the rollback").await;
        let name = format!("autoxide-rollback-{}", uuid::Uuid::now_v7());
        let started =
            docker(&image, directory.path(), &old_environment, &["serve"], None, Some(&name));
        assert!(started.status.success(), "old `serve` after the rollback: {}", text(&started));
        let container = Container(name);
        let logs = || text(&Command::new("docker").args(["logs", &container.0]).output().unwrap());
        api.wait_ready(logs).await;
        let (access, _) = api.login().await;
        // Cùng nội dung như trước khi nâng; trừ role bản mới đã sửa (lùi bản không lùi dữ liệu): nó mang mô tả mới.
        let mut problems = Vec::new();
        for (path, old) in paths.iter().zip(&before) {
            let answer = api.get(path, &access).await;
            assert_eq!(answer.status, 200, "old GET {path} after the rollback: {}", answer.body);
            if *path == sample.role {
                assert_eq!(answer.body["data"]["description"], "Changed after the upgrade.", "{path}");
            } else {
                contained(old, &answer.body, path, &mut problems);
            }
        }
        assert!(problems.is_empty(), "{} difference(s) after the rollback:\n{}", problems.len(), problems.join("\n"));
        assert_eq!(api.download(&sample.file, &access).await, (200, CONTENT.to_vec()), "the file after the rollback");
        drop(container);
    })
    .await
    .unwrap();
}
