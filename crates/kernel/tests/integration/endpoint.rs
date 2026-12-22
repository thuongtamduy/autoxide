//! Lớp HTTP của kernel (`#[endpoint]`, `routes!`): ba cách khai ai được gọi qua được lint
//! của tài liệu, phần mở rộng của tác giả không làm mất `x-permissions`, `approval` sinh `x-approval`, và gate ép đăng
//! nhập cho `signed_in` kể cả khi handler không nhận `Principal`.

use autoxide_kernel::access::Permission;
use autoxide_kernel::http::{NoContent, Params, Query, Routes, ValidJson, Validate, endpoint};
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::Module;
use autoxide_kernel::routes;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};

const PROBE_READ: Permission = Permission::new("probe.read", "Read probes.");
const PROBE_WRITE: Permission = Permission::new("probe.write", "Change probes.");

/// Ping, open to anyone.
#[endpoint(get, path = "/ping", public, responses((status = 200, description = "Alive.", body = String)))]
async fn ping() -> &'static str {
    "pong"
}

/// Who is calling; any signed-in caller. The handler does not take a `Principal`: the kernel checks sign-in.
#[endpoint(get, path = "/me", signed_in, responses((status = 200, description = "Signed in.", body = String)))]
async fn me() -> &'static str {
    "me"
}

/// Read a probe; needs `probe.read`.
#[endpoint(get, path = "/read", permission = "probe.read", responses((status = 200, description = "Read.", body = String)))]
async fn read() -> &'static str {
    "read"
}

/// Delete a probe; needs `probe.write` or `probe.read`. End users pass; an AI agent's call waits for approval.
#[endpoint(
    delete,
    path = "/item",
    permission = ["probe.write", "probe.read"],
    approval = "agent",
    extensions(("x-end-users" = json!(true))),
    responses((status = 204, description = "Deleted."))
)]
async fn remove() -> NoContent {
    NoContent
}

/// Trace the probe; any signed-in caller. The handler does not take a `Principal`.
#[endpoint(trace, path = "/opts", signed_in, responses((status = 200, description = "Options.", body = String)))]
async fn opts() -> &'static str {
    "opts"
}

/// Nested route.
#[endpoint(get, path = "/", public, responses((status = 200, description = "Nested.", body = String)))]
async fn nested() -> &'static str {
    "nested"
}

struct Probe;

impl Module for Probe {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([PROBE_READ, PROBE_WRITE])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.routes({
            let first: Routes = routes![ping, me];
            first.merge(routes![read, remove, opts]).nest("/inner", routes![nested])
        })?;
        Ok(())
    }
}

fn extension(app: &TestApp, path: &str, method: &str, name: &str) -> Option<serde_json::Value> {
    let document = serde_json::to_value(app.openapi()).unwrap();
    document["paths"][path][method].get(name).cloned()
}

#[tokio::test]
async fn ba_cach_khai_qua_lint_va_phan_mo_rong_khong_mat() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Probe).build().await.unwrap();
        assert_eq!(autoxide_kernel::unstable::http::lint(app.openapi()), Vec::<String>::new());

        let public = extension(&app, "/api/v1/probe/ping", "get", "x-public");
        assert_eq!(public, Some(serde_json::json!(true)));
        let signed_in = extension(&app, "/api/v1/probe/me", "get", "x-permissions");
        assert_eq!(signed_in, Some(serde_json::json!([])));
        // `x-end-users` của tác giả đứng cạnh `x-permissions` và `x-approval` do macro sinh: không mục nào mất.
        let at = |name| extension(&app, "/api/v1/probe/item", "delete", name);
        assert_eq!(at("x-permissions"), Some(serde_json::json!(["probe.write", "probe.read"])));
        assert_eq!(at("x-end-users"), Some(serde_json::json!(true)));
        assert_eq!(at("x-approval"), Some(serde_json::json!("agent")));
        // `merge` và `nest` của `Routes`.
        assert!(extension(&app, "/api/v1/probe/inner", "get", "x-public").is_some());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn signed_in_bi_ep_dang_nhap_du_handler_khong_nhan_principal() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ada", 1, &[]).module(Probe).build().await.unwrap();
        let anonymous = app.get("/api/v1/probe/me").send().await.unwrap();
        assert_eq!(anonymous.status_code(), StatusCode::UNAUTHORIZED);
        let signed_in = app.get("/api/v1/probe/me").token("ada").send().await.unwrap();
        assert_eq!(signed_in.status_code(), StatusCode::OK);
        let public = app.get("/api/v1/probe/ping").send().await.unwrap();
        assert_eq!(public.status_code(), StatusCode::OK);
        // Gate phủ mọi method mà tài liệu khai, kể cả `TRACE`: không token thì 401.
        let trace = app
            .request(
                autoxide_testkit::http::Method::from_name("TRACE").unwrap(),
                "/api/v1/probe/opts",
            )
            .send()
            .await
            .unwrap();
        assert_eq!(trace.status_code(), StatusCode::UNAUTHORIZED);
        let trace = app
            .request(
                autoxide_testkit::http::Method::from_name("TRACE").unwrap(),
                "/api/v1/probe/opts",
            )
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(trace.status_code(), StatusCode::OK);
        // Đăng nhập mà thiếu permission: 403 trước khi tới handler.
        let denied = app.get("/api/v1/probe/read").token("ada").send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// List things; needs `probe.read`. The handler does not take a `Principal`: only the gate protects it.
