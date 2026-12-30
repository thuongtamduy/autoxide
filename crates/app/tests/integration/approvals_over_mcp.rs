//! Tool chờ duyệt qua MCP với module `auth` THẬT: người đăng nhập bằng mật khẩu, API key của agent và client OAuth gọi tool
//! có permission rủi ro cao; chính người đó xác nhận lại rồi duyệt ở REST; gọi lại chạy đúng một lần. Các bài ở kernel dùng
//! `Principal` dựng tay, bài này giữ cho phần `auth` (phiên cũ, token, credential) khớp với chúng. Cả SQLite và Postgres.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::{Permission, Principal, Risk};
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use base64::Engine as _;
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, Query};
use serde_json::{Value, json};
use sha2::Digest as _;

const LEVER_DROP: Permission =
    Permission::new("lever.drop", "Drop it.").with_risk(Risk::Destructive);
const EMAIL: &str = "ada@example.com";
const PASSWORD: &str = "correct horse battery staple";
const PUBLIC: &str = "https://api.example.test";
const REDIRECT: &str = "http://127.0.0.1:51234/cb";
const PENDING: &str = "kernel.approval_pending";

/// `lever.drop`: tool khai rằng mọi lời gọi qua MCP chờ duyệt; đếm số lần chạy thật.
struct Lever(Arc<AtomicUsize>);

impl Module for Lever {
    fn manifest(&self) -> Manifest {
        Manifest::new("lever", "").permissions([LEVER_DROP])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let runs = self.0.clone();
        let drop_it = move |_: TenantContext, who: Principal, _: NoInput| {
            let runs = runs.clone();
            async move {
                // Như một service cẩn thận: tự hỏi lại quyền và lần xác nhận.
                who.require(&LEVER_DROP)?;
                who.require_fresh(&LEVER_DROP)?;
                Ok::<_, Error>(runs.fetch_add(1, Ordering::SeqCst) + 1)
            }
        };
        context.tools(vec![
            Tool::new("drop", "Drop it.", drop_it)
                .requires(LEVER_DROP)
                .destructive()
                .requires_approval_over_mcp(),
        ])
    }
}

/// App với `auth` thật và một quản trị viên, [`EMAIL`].
async fn app(test: &TestDatabase) -> (TestApp, Arc<AtomicUsize>) {
    let runs = Arc::new(AtomicUsize::new(0));
    let dir = std::env::temp_dir().join(format!("autoxide-lever-{}", uuid::Uuid::now_v7()));
    let app = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.display().to_string())
        .setting("AUTOXIDE_HTTP_PUBLIC_URL", PUBLIC)
        .setting("AUTOXIDE_SECRET_KEY", &autoxide_kernel::secret::random_token(32).unwrap())
        .setting("AUTOXIDE_AUTH_OAUTH_CONSENT_URL", "https://app.example.test/?request={token}")
        .setting("AUTOXIDE_AUTH_OAUTH_DYNAMIC_REGISTRATION", "true")
        .module(autoxide_mail::module())
        .module(autoxide_auth::module())
        .module(Lever(runs.clone()))
        .build()
        .await
        .unwrap();
    let account = NewAccount::new(EMAIL, "Ada").password(Some(PASSWORD.to_owned())).admin(true);
    let tenant = app.default_tenant();
    app.api::<dyn Accounts>().unwrap().create(&tenant, account).await.unwrap();
    // Role `admin` đòi MFA; bật TOTP phải chờ mã theo đồng hồ, mà bài này không nói về nó.
    set(&app, "auth_role", "requires_mfa", false).await;
    (app, runs)
}

/// Đặt cột `column` của mọi dòng ở `table`.
async fn set(app: &TestApp, table: &str, column: &str, value: impl Into<sea_orm::Value>) {
    let update = Query::update()
        .table(Alias::new(table.to_owned()))
        .value(Alias::new(column.to_owned()), Expr::val(value))
        .to_owned();
    assert!(app.database().write().execute(&update).await.unwrap().rows_affected() > 0);
}

