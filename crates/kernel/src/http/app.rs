//! Assembling the whole HTTP application: the modules' routes, every shared layer, the kernel's own endpoints.
//! Experimental tier (`autoxide_kernel::unstable::http`): the test kit and the binary build the app with it.

// Tách khỏi `http/mod.rs`: phần dựng app không thuộc hợp đồng ổn định; module chỉ khai route.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{HeaderValue, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Router};
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::request_id::{PropagateRequestIdLayer, SetRequestIdLayer};
use utoipa_axum::router::OpenApiRouter;
use utoipa_scalar::{Scalar, Servable};

/// The API documentation page: like the `utoipa-scalar` template but the Scalar script is version-pinned and
/// has Subresource Integrity - if the CDN (or anyone in between) changes the file the browser will not run
/// it. The page's CSP allows only this one script file (`DOCS_CSP`). To upgrade the version: change both the URL
/// (`scalar_script_url!`) and `integrity` (`openssl dgst -sha384 -binary standalone.js | base64`), then open the page
/// in a browser and check the console for CSP errors.
const DOCS_HTML: &str = concat!(
    r#"<!doctype html>
<html>
<head>
    <title>$title</title>
    <meta charset="utf-8"/>
    <meta name="viewport" content="width=device-width, initial-scale=1"/>
</head>
<body>
<script id="api-reference" type="application/json">
    $spec
</script>
<script
    src=""#,
    scalar_script_url!(),
    r#""
    integrity="sha384-hwB9WroDTpZaI38gr+u9CXA6ksz5gUYgD2GxXazKl/agT1L2GWUiRFWGJYNiFu4Q"
    crossorigin="anonymous"></script>
</body>
</html>
"#
);

use super::*;
use crate::config::{CorsOrigins, HttpConfig};
use crate::error::{Error, ErrorKind};
use timeout::enforce_timeout;

/// Prefix of every API route.
pub const API_PREFIX: &str = "/api/v1";

/// The whole HTTP application the kernel assembled (every route and layer). Opaque: the test kit sends requests to it
/// (`autoxide_testkit::http::Client`, `TestApp::router`) and the binary serves it, without the HTTP library in the
/// kernel's stable signatures.
#[derive(Clone)]
pub struct AppRouter(pub(crate) Router);

impl std::fmt::Debug for AppRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppRouter").finish_non_exhaustive()
    }
}

// Đổi qua lại với `axum::Router`: kernel dùng nội bộ; ngoài kernel chỉ khi bật feature `unstable` (binary phục vụ nó
// bằng `serve`, testkit gửi request vào, test thêm layer). Bản dựng mặc định (hợp đồng ổn định) không có, như kết nối
// thô của `Database`. Hai bản của cùng hàm vì Rust không có `pub` theo điều kiện.
impl AppRouter {
    /// The `axum` router inside (experimental tier: feature `unstable`).
    #[cfg(feature = "unstable")]
    pub fn into_axum(self) -> Router {
        self.0
    }

    /// Wraps an `axum` router (experimental tier: feature `unstable`), for a test that adds a layer of its own.
    #[cfg(feature = "unstable")]
    pub fn from_axum(router: Router) -> Self {
        AppRouter(router)
    }
}

/// The fully assembled router, with the OpenAPI documentation of every route in it.
#[non_exhaustive]
pub struct Api {
    pub router: AppRouter,
    pub openapi: OpenApiDocument,
    /// Schema names declared in two places (modules or the kernel) with different content. When merging the
    /// documentation, utoipa keeps one copy and silently drops the other - one side's endpoint would be
    /// described wrongly. Empty means pass; the `autoxide openapi` command (and the test keeping
    /// `docs/openapi.json` in sync with the code) treats this as an error.
    pub schema_conflicts: Vec<String>,
    /// The tasks requests leave running (idempotent commands and their saved results); the server waits for them
    /// on shutdown before closing the database.
    pub detached: DetachedTasks,
    // Endpoint GraphQL: giữ để lệnh `autoxide graphql-schema` in schema đã chiếu.
    pub(super) graphql: Arc<graphql::GraphqlState>,
    pub(super) graphql_problems: Vec<String>,
}