#[endpoint(get, path = "/things", permission = "probe.read", responses((status = 200, description = "Things.", body = String)))]
async fn list_things() -> &'static str {
    "things"
}

/// Create a thing; needs `probe.write`.
#[endpoint(post, path = "/", permission = "probe.write", responses((status = 201, description = "Created.", body = String)))]
async fn create_thing() -> &'static str {
    "created"
}

/// `nest` lên một path đã có operation khác method.
struct Nester;

impl Module for Nester {
    fn manifest(&self) -> Manifest {
        Manifest::new("probe", "").permissions([PROBE_READ, PROBE_WRITE])
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.routes({
            let list: Routes = routes![list_things];
            list.nest("/things", routes![create_thing])
        })?;
        Ok(())
    }
}

/// `Routes::nest` lên path đã có: tài liệu giữ CẢ hai operation (không thay mục path), nên gate có luật cho cả hai.
#[tokio::test]
async fn nest_len_path_da_co_giu_ca_hai_operation() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ada", 1, &[]).module(Nester).build().await.unwrap();
        let document = serde_json::to_value(app.openapi()).unwrap();
        let item = &document["paths"]["/api/v1/probe/things"];
        assert!(item.get("get").is_some() && item.get("post").is_some(), "{item}");
        for method in ["GET", "POST"] {
            let request = |token: Option<&str>| {
                let mut request = app.request(
                    autoxide_testkit::http::Method::from_name(method).unwrap(),
                    "/api/v1/probe/things",
                );
                if let Some(token) = token {
                    request = request.token(token);
                }
                request
            };
            assert_eq!(
                request(None).send().await.unwrap().status_code(),
                StatusCode::UNAUTHORIZED,
                "{method}"
            );
            assert_eq!(
                request(Some("ada")).send().await.unwrap().status_code(),
                StatusCode::FORBIDDEN,
                "{method}"
            );
        }
    })
    .await
    .unwrap();
}

/// Chống lệch: kernel hỏi `matchit` (khai thẳng, cùng bản lớn với axum) để báo route xung đột lúc khởi động. Cặp route
/// mà `matchit` coi là xung đột thì axum cũng dừng tiến trình khi dựng router, và ngược lại. Luật khớp đổi ở một trong
/// các cặp mẫu thì test này đỏ; hai bản `matchit` cùng có trong cây phụ thuộc thì luật `single-copy` của `xtask check` đỏ.
#[test]
fn matchit_khop_voi_axum() {
    let cases = [
        ("/{id}", "/{*rest}", true),
        ("/{id}", "/{key}", true),
        ("/files/{*rest}", "/{id}", false),
        ("/things", "/{id}", false),
        ("/{id}/items", "/{id}", false),
    ];
    for (first, second, conflict) in cases {
        let mut matcher = matchit::Router::new();
        matcher.insert(first, ()).unwrap();
        let matchit_conflict = matcher.insert(second, ()).is_err();
        let axum_conflict = std::panic::catch_unwind(|| {
            let _router: axum::Router = axum::Router::new()
                .route(first, axum::routing::get(|| async {}))
                .route(second, axum::routing::delete(|| async {}));
        })
        .is_err();
        assert_eq!(matchit_conflict, conflict, "matchit {first} {second}");
        assert_eq!(axum_conflict, conflict, "axum {first} {second}");
    }
}

/// Fails: the error answer must not be stored either.
#[endpoint(get, path = "/secret-error", public, responses((status = 404, description = "Not found.", body = autoxide_kernel::response::Problem)))]
async fn secret_error() -> Result<&'static str, autoxide_kernel::error::Error> {
    Err(autoxide_kernel::error::Error::not_found("probe.not_found", "No such thing."))
}

struct Secrets;

impl Module for Secrets {
    fn manifest(&self) -> Manifest {
        Manifest::new("secrets", "")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.routes({
            // `nested` khai sau `no_store`: không được đánh dấu.
            let marked: Routes = routes![ping, secret_error];
            marked.no_store().merge(routes![nested])
        })?;
        Ok(())
    }
}

#[tokio::test]
async fn no_store_danh_dau_moi_response_ke_ca_loi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Secrets).build().await.unwrap();
        let ok = app.get("/api/v1/secrets/ping").send().await.unwrap();
        assert_eq!(ok.status_code(), StatusCode::OK);
        assert_eq!(ok.header("cache-control"), "no-store");
        let error = app.get("/api/v1/secrets/secret-error").send().await.unwrap();
        assert_eq!(error.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(error.header("cache-control"), "no-store");
        let other = app.get("/api/v1/secrets").send().await.unwrap();
        assert_eq!(other.status_code(), StatusCode::OK);
        assert_ne!(other.header("cache-control"), "no-store");
    })
    .await
    .unwrap();
}