/// Gọi REST; đòi mã `expect`, trả thân.
async fn rest(
    app: &TestApp,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
    expect: u16,
) -> Value {
    let mut request = app.request(method, &format!("/api/v1{path}"));
    if let Some(token) = token {
        request = request.token(token);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    assert_eq!(answer.status_code().as_u16(), expect, "{path}: {}", answer.text());
    answer.json()
}

async fn post(app: &TestApp, path: &str, token: Option<&str>, body: Value, expect: u16) -> Value {
    rest(app, Method::POST, path, token, Some(body), expect).await
}

fn text(body: &Value, pointer: &str) -> String {
    let found = body.pointer(pointer).and_then(Value::as_str);
    found.unwrap_or_else(|| panic!("no {pointer} in {body}")).to_owned()
}

async fn sign_in(app: &TestApp) -> Value {
    post(app, "/auth/login", None, json!({"email": EMAIL, "password": PASSWORD}), 200).await
}

/// Một phiên đăng nhập đã lâu: access token mang lần xác nhận từ một giờ trước.
async fn stale_session(app: &TestApp) -> String {
    let signed_in = sign_in(app).await;
    let old = Timestamp::now() - Duration::from_mins(60);
    set(app, "auth_refresh_token", "authenticated_at", old).await;
    let refresh = json!({"refresh_token": text(&signed_in, "/data/refresh_token")});
    text(&post(app, "/auth/refresh", None, refresh, 200).await, "/data/access_token")
}

/// Xác nhận lại bằng mật khẩu: access token mới của phiên và `reauth_token`.
async fn confirm(app: &TestApp, session: &str) -> (String, String) {
    let proof = json!({"method": "password", "password": PASSWORD});
    let confirmed = post(app, "/auth/me/reauth", Some(session), proof, 200).await;
    (text(&confirmed, "/data/access_token"), text(&confirmed, "/data/reauth_token"))
}

/// Gọi tool qua `/mcp`: `Ok` là dữ liệu, `Err` là thân lỗi.
async fn call(app: &TestApp, token: &str, name: &str, input: Value) -> Result<Value, Value> {
    let client = app.mcp(token).await.unwrap();
    let answer = client.call_tool(tool(name, input)).await.unwrap();
    let body = answer.structured_content.unwrap();
    if answer.is_error == Some(true) { Err(body) } else { Ok(body["data"].clone()) }
}

async fn drop_it(app: &TestApp, token: &str) -> Result<Value, Value> {
    call(app, token, "lever.drop", json!({})).await
}

/// `caller` (đã gọi được tool) xin; chính người đó, phiên `session` đã cũ, xác nhận lại rồi duyệt ngoài MCP; `caller` gọi
/// lại chạy đúng một lần, là lần chạy thứ `run`.
async fn asks_then_runs_once(
    app: &TestApp,
    runs: &AtomicUsize,
    caller: &str,
    session: &str,
    run: usize,
) {
    let asked = drop_it(app, caller).await.unwrap_err();
    assert_eq!(asked["code"], PENDING, "{asked}");
    let id = text(&asked, "/approval/id");
    let approve = format!("/kernel/approvals/{id}/approve");

    // Chương trình không tự duyệt: qua MCP dù mang phiên của người, và credential không phải phiên qua REST.
    let decision = json!({"id": id, "decision": "approve"});
    let refused = call(app, session, "kernel.decide_approval", decision).await.unwrap_err();
    assert_eq!(refused["code"], "kernel.approval_outside_mcp", "{refused}");
    // Phiên đã lâu: phải xác nhận lại trước khi duyệt.
    let refused = rest(app, Method::POST, &approve, Some(session), None, 401).await;
    assert_eq!(refused["code"], "step_up_required", "{refused}");
    assert_eq!(drop_it(app, caller).await.unwrap_err()["approval"]["id"], id.as_str());
    assert_eq!(runs.load(Ordering::SeqCst), run - 1);

    let (confirmed, _) = confirm(app, session).await;
    let approved = rest(app, Method::POST, &approve, Some(&confirmed), None, 200).await;
    assert_eq!(approved["data"]["status"], "approved", "{approved}");
    let (one, two) = tokio::join!(drop_it(app, caller), drop_it(app, caller));
    assert_eq!([&one, &two].iter().filter(|answer| answer.is_ok()).count(), 1, "{one:?} {two:?}");
    assert_eq!(runs.load(Ordering::SeqCst), run);
    assert_ne!(drop_it(app, caller).await.unwrap_err()["approval"]["id"], id.as_str());
    assert_eq!(runs.load(Ordering::SeqCst), run);
}

/// Client OAuth (đăng ký động, PKCE) được `session` cho phép dùng `lever.drop` ở `/mcp`: access token của nó.
async fn oauth_client(app: &TestApp, session: &str) -> String {
    let encoder = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let verifier = autoxide_kernel::secret::random_token(32).unwrap();
    let challenge = encoder.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let client = json!({"redirect_uris": ["http://127.0.0.1/cb"], "client_name": "Test client"});
    let client = text(&post(app, "/auth/oauth/register", None, client, 201).await, "/client_id");
    let resource = format!("{PUBLIC}/mcp");
    let query = |url: &str, name: &str| {
        let url = reqwest::Url::parse(url).unwrap();
        url.query_pairs().find(|(key, _)| key == name).unwrap().1.into_owned()
    };
    let form = |pairs: &[(&str, &str)]| {
        let url = reqwest::Url::parse_with_params("http://x/", pairs).unwrap();
        url.query().unwrap().to_owned()
    };
    let asks = form(&[
        ("response_type", "code"),
        ("client_id", &client),
        ("redirect_uri", REDIRECT),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", "xyz"),
        ("resource", &resource),
    ]);
    let answer = app.get(&format!("/api/v1/auth/oauth/authorize?{asks}")).send().await.unwrap();
    let request = query(answer.header("location"), "request");
    let (confirmed, proof) = confirm(app, session).await;
    let consent = json!({"permissions": ["lever.drop"], "reauth_token": proof});
    let path = format!("/auth/oauth/requests/{request}/approve");
    let approved = post(app, &path, Some(&confirmed), consent, 200).await;
    let exchange = form(&[
        ("grant_type", "authorization_code"),
        ("code", &query(&text(&approved, "/data/redirect_to"), "code")),
        ("code_verifier", &verifier),
        ("client_id", &client),
        ("redirect_uri", REDIRECT),
        ("resource", &resource),
    ]);
    let tokens = app
        .post("/api/v1/auth/oauth/token")
        .header("content-type", "application/x-www-form-urlencoded")
        .bytes(exchange)
        .unchecked()
        .send()
        .await
        .unwrap();
    text(&tokens.json(), "/access_token")
}

#[tokio::test]
async fn nguoi_that_duyet_ngoai_mcp_roi_lenh_chay_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, runs) = app(test).await;
        let session = stale_session(&app).await;

        // API key kiểu agent và client OAuth: không bao giờ tự xác nhận được, người duyệt xác nhận thay.
        let (_, proof) = confirm(&app, &session).await;
        let key = json!({
            "name": "agent", "kind": "agent", "permissions": ["lever.drop"], "reauth_token": proof,
        });
        let key = post(&app, "/auth/api-keys", Some(&session), key, 201).await;
        let key = text(&key, "/data/key");
        asks_then_runs_once(&app, &runs, &key, &session, 1).await;
        let client = oauth_client(&app, &session).await;
        asks_then_runs_once(&app, &runs, &client, &session, 2).await;

        // Phiên của chính người đó, dùng trong một ứng dụng MCP: phiên cũ thì phải xác nhận lại mới xin được; duyệt thì vẫn ở
        // ngoài MCP.
        let refused = drop_it(&app, &session).await.unwrap_err();
        assert_eq!(refused["code"], "step_up_required", "{refused}");
        let (confirmed, _) = confirm(&app, &session).await;
        asks_then_runs_once(&app, &runs, &confirmed, &session, 3).await;
    })
    .await
    .unwrap();
}