/// Assembles the whole HTTP application: `root` (routes outside `/api/v1`, such as `host::http::health_routes`) and the routes
/// of each module (`Modules::routes`), with every layer and the kernel's own endpoints.
pub fn build(
    config: &HttpConfig,
    root: Routes,
    modules: Vec<(&'static str, Routes)>,
    mut extras: Extras,
) -> Api {
    // Mark của route gốc và của module chung một bảng cho lớp ngoài cùng. Route gốc phục vụ đúng path nó khai: tiền tố
    // `/`, không phải rỗng (path `/` ghép với rỗng thành rỗng).
    let mut marked = route_marks::Marked::default();
    let root_marks = root.marks().clone();
    // Bên trong dùng thẳng router của thư viện sinh OpenAPI; chữ ký chỉ nhắc `Routes` của kernel.
    let root = root.into_router();
    // Dấu "chạy khi khách chỉ đọc" không có nghĩa ở route gốc (health, OAuth, tài liệu): không route nào chạm khách.
    marked.add("/", &root.get_openapi().paths, &root_marks);
    let mut marks = std::collections::HashMap::new();
    let modules: Vec<(&'static str, OpenApiRouter)> = modules
        .into_iter()
        .map(|(name, routes)| {
            marks.insert(name, routes.marks().clone());
            (name, routes.into_router())
        })
        .collect();
    // `/llms.txt` và hai resource của kernel: dựng một lần từ khai báo của module.
    let mut resources = std::mem::take(&mut extras.resources);
    let openapi_slot: Arc<std::sync::OnceLock<String>> = Arc::default();
    let llms_slot: Arc<std::sync::OnceLock<String>> = Arc::default();
    resources.extend(llms::kernel_resources(&openapi_slot, &llms_slot));
    // Module có đường dẫn: có tài liệu OpenAPI riêng (`/api/v1/openapi/<module>.json`).
    let documented: Vec<&'static str> = modules
        .iter()
        .filter(|(_, routes)| !routes.get_openapi().paths.paths.is_empty())
        .map(|(name, _)| *name)
        .collect();
    let llms_text = llms::render(&llms::LlmsInputs {
        base: extras.public_url.as_deref().unwrap_or_default(),
        api_docs: config.api_docs,
        mcp: extras.authenticator.is_some(),
        health: root.get_openapi().paths.paths.contains_key("/health/live"),
        catalog: modules.iter().any(|(name, routes)| {
            *name == crate::builtin::NAME
                && routes.get_openapi().paths.paths.contains_key("/modules/{name}")
        }),
        modules: &extras.modules,
        documented: &documented,
        tools: &extras.tools,
        resources: &resources,
        prompts: &extras.prompts,
    });
    let _ = llms_slot.set(llms_text.clone());
    // Resource server của OAuth: tài liệu khám phá luôn có mặt khi có MCP (trả
    // 404 khi chưa bật) để hợp đồng OpenAPI không đổi theo cấu hình.
    let protected = Arc::new(oauth::ProtectedResources::new(
        extras.public_url.clone(),
        extras.authorization_server.clone(),
        mcp::endpoint_modules(&extras.tools, &resources, &extras.prompts).into_iter().collect(),
    ));
    // `/llms-full.txt` và `/.well-known/api-catalog`: bản đầy đủ điền sau khi có OpenAPI.
    let discovery = discovery::Discovery {
        full: Arc::default(),
        catalog: axum::body::Bytes::from(
            discovery::catalog(&discovery::CatalogInputs {
                base: extras.public_url.as_deref().unwrap_or_default(),
                api_docs: config.api_docs,
                mcp: extras.authenticator.is_some(),
                oauth: protected.enabled(),
                health: root.get_openapi().paths.paths.contains_key("/health/ready"),
            })
            .to_string(),
        ),
    };
    let llms_base = llms_text.clone();
    let module_documents = openapi_modules::ModuleDocuments::default();
    let mut root = root;
    // GraphQL: route có mặt luôn (hợp đồng OpenAPI không đổi theo cấu hình); schema và router con điền
    // sau khi có tài liệu OpenAPI.
    let graphql_setup = std::mem::take(&mut extras.graphql);
    let translations = Arc::new(extras.translations);
    let graphql_state = Arc::new(graphql::GraphqlState {
        config: graphql_setup.config.clone(),
        request_timeout: config.request_timeout,
        translations: translations.clone(),
        schema: std::sync::OnceLock::new(),
        router: std::sync::OnceLock::new(),
        introspection: crate::graphql::IntrospectionCache::default(),
        limiter: std::sync::OnceLock::new(),
    });
    root = root.merge(graphql::routes(graphql_state.clone()));
    let mut graphql_routes = Vec::new();
    if extras.authenticator.is_some() {
        root = root.merge(oauth::routes(protected.clone()));
    }
    let root = root
        .merge(home::routes(config.api_docs, extras.authenticator.is_some()))
        .merge(llms::routes(llms_text))
        .merge(discovery::routes(discovery.clone()))
        .merge(openapi_modules::routes(module_documents.clone()));

    let schema_conflicts = openapi::schema_conflicts(
        std::iter::once(("kernel", root.get_openapi()))
            .chain(modules.iter().map(|(name, routes)| (*name, routes.get_openapi()))),
    );
    // Giới hạn request theo khách: đếm như giới hạn theo API key (bộ nhớ, hay chung qua database).
    let tenant_limiter: Option<Arc<tenant_rate_limit::TenantLimiter>> =
        extras.tenancy.as_ref().map(|registry| {
            let store = match config.rate_limit_store {
                crate::config::RateLimitStore::Database => Some(registry.clone()),
                _ => None,
            };
            Arc::new(tenant_rate_limit::TenantLimiter::new(
                config.tenant_rate_limit,
                extras.entitlements.clone(),
                store,
            ))
        });
    let mut api = OpenApiRouter::new();
    // Đồng bộ ngoại tuyến: endpoint của kernel và route của module có bản ghi đồng bộ
    // được, để lô ghi chạy lệnh qua đúng route đó.
    let sync_state = Arc::new(sync::SyncState {
        resources: std::mem::take(&mut extras.sync),
        router: std::sync::OnceLock::new(),
        request_timeout: config.request_timeout,
        translations: translations.clone(),
    });
    let mut sync_routes = Vec::new();
    // Phần `webhooks` (thân module gửi ra ngoài) của tài liệu module: `merge` / `nest` của utoipa không mang nó theo,
    // nên gom riêng rồi đặt vào tài liệu chung.
    let mut webhooks = utoipa::openapi::Paths::new();
    for (name, mut routes) in modules {
        if let Some(own) = routes.get_openapi_mut().webhooks.take() {
            webhooks.paths.extend(own.paths);
        }
        if name == crate::builtin::NAME {
            routes = routes.merge(sync::routes(sync_state.clone()));
        }
        openapi::label_module(name, routes.get_openapi_mut());
        // Các lớp dưới đây xếp từ TRONG ra ngoài (thêm sau = chạy trước): đếm lượng → duyệt của agent → gói → tham số
        // query → permission → giới hạn theo khách. Gói đứng NGOÀI duyệt: lệnh gói từ chối (module ngoài gói, khách chỉ
        // đọc, hết lượng) không tạo yêu cầu duyệt và không tiêu lượt duyệt đã có. Đếm đứng trong cùng: lệnh còn chờ
        // người duyệt (202) hay bị lớp duyệt từ chối chưa chạy nên không tính vào `kernel.api_requests`.
        let planned = name != crate::user_flags::ME;
        let always = extras.entitlements.catalog().is_always_enabled(name);
        if planned {
            if !always {
                let marks = marks.get(name);
                openapi::document_plan_gate(routes.get_openapi_mut(), |path, method| {
                    marks
                        .and_then(|marks| marks.get(&(path.to_owned(), method.clone())))
                        .is_some_and(|mark| mark.runs_while_read_only())
                });
            }
            let handle = extras.entitlements.clone();
            routes = routes.layer(middleware::from_fn(move |request: Request, next: Next| {
                entitlement::count(handle.clone(), request, next)
            }));
        }
        // Lệnh cần duyệt khi agent gọi: `x-approval: "agent"` của module.
        let approvals = crate::ops::approvals::rules(name, routes.get_openapi_mut())
            .with_catalog(extras.permissions.clone());
        if !approvals.is_empty() {
            let approvals = Arc::new(approvals);
            routes = routes.layer(middleware::from_fn(move |request: Request, next: Next| {
                crate::ops::approvals::gate(approvals.clone(), request, next)
            }));
        }
        // Gói của khách: chặn ở module bị gói chi phối, và khi hết lượng request.
        if planned {
            let handle = extras.entitlements.clone();
            routes = routes.layer(middleware::from_fn(move |request: Request, next: Next| {
                entitlement::gate(handle.clone(), name, always, request, next)
            }));
        }
        // Tham số query không khai trong OpenAPI: `400 unknown_query_parameter`. Chạy sau permission (người không
        // có quyền không học được endpoint nhận tham số nào) nhưng TRƯỚC duyệt của agent: lệnh sai tham số không
        // tạo yêu cầu duyệt, và không tiêu một lần duyệt đã có rồi mới bị từ chối.
        let queries = query_gate::rules(name, routes.get_openapi());
        if !queries.is_empty() {
            let queries = Arc::new(queries);
            routes = routes.layer(middleware::from_fn(move |request: Request, next: Next| {
                query_gate::check(queries.clone(), request, next)
            }));
        }
        // Kiểm permission trước gói, duyệt của agent và mọi extractor của handler: người
        // không có quyền không học được endpoint cần gì, trường nào sai hay bản ghi nào tồn tại.
        let permissions =
            permission_gate::rules(name, routes.get_openapi(), extras.idempotency.is_some());
        if !permissions.is_empty() && !extras.without_permission_gate {
            let permissions = Arc::new(permissions);
            routes = routes.layer(middleware::from_fn(move |request: Request, next: Next| {
                permission_gate::gate(permissions.clone(), request, next)
            }));
        }
        // Giới hạn request theo khách (tầng thứ ba), mọi module, đúng MỘT lớp và ở ngoài
        // cùng (thêm sau cùng = chạy trước). Thứ tự: giới hạn → permission → tham số query → gói → duyệt của agent → đếm lượng → handler.
        // Request bị 429 không được lớp gói đếm vào hạn mức `kernel.api_requests`;
        // request bị lớp permission hay gói từ chối vẫn trừ ngân sách của khách — dò hàng loạt bằng request bị 403
        // cũng bị chặn.
        if let Some(limiter) = tenant_limiter.clone() {
            routes = routes.layer(middleware::from_fn(move |request: Request, next: Next| {
                tenant_rate_limit::limit(limiter.clone(), request, next)
            }));
        }
        if let Some(marks) = marks.get(name) {
            let prefix = format!("{API_PREFIX}/{name}");
            marked.add(&prefix, &routes.get_openapi().paths, marks);
            // Route chạy cả khi khách chỉ đọc, hay chỉ đọc dù là `POST`: gắn dấu lên request TRƯỚC mọi lớp hỏi khách (thêm sau cùng = chạy trước),
            // vì lớp gói và chỗ giải khách của request đều đọc nó. Trước `clone` cho GraphQL và đồng bộ.
            let mut own = route_marks::Marked::default();
            own.add(&prefix, &routes.get_openapi().paths, marks);
            if own.any_while_read_only() {
                let own = Arc::new(own);
                routes = routes.layer(middleware::from_fn(move |request: Request, next: Next| {
                    route_marks::allow_while_read_only(own.clone(), request, next)
                }));
            }
        }
        if sync_state.resources.iter().any(|(module, _)| *module == name) {
            sync_routes.push((name, routes.clone()));
        }
        graphql_routes.push((name, routes.clone()));
        api = api.nest(&format!("/{name}"), routes);
    }
    let (router, mut openapi) = OpenApiRouter::with_openapi(openapi::base_document())
        .merge(root)
        .nest(API_PREFIX, api)
        .split_for_parts();
    if !webhooks.paths.is_empty() {
        openapi.webhooks = Some(webhooks);
    }
    openapi::finish(&mut openapi, extras.idempotency.is_some());
    let deprecated = Arc::new(deprecation::apply(&mut openapi, &extras.deprecations));
    deprecation::mark_experimental(&mut openapi, &extras.experimental);

    // Tài liệu không đổi trong lúc chạy: đổi thành JSON một lần rồi trả lại mãi. `Bytes` clone
    // chỉ tăng bộ đếm tham chiếu, không chép cả tài liệu (hơn 1 MB) mỗi request.
    let json = openapi.to_json().unwrap_or_default();
    let _ = openapi_slot.set(json.clone());
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) {
        let _ = module_documents.set(openapi_modules::split(&value, &documented));
        let full = discovery::render_full(&llms_base, &value, &extras.tools);
        let _ = discovery.full.set(full.into());
    }
    let graphql_problems =
        graphql::build(&graphql_state, &graphql_setup, &openapi, &graphql_routes);
    let document = axum::body::Bytes::from(json);
    let mut router = router.route(
        OPENAPI_PATH,
        axum::routing::get(move || {
            let document = document.clone();
            async move { ([(header::CONTENT_TYPE, "application/json")], document) }
        }),
    );
    if config.api_docs {
        router = router.merge(Scalar::with_url(DOCS_PATH, openapi.clone()).custom_html(DOCS_HTML));
    } else {
        // Trang tắt: trả lỗi Problem có `code` ổn định và nói rõ biến để bật, thay vì 404 trống (người mới
        // gõ `/api/docs` rồi không biết vì sao). Cố ý không vào OpenAPI: đây không phải endpoint của API.
        router = router.route(
            DOCS_PATH,
            axum::routing::get(|| async {
                Error::new(
                    ErrorKind::NotFound,
                    "api_docs_disabled",
                    "The interactive API reference is turned off. Set AUTOXIDE_HTTP_API_DOCS=true and restart \
                     to turn it on; the OpenAPI document is always at /api/v1/openapi.json.",
                )
            }),
        );
    }

    // REST, MCP và lớp idempotency xác thực qua bộ có giới hạn theo API key. Kết quả xác thực được giữ trong
    // request: lớp nào xác thực trước (idempotency, giới hạn theo khách, permission) thì các lớp sau và handler
    // dùng lại, mỗi request chỉ đếm một lần.
    let limited = extras.authenticator.clone().map(|inner| {
        // Đếm chung qua database cần sổ database; không có thì đếm trong bộ nhớ.
        let shared = match config.rate_limit_store {
            crate::config::RateLimitStore::Database => extras.tenancy.clone(),
            _ => None,
        };
        rate_limit::ApiKeyLimited::wrap_in(inner, config.api_key_rate_limit, shared)
    });
    // Nhật ký request theo khách: chỉ khi có sổ database và hạn lưu > 0.
    let request_log = extras.tenancy.as_ref().and_then(|registry| {
        crate::ops::request_log::RequestLog::start(
            registry.clone(),
            config.request_log_days,
            config.request_log_reads,
        )
    });
    let catalog = mcp::McpCatalog {
        tools: extras.tools,
        resources,
        prompts: std::mem::take(&mut extras.prompts),
        tenant_limiter: tenant_limiter.clone(),
    };
    // Một nguồn sự thật cho origin: header CORS, kiểm `Origin` của MCP và kiểm khách
    // đều đọc `OriginGrant` lớp `cors::classify` để lại.
    let cors_policy =
        Arc::new(cors::CorsPolicy::new(config.cors_origins.clone(), extras.tenancy.clone()));
    if let Some(mcp) = mcp::router(
        catalog,
        translations.clone(),
        limited.clone(),
        extras.entitlements.clone(),
        request_log.clone(),
    ) {
        router = router.merge(mcp);
    }

    let databases = extras.tenancy.clone();
    let idempotency_authenticator = limited.clone();
    if let Some(registry) = extras.tenancy {
        // Sổ database trong "extensions" của mọi request, nơi extractor `TenantContext` tìm nó.
        router = router.layer(Extension(registry));
    }
    if let Some(authenticator) = limited {
        // Đặt bộ xác thực vào "extensions" của mọi request, nơi extractor
        // `Principal` tìm nó.
        router = router.layer(Extension(authenticator));
    }
    // Ngoài lớp đặt sổ database và bộ xác thực, trong lớp đọc địa chỉ client (cần `ForwardedHost`).
    let challenged = protected.clone();
    router = router.layer(middleware::from_fn(move |request: Request, next: Next| {
        oauth::challenge(challenged.clone(), request, next)
    }));

    // `None` khi rate limiting bị tắt; lớp vẫn có mặt và cho mọi request đi qua.
    let marked = Arc::new(marked);
    let body_limits = Arc::new(body_limit::BodyLimits::new(config.body_limit, marked.clone()));
    let detached = DetachedTasks::limited(config.max_connections);
    let idempotency = extras.idempotency.map(|store| {
        Arc::new(idempotency::Settings {
            store,
            detached: detached.clone(),
            authenticator: idempotency_authenticator,
            body_limits: body_limits.clone(),
            request_timeout: config.request_timeout,
            databases: databases.clone(),
            resources: protected.clone(),
        })
    });
    let limiter = rate_limit::RateLimiter::new(config.rate_limit).map(Arc::new);
    let _ = sync_state.router.set(sync::sync_router(
        sync_routes,
        body_limits.clone(),
        translations.clone(),
        idempotency.clone(),
        limiter.clone(),
        request_log.clone(),
    ));
    let _ = graphql_state.limiter.set(limiter.clone());
    let _ = graphql_state.router.set(graphql::sub_router(
        graphql_routes,
        body_limits.clone(),
        translations.clone(),
        idempotency.clone(),
        limiter.clone(),
        request_log.clone(),
    ));
    // .github/SECURITY.md hứa: các cấu hình mở rộng tay này đều có cảnh báo lúc khởi động (rà soát bảo mật
    // 2026-11 thấy chỉ có cảnh báo cho header IP).
    if limiter.is_none() {
        tracing::warn!(
            "AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE is 0: rate limiting is off. Turn it back on unless \
             a proxy in front of this server limits requests."
        );
    }
    if matches!(config.cors_origins, CorsOrigins::Any) {
        tracing::warn!(
            "AUTOXIDE_HTTP_CORS_ORIGINS is `*`: any website can call this API from a browser. List \
             the origins of your own front ends instead."
        );
    }
    if let Some(header) = &config.client_ip_header
        && config.trusted_proxies.is_empty()
    {
        // Chỉ đếm số proxy: client nào tới thẳng API (không qua proxy) cũng tự chọn được địa chỉ
        // của mình bằng header — rate limiting và login throttling theo IP bị vượt.
        tracing::warn!(
            header = %header,
            proxies = config.trusted_proxy_count,
            "AUTOXIDE_HTTP_CLIENT_IP_HEADER is set without AUTOXIDE_HTTP_TRUSTED_PROXIES: the \
             client address is taken from the header by counting proxies, so a client that can \
             reach this server directly chooses its own address. List your proxies in \
             AUTOXIDE_HTTP_TRUSTED_PROXIES, or make sure only they can reach this port."
        );
        // Giới hạn kết nối theo IP đếm theo địa chỉ TCP: sau proxy (không liệt kê) mọi kết nối là của proxy.
        if config.max_connections_per_ip > 0 {
            tracing::warn!(
                limit = config.max_connections_per_ip,
                "AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP counts connections by the address that connected, so behind a \
                 proxy that is not in AUTOXIDE_HTTP_TRUSTED_PROXIES every connection counts against the proxy. List \
                 the proxy there, or set the limit above the connections it opens, or `0`."
            );
        }
    }
    let client_address = Arc::new(client::ClientAddress::new(
        config.client_ip_header.as_deref(),
        config.trusted_proxy_count,
        config.trusted_proxies.clone(),
    ));
    let request_timeout = config.request_timeout;
    let security = security_headers::Prepared::new(&config.security_headers);
    // `.layer` bọc thêm một lớp RA NGOÀI các lớp trước đó: lớp khai sau cùng là lớp
    // request gặp đầu tiên. Đọc từ dưới lên sẽ ra thứ tự ở đầu file.
    let (idempotency_translations, limit_translations) =
        (translations.clone(), translations.clone());
    let cache_policy = Arc::new(cache::Policy::new(config.public_cache_seconds));
    let router = router
        // TRONG lớp 304: ETag lớp cache thêm cho đọc công khai cũng cho được `304`.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            cache::cache_headers(cache_policy.clone(), request, next)
        }))
        .layer(middleware::from_fn(conditional::not_modified))
        // Khách có thể chọn bằng header `autoxide-tenant`: cache dùng chung đứng trước API
        // (CDN, reverse proxy) phải tách bản lưu theo header này, không thì trả nội dung của khách
        // này cho khách khác. Đặt ngoài lớp 304 để cả 304 cũng mang nó.
        .layer(middleware::map_response(vary_tenant))
        // Response của sandbox mang `Autoxide-Sandbox` và `noindex`; cả 304 cũng vậy.
        .layer(middleware::from_fn(crate::tenancy::sandbox::headers::mark))
        // Giới hạn mặc định của axum (2 MiB cho extractor) tắt đi: lớp `body_limit`
        // đã giới hạn theo từng route.
        .layer(DefaultBodyLimit::disable())
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            body_limit::limit(body_limits.clone(), request, next)
        }))
        .layer(middleware::from_fn(refuse_nul_in_url))
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            enforce_timeout(request_timeout, request, next)
        }))
        .layer(CatchPanicLayer::custom(problem::PanicToProblem))
        .layer(middleware::map_response(problem::normalize))
        // NGOÀI lớp chuẩn hoá: mọi lỗi đã là Problem kèm `Error`, sẵn để dịch.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            language::localize(translations.clone(), request, next)
        }))
        // NGOÀI lớp ngôn ngữ: lưu đúng response client nhận lần đầu.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            idempotency::idempotency(idempotency.clone(), request, next)
        }))
        // Lỗi của chính lớp idempotency. TRONG lớp nén: dựng lại thân của một response đã nén thì hỏng.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            language::localize_outer(idempotency_translations.clone(), request, next)
        }));
    // NGOÀI lớp idempotency: bản lưu để trả lại là bản chưa nén.
    // Tắt bằng cấu hình thì lớp không có mặt.
    // Ngoài lớp nén: ETag của bản nén mang tên cách nén (RFC 9110 §8.8.3).
    let router = if config.compression {
        router.layer(compression::layer()).layer(middleware::from_fn(compression::tag_encoding))
    } else {
        router
    };
    let router = router
        // TRONG lớp CORS: request preflight của trình duyệt không bị đếm, còn response
        // 429 vẫn mang header CORS để trang web đọc được lỗi.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            rate_limit::limit(limiter.clone(), request, next)
        }))
        // 429 của lớp giới hạn; response từ phía trong đã có `Content-Language` nên đi qua y nguyên.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            language::localize_outer(limit_translations.clone(), request, next)
        }))
        .layer(cors::layer(&cors_policy, &extras.cors_headers))
        // NGOÀI lớp CORS: quyết origin một lần (có thể tra tên miền của khách), lớp CORS chỉ đọc kết quả.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            cors::classify(cors_policy.clone(), request, next)
        }))
        // NGOÀI rate limiting: giải địa chỉ client một lần, mọi lớp sau và handler dùng chung.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            client::attach(client_address.clone(), request, next)
        }))
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            deprecation::mark(deprecated.clone(), request, next)
        }))
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            log::log_requests(request_log.clone(), request, next)
        }))
        // NGOÀI lớp log, trong lớp request id: mọi response (404, 429, preflight…) đều có header.
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            security_headers::add(security.clone(), request, next)
        }))
        .layer(PropagateRequestIdLayer::new(request_id::REQUEST_ID))
        .layer(SetRequestIdLayer::new(request_id::REQUEST_ID, request_id::MakeUuidV7))
        .layer(middleware::from_fn(request_id::drop_untrusted));
    // Ngoài cùng: response của lớp nào phía trong trả (gate, giới hạn, idempotency) cũng mang header của route.
    let router = router.layer(middleware::from_fn(move |request: Request, next: Next| {
        route_marks::apply(marked.clone(), request, next)
    }));

    Api {
        router: AppRouter(router),
        openapi: OpenApiDocument(openapi),
        schema_conflicts,
        detached,
        graphql: graphql_state,
        graphql_problems,
    }
}

/// Rejects a request with a NUL character (`%00`) in the path or query: that value reaching the database makes
/// Postgres fail with a 500 while SQLite does not. One layer for every route, instead of each
/// extractor.
pub(super) async fn refuse_nul_in_url(request: Request, next: Next) -> Response {
    let target = request.uri().path_and_query().map(|target| target.as_str()).unwrap_or_default();
    if target.contains("%00") {
        return nul_refused().into_response();
    }
    next.run(request).await
}

/// Adds `autoxide-tenant` to the response's `Vary` (keeping existing values).
async fn vary_tenant(mut response: Response) -> Response {
    response.headers_mut().append(header::VARY, HeaderValue::from_static("autoxide-tenant"));
    response
}