/// Body of the `no_index` probe.
#[derive(serde::Deserialize, Validate, utoipa::ToSchema)]
struct DraftBody {
    #[allow(dead_code)]
    name: String,
}

/// Needs a JSON body: a wrong body fails in the extractor, before the handler.
#[endpoint(post, path = "/draft", public, request_body = DraftBody, responses((status = 200, description = "Ok.", body = String)))]
async fn draft(ValidJson(_probe): ValidJson<DraftBody>) -> &'static str {
    "ok"
}

/// Query of the search probe: `limit` is required and a number.
#[derive(serde::Deserialize, Params)]
#[into_params(parameter_in = Query)]
struct SearchQuery {
    #[allow(dead_code)]
    limit: u32,
}

/// Needs `limit`: a missing or wrong one fails in the extractor, before the handler.
#[endpoint(get, path = "/search", public, params(SearchQuery), responses((status = 200, description = "Ok.", body = String)))]
async fn search(Query(_query): Query<SearchQuery>) -> &'static str {
    "ok"
}

struct Hidden;

impl Module for Hidden {
    fn manifest(&self) -> Manifest {
        Manifest::new("hidden", "")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.routes({
            // `nested` khai sau `no_index`: không được đánh dấu.
            let marked: Routes = routes![ping, secret_error, draft, search];
            marked.no_index().no_store().merge(routes![nested])
        })?;
        Ok(())
    }
}

#[tokio::test]
async fn no_index_danh_dau_moi_response_ke_ca_loi_truoc_handler() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Hidden).build().await.unwrap();
        let ok = app.get("/api/v1/hidden/ping").send().await.unwrap();
        assert_eq!(ok.status_code(), StatusCode::OK);
        assert_eq!(ok.header("x-robots-tag"), "noindex");
        // Ghép với `no_store`.
        assert_eq!(ok.header("cache-control"), "no-store");
        let error = app.get("/api/v1/hidden/secret-error").send().await.unwrap();
        assert_eq!(error.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(error.header("x-robots-tag"), "noindex");
        // Thân không phải JSON hợp lệ: extractor từ chối trước handler.
        let rejected = app.post("/api/v1/hidden/draft").send().await.unwrap();
        assert!(rejected.status_code().is_client_error());
        assert_eq!(rejected.header("x-robots-tag"), "noindex");
        // Query thiếu tham số hay sai kiểu: lỗi được viết lại thành `validation_failed` nhưng giữ header route đã gắn.
        for (query, code) in [("", "required"), ("?limit=abc", "invalid")] {
            let path = format!("/api/v1/hidden/search{query}");
            let refused = app.get(&path).send().await.unwrap();
            assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{query}");
            assert_eq!(refused.header("cache-control"), "no-store", "{query}");
            assert_eq!(refused.header("x-robots-tag"), "noindex", "{query}");
            assert_eq!(refused.header("content-type"), "application/problem+json", "{query}");
            assert_eq!(
                refused.header("content-length"),
                refused.text().len().to_string(),
                "{query}"
            );
            assert_eq!(refused.json()["code"], "validation_failed", "{query}");
            assert_eq!(refused.json()["errors"][0]["code"], code, "{query}");
        }
        let other = app.get("/api/v1/hidden").send().await.unwrap();
        assert_eq!(other.status_code(), StatusCode::OK);
        assert_ne!(other.header("x-robots-tag"), "noindex");
    })
    .await
    .unwrap();
}

/// Echo the length of the raw body.
#[endpoint(post, path = "/echo", public, responses((status = 200, description = "Length.", body = String)))]
async fn echo(body: autoxide_kernel::http::Body) -> String {
    body.0.len().to_string()
}

/// Send the browser on.
#[endpoint(get, path = "/go", public, responses((status = 302, description = "Elsewhere.")))]
async fn go() -> autoxide_kernel::http::Redirect {
    autoxide_kernel::http::Redirect::found("https://example.com/next?a=1")
}

struct Raw;

impl Module for Raw {
    fn manifest(&self) -> Manifest {
        Manifest::new("raw", "")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.routes(routes![echo, go])?;
        Ok(())
    }
}

#[tokio::test]
async fn body_tho_va_chuyen_huong() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Raw).build().await.unwrap();
        let answer = app
            .request(autoxide_testkit::http::Method::POST, "/api/v1/raw/echo")
            .header("content-type", "application/x-www-form-urlencoded")
            .bytes("a=1&b=2")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert_eq!(answer.text(), "7");
        let moved = app.get("/api/v1/raw/go").send().await.unwrap();
        assert_eq!(moved.status_code(), StatusCode::FOUND);
        assert_eq!(moved.header("location"), "https://example.com/next?a=1");
    })
    .await
    .unwrap();
}
