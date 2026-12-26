//! Đồ dùng chung cho các luồng e2e "dùng được mọi thứ đã dựng":
//! dựng app với mọi module của binary và một quản trị viên có mọi permission của module, gọi REST và
//! tool MCP rồi đòi trả lời thành công kèm thông báo rõ khi hỏng.

use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase, tool};
use serde_json::Value;

/// Token của quản trị viên có mọi permission.
pub(crate) const ADMIN: &str = "admin";
/// "Token" của người gọi chưa đăng nhập: [`call`] không gửi `Authorization`.
pub(crate) const ANONYMOUS: &str = "";
/// ID của quản trị viên.
pub(crate) const ADMIN_ID: u128 = 0xad;

/// Permission của kernel (module nội bộ của kernel không nằm trong `modules::all()`).
const KERNEL_PERMISSIONS: &[&str] = &[
    "kernel.modules.read",
    "kernel.tenants.operate",
    "kernel.settings.manage",
    "kernel.tenants.read",
    "kernel.tenants.manage",
    "kernel.placements.read",
    "kernel.domains.manage",
    "kernel.tenants.move",
    "kernel.tenants.relocate",
    "kernel.relocations.request",
    "kernel.sandboxes.read",
    "kernel.sandboxes.manage",
    "kernel.data.export",
    "kernel.tenants.delete",
    "kernel.jobs.read",
    "kernel.jobs.manage",
    "kernel.devtools.read",
    "kernel.devtools.manage",
    "kernel.ops.read",
    "kernel.plans.read",
    "kernel.plans.manage",
    "kernel.usage.read",
];

/// Mọi permission: của mọi module trong binary và của kernel.
pub(crate) fn every_permission() -> Vec<String> {
    let mut names: Vec<String> = crate::modules::all()
        .iter()
        .flat_map(|module| {
            module
                .manifest()
                .declared_permissions()
                .iter()
                .map(|permission| permission.name().to_owned())
                .collect::<Vec<_>>()
        })
        .chain(KERNEL_PERMISSIONS.iter().map(|name| (*name).to_owned()))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Builder với mọi module của binary và quản trị viên [`ADMIN`]; `more` thêm người dùng hay cấu hình.
pub(crate) async fn app_with(
    test: &TestDatabase,
    more: impl FnOnce(TestAppBuilder<'_>) -> TestAppBuilder<'_>,
) -> TestApp {
    let permissions = every_permission();
    let permissions: Vec<&str> = permissions.iter().map(String::as_str).collect();
    let dir = std::env::temp_dir().join(format!("autoxide-usable-{}", uuid::Uuid::now_v7()));
    let builder = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .user(ADMIN, ADMIN_ID, &permissions);
    let mut builder = more(builder);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    builder.build().await.unwrap()
}

/// [`app_with`] không thêm gì.
pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    app_with(test, |builder| builder).await
}

/// Gọi `method path` (đường dẫn đầy đủ, vd `/api/v1/address/provinces`) với token `who` ([`ANONYMOUS`]: không
/// đăng nhập); trả mã và thân JSON (`Null` khi thân rỗng hay không phải JSON).
pub(crate) async fn call(
    app: &TestApp,
    method: &str,
    path: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, path);
    if who != ANONYMOUS {
        request = request.token(who);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = serde_json::from_slice(answer.body()).unwrap_or(Value::Null);
    (answer.status_code(), body)
}

/// Như [`call`] nhưng đòi mã `expect`; trả thân JSON.
pub(crate) async fn expect(
    app: &TestApp,
    method: &str,
    path: &str,
    who: &str,
    body: Option<Value>,
    expect: u16,
) -> Value {
    let (status, answer) = call(app, method, path, who, body).await;
    assert_eq!(status.as_u16(), expect, "{method} {path}: {answer}");
    answer
}

/// `GET path` của quản trị viên, đòi 200; trả thân JSON.
pub(crate) async fn get(app: &TestApp, path: &str) -> Value {
    expect(app, "GET", path, ADMIN, None, 200).await
}

/// Gọi tool MCP `name` bằng token `who`, đòi kết quả không lỗi; trả `data` của `structuredContent`
/// (đối tượng hay danh sách), hay cả `structuredContent` khi không có `data`.
pub(crate) async fn call_tool(app: &TestApp, who: &str, name: &str, arguments: Value) -> Value {
    let client = app.mcp(who).await.unwrap();
    let result = client.call_tool(tool(name, arguments)).await.unwrap_or_else(|error| {
        panic!("tool {name}: {error}");
    });
    assert_ne!(result.is_error, Some(true), "tool {name}: {:?}", result.content);
    let content = result.structured_content.unwrap_or(Value::Null);
    match content.get("data") {
        Some(data) => data.clone(),
        None => content,
    }
}

/// Tải một file nhỏ lên bằng tool MCP như một agent: `files.start_upload` cấp đích (link về chính API khi file lưu
/// trên ổ đĩa), agent tự `PUT` các byte, rồi `files.complete_upload`. Trả file.
pub(crate) async fn upload_by_tool(
    app: &TestApp,
    who: &str,
    name: &str,
    content_type: &str,
    content: &[u8],
) -> Value {
    let start =
        serde_json::json!({"name": name, "content_type": content_type, "size": content.len()});
    let started = call_tool(app, who, "files.start_upload", start).await;
    let id = serde_json::json!({"id": started["id"]});
    // Đích từng phần (cũng cho file một phần) và trạng thái lượt, qua tool như agent hỏi.
    let parts = call_tool(app, who, "files.list_upload_parts", id.clone()).await;
    assert_eq!(parts[0]["received"], false, "{parts}");
    let pending = call_tool(app, who, "files.get_upload", id.clone()).await;
    assert_eq!(pending["status"], "pending", "{pending}");
    let url = started["target"]["url"].as_str().unwrap_or_else(|| panic!("{started}"));
    let sent = app.put(url).bytes(content.to_vec()).send().await.unwrap();
    assert_eq!(sent.status_code(), StatusCode::OK, "{}", sent.text());
    let done =
        call_tool(app, who, "files.complete_upload", serde_json::json!({"id": started["id"]}))
            .await;
    assert_eq!(done["status"], "completed", "{done}");
    done["file"].clone()
}

/// Nạp dữ liệu tham chiếu đi kèm bản cài (đơn vị hành chính) như người vận hành chạy
/// `autoxide task address.import`.
pub(crate) async fn import_reference_data(app: &TestApp) {
    let tasks = app.modules().tasks().unwrap();
    for name in ["address.import"] {
        let (_, task) = tasks.iter().find(|(full, _)| full == name).unwrap();
        task.run(&task.parse(&[]).unwrap()).await.unwrap();
    }
}

/// ID trong `{"data": {"id": …}}`.
pub(crate) fn id(body: &Value) -> String {
    body["data"]["id"].as_str().unwrap_or_else(|| panic!("no data.id in {body}")).to_owned()
}

/// Số job mỗi module mà [`drain`] chạy cùng lúc trong một vòng.
pub(crate) const DRAIN_CONCURRENCY: u64 = 4;

/// Chạy event và job đang chờ tới khi hết (tối đa 20 vòng): như worker của `autoxide serve`.
///
/// Dừng khi không còn việc tới hạn NGAY: job tự hoãn (`Deferred`, vd lần gửi webhook hết chỗ gửi tới endpoint) sang
/// tương lai thì vẫn nằm lại, chưa chạy. Test cần mọi việc xong phải dựng app sao cho không job nào tự hoãn.
pub(crate) async fn drain(app: &TestApp) {
    let worker =
        app.modules().worker(DRAIN_CONCURRENCY).unwrap().blocked_delay(std::time::Duration::ZERO);
    let dispatcher = app.modules().dispatcher().unwrap();
    for _ in 0..20 {
        let events = dispatcher.run_once().await.unwrap();
        if worker.run_once().await.unwrap() + events == 0 {
            break;
        }
    }
}

/// App với đăng nhập thật của `auth` (không người dùng giả): tài khoản quản trị `admin@example.com`
/// (role `admin`, mọi permission) đã đăng nhập; thư được ghi thành file ở `mail_dir`.
pub(crate) struct RealApp {
    pub(crate) app: TestApp,
    /// Access token của quản trị viên.
    pub(crate) admin: String,
    /// Thư mục thư gửi đi (`AUTOXIDE_MAIL_FILE_DIR`).
    pub(crate) mail_dir: std::path::PathBuf,
}

/// Email và mật khẩu của quản trị viên ở [`RealApp`].
pub(crate) const ADMIN_EMAIL: &str = "admin@example.com";
pub(crate) const ADMIN_PASSWORD: &str = "correct horse battery staple";

/// [`RealApp`] với cấu hình thêm `settings`.
pub(crate) async fn real_app(test: &TestDatabase, settings: &[(&str, &str)]) -> RealApp {
    real_app_with(test, settings, |builder| builder).await
}

/// [`real_app`]; `more` chỉnh builder thêm (vd `multi_tenant()`).
pub(crate) async fn real_app_with(
    test: &TestDatabase,
    settings: &[(&str, &str)],
    more: impl FnOnce(TestAppBuilder<'_>) -> TestAppBuilder<'_>,
) -> RealApp {
    let dir = std::env::temp_dir().join(format!("autoxide-usable-{}", uuid::Uuid::now_v7()));
    let mail_dir = dir.join("mail");
    let mut builder = TestApp::builder(test)
        .setting("AUTOXIDE_FILES_DIR", &dir.join("files").display().to_string())
        .setting("AUTOXIDE_MAIL_FILE_DIR", &mail_dir.display().to_string());
    for (name, value) in settings {
        builder = builder.setting(name, value);
    }
    builder = more(builder);
    for module in crate::modules::all() {
        builder = builder.boxed_module(module);
    }
    let app = builder.build().await.unwrap();
    let admin = real_admin(&app).await;
    RealApp { app, admin, mail_dir }
}

/// Tạo quản trị viên THẬT của `auth` ([`ADMIN_EMAIL`], role `admin`) ở khách mặc định và đăng nhập; trả access
/// token. Dùng cả trong app có người dùng giả: việc chạy sau thay người yêu cầu (job, quy tắc tự động) tra họ ở `auth`, nên người
/// yêu cầu phải là tài khoản thật (token lạ với người dùng giả đi tiếp tới `auth`).
pub(crate) async fn real_admin(app: &TestApp) -> String {
    use autoxide_auth::api::{Accounts, NewAccount};
    use autoxide_kernel::tenancy::TenantContext;

    let account = NewAccount::new(ADMIN_EMAIL.to_owned(), "Admin".to_owned())
        .password(Some(ADMIN_PASSWORD.to_owned()))
        .admin(true);
    let tenant = TenantContext::default_on(app.database().clone());
    app.api::<dyn Accounts>().unwrap().create(&tenant, account).await.unwrap();
    admin_login_in(app, tenant.slug(), ADMIN_EMAIL, ADMIN_PASSWORD).await
}

/// Mã TOTP của `secret` (base32) tại thời điểm `unix` — như ứng dụng authenticator.
pub(crate) fn totp_code(secret: &str, unix: u64) -> String {
    use totp_rs::{Builder, Secret};
    let bytes = Secret::try_from_base32(secret).unwrap().as_bytes().to_vec();
    Builder::new().with_secret(bytes).build().unwrap().generate(unix).to_string()
}

fn unix_now() -> u64 {
    u64::try_from(autoxide_kernel::time::Timestamp::now().as_unix_seconds()).unwrap()
}

/// Bước thời gian TOTP (30 giây) của đồng hồ thật — cùng đồng hồ máy chủ dùng khi kiểm mã.
fn step_now() -> u64 {
    unix_now() / 30
}

/// Secret TOTP của một người dùng, kèm bước 30 giây của mã vừa dùng — như ứng dụng authenticator trên điện thoại.
///
/// Máy chủ nhận mã của bước S−1, S, S+1 (S: bước lúc nó kiểm) và không nhận lại bước đã dùng hay cũ hơn. Mã luôn lấy ở
/// bước `max(bước hiện tại, bước vừa dùng + 1)`, không bao giờ ở bước trước bước hiện tại: giữa lúc tính mã và lúc
/// máy chủ kiểm, đồng hồ có thể qua mốc 30 giây (máy tải nặng), khi đó S = bước hiện tại + 1 và mã của bước trước rơi
/// khỏi cửa sổ. Mã ở bước hiện tại hay bước kế thì vẫn trong cửa sổ, miễn một request xong dưới 30 giây. Vì vậy trong
/// một bước chỉ dùng được hai mã; mã thứ ba chờ sang bước sau ([`wait_for`](Self::wait_for)), như người thật chờ ứng
/// dụng ra mã mới — không phải thử lại.
pub(crate) struct Totp {
    secret: String,
    // `Mutex` chứ không `Cell`: future của test có thể phải `Send`, mà `Cell` không `Sync`.
    last_step: std::sync::Mutex<u64>,
}

impl Totp {
    /// Secret vừa nhận từ `POST /me/mfa/totp`, chưa dùng mã nào.
    pub(crate) fn new(secret: String) -> Self {
        Totp { secret, last_step: std::sync::Mutex::new(step_now() - 1) }
    }

    /// Secret (base32).
    pub(crate) fn secret(&self) -> &str {
        &self.secret
    }

    /// Chờ tới khi lấy được `codes` mã liền nhau mà mã nào cũng ở bước hiện tại hay bước kế.
    pub(crate) async fn wait_for(&self, codes: u64) {
        while *self.last_step.lock().unwrap() + codes > step_now() + 1 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }

    /// Mã cho lần dùng kế tiếp; lỗi nếu bước này đã dùng hết hai mã (gọi [`wait_for`](Self::wait_for) trước).
    pub(crate) fn code(&self) -> Result<String, String> {
        let now = step_now();
        let mut last = self.last_step.lock().unwrap();
        let step = now.max(*last + 1);
        if step > now + 1 {
            return Err(
                "more than two TOTP codes within 30 seconds; the server takes one per step"
                    .to_owned(),
            );
        }
        *last = step;
        Ok(totp_code(&self.secret, step * 30))
    }

    /// Mã cho lần dùng kế tiếp, chờ sang bước sau nếu cần.
    pub(crate) async fn next_code(&self) -> String {
        self.wait_for(1).await;
        self.code().unwrap()
    }
}

/// Quản trị viên vừa tạo (role `admin` đòi MFA) của khách `slug`, qua [`admin_sign_in`]; trả access token.
pub(crate) async fn admin_login_in(
    app: &TestApp,
    slug: &str,
    email: &str,
    password: &str,
) -> String {
    let post = async |path: &str, token: Option<&str>, body: serde_json::Value| {
        let mut request = app.post(path).header("autoxide-tenant", slug).json(body);
        if let Some(token) = token {
            request = request.token(token);
        }
        let answer = request.send().await.unwrap();
        (answer.status_code().as_u16(), answer.json())
    };
    admin_sign_in(post, email, password).await.0
}

/// Quản trị viên vừa tạo làm như người thật: đăng nhập bằng mật khẩu, bật TOTP (`POST /me/mfa/totp` rồi `/confirm`),
/// đăng nhập lại qua `POST /login/mfa`. `post(đường dẫn, access token, thân)` gửi một `POST` (trả mã trạng thái và thân
/// JSON) — cùng một luồng cho `TestApp` lẫn máy chủ dựng bằng `runtime::start`. Trả access token của phiên đã qua MFA
/// và TOTP của họ (cho lần đăng nhập sau: [`totp_sign_in`]).
pub(crate) async fn admin_sign_in(
    post: impl AsyncFn(&str, Option<&str>, serde_json::Value) -> (u16, serde_json::Value),
    email: &str,
    password: &str,
) -> (String, Totp) {
    let totp = turn_on_totp(&post, email, password).await;
    let token = totp_sign_in(post, email, password, &totp).await;
    (token, totp)
}

/// Đăng nhập `email` bằng mật khẩu (tài khoản chưa có MFA) rồi bật TOTP; trả [`Totp`] (đã dùng mã xác nhận).
pub(crate) async fn turn_on_totp(
    post: &impl AsyncFn(&str, Option<&str>, serde_json::Value) -> (u16, serde_json::Value),
    email: &str,
    password: &str,
) -> Totp {
    let body = serde_json::json!({"email": email, "password": password});
    let (status, signed_in) = post("/api/v1/auth/login", None, body).await;
    assert_eq!(status, 200, "login {email}: {signed_in}");
    let token = signed_in["data"]["access_token"].as_str().unwrap().to_owned();
    let body = serde_json::json!({"current_password": password});
    let (status, setup) = post("/api/v1/auth/me/mfa/totp", Some(&token), body).await;
    assert_eq!(status, 200, "turn on TOTP for {email}: {setup}");
    let totp = Totp::new(setup["data"]["secret"].as_str().unwrap().to_owned());
    let body = serde_json::json!({"code": totp.next_code().await});
    let (status, on) = post("/api/v1/auth/me/mfa/totp/confirm", Some(&token), body).await;
    assert_eq!(status, 200, "confirm TOTP for {email}: {on}");
    totp
}

/// Đăng nhập tài khoản đã bật TOTP: `POST /login` (202, `mfa_token`) rồi `POST /login/mfa` với mã kế tiếp của `totp`.
/// Trả access token.
pub(crate) async fn totp_sign_in(
    post: impl AsyncFn(&str, Option<&str>, serde_json::Value) -> (u16, serde_json::Value),
    email: &str,
    password: &str,
    totp: &Totp,
) -> String {
    let body = serde_json::json!({"email": email, "password": password});
    let (status, challenge) = post("/api/v1/auth/login", None, body).await;
    assert_eq!(status, 202, "login {email}: {challenge}");
    let body = serde_json::json!({
        "mfa_token": challenge["data"]["mfa_token"],
        "code": totp.next_code().await,
    });
    let (status, signed_in) = post("/api/v1/auth/login/mfa", None, body).await;
    assert_eq!(status, 200, "login {email} with TOTP: {signed_in}");
    signed_in["data"]["access_token"].as_str().unwrap().to_owned()
}

/// Đăng nhập bằng mật khẩu vào khách `slug`, nói rõ khách bằng header `Autoxide-Tenant` như client
/// thật làm ở chế độ nhiều khách; trả access token.
pub(crate) async fn login_in(app: &TestApp, slug: &str, email: &str, password: &str) -> String {
    let body = serde_json::json!({"email": email, "password": password});
    let answer = app
        .post("/api/v1/auth/login")
        .header("autoxide-tenant", slug)
        .json(body)
        .send()
        .await
        .unwrap();
    let json = answer.json();
    assert_eq!(answer.status_code(), StatusCode::OK, "login {email}: {json}");
    json["data"]["access_token"].as_str().unwrap().to_owned()
}

/// Chủ (role `admin`) của khách `slug` đã khai bằng `.tenant(slug)`: tạo tài khoản như lệnh
/// `autoxide user create`, đăng nhập; trả access token.
pub(crate) async fn owner_of(app: &TestApp, slug: &str) -> String {
    use autoxide_auth::api::{Accounts, NewAccount};

    let tenant = app.tenant(slug).await.unwrap();
    let email = format!("owner@{slug}.example");
    let account = NewAccount::new(email.clone(), "Owner".to_owned())
        .password(Some(ADMIN_PASSWORD.to_owned()))
        .admin(true);
    app.api::<dyn Accounts>().unwrap().create(&tenant, account).await.unwrap();
    admin_login_in(app, slug, &email, ADMIN_PASSWORD).await
}

/// Nội dung mọi thư đã gửi tới `to` (cũ trước), đọc từ thư mục thư.
pub(crate) fn mails_to(mail_dir: &std::path::Path, to: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(mail_dir) else {
        return Vec::new();
    };
    let mut files: Vec<std::path::PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter(|text| text.lines().any(|line| line.starts_with("To:") && line.contains(to)))
        .collect()
}

/// Giá trị của tham số `name=` đầu tiên trong một thư (vd token trong link), bỏ phần mã hoá dòng.
pub(crate) fn mail_param(mail: &str, name: &str) -> String {
    let joined = mail.replace("=\r\n", "").replace("=\n", "").replace("=3D", "=");
    let start =
        joined.find(&format!("{name}=")).unwrap_or_else(|| panic!("no `{name}=` in mail:\n{mail}"))
            + name.len()
            + 1;
    joined[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
        .collect()
}

/// Đưa đồng hồ của `test` tới sáng thứ Sáu (giờ Việt Nam) sắp tới. Gọi trước khi dựng app.
///
/// Yêu cầu về dữ liệu cá nhân phải phản hồi trong hai ngày làm việc và được nhắc trước 48 giờ: ghi từ Chủ nhật tới thứ Tư thì được nhắc ngay,
/// ghi thứ Sáu thì chưa. Test đếm thông báo không được phụ thuộc ngày máy chạy nó.
pub(crate) fn on_a_friday(test: &autoxide_testkit::TestDatabase) {
    use autoxide_kernel::time::{Duration, Timestamp, Weekday};
    let friday_morning = || {
        let vietnam = Timestamp::now() + Duration::from_hours(7);
        let hour = vietnam.as_unix_seconds().rem_euclid(86_400) / 3600;
        vietnam.date_utc().day_of_week() == Weekday::Friday && (8..11).contains(&hour)
    };
    while !friday_morning() {
        test.clock().advance(Duration::from_hours(1));
    }
}
