//! Endpoints and their routes: a function with `#[endpoint(…)]` is listed in [`routes!`](crate::routes), which
//! builds the module's [`Routes`] (the HTTP routes and their OpenAPI description) for
//! [`StartContext::routes`](crate::module::StartContext::routes).
//!
//! ```ignore
//! use autoxide_kernel::http::{Path, Routes, State, endpoint};
//! use autoxide_kernel::routes;
//!
//! /// Get a note.
//! #[endpoint(
//!     get,
//!     path = "/{id}",
//!     permission = "notes.read",
//!     params(("id" = Uuid, Path, description = "Id of the note.")),
//!     responses(
//!         (status = 200, description = "The note.", body = Data<NoteResponse>, etag),
//!         (status = 404, description = "No note with this id; code `notes.note_not_found`.", body = Problem),
//!     )
//! )]
//! async fn get_note(
//!     State(service): State<Arc<NoteService>>,
//!     Path(id): Path<Uuid>,
//! ) -> Result<Data<NoteResponse>, Error> {
//!     service.get(id).await.map(Data)
//! }
//!
//! fn routes(service: Arc<NoteService>) -> Routes {
//!     routes![get_note].with_state(service)
//! }
//! ```

// Bên trong vẫn là `utoipa_axum::router::OpenApiRouter`; đổi bộ sinh OpenAPI chỉ đổi file này và `autoxide-macros`.
// Kiểu của utoipa / axum chỉ xuất hiện trong mục ẩn (`__…`), ngoài hợp đồng.

use axum::http::Method;
use axum::routing::{MethodFilter, MethodRouter};
use utoipa::openapi::RefOr;
use utoipa::openapi::path::{HttpMethod, Operation, PathItem, Paths};
use utoipa::openapi::schema::Schema as OpenApiSchema;
use utoipa_axum::router::OpenApiRouter;

use super::route_marks::{RouteMarkTable, RouteMarks};

/// The OpenAPI description of one endpoint, built by `#[endpoint]`. Not written by hand.
#[doc(hidden)]
pub struct EndpointDoc {
    path: String,
    methods: Vec<HttpMethod>,
    operation: Operation,
    schemas: Vec<(String, RefOr<OpenApiSchema>)>,
}

impl EndpointDoc {
    #[doc(hidden)]
    pub fn __new(
        path: String,
        methods: Vec<HttpMethod>,
        operation: Operation,
        schemas: Vec<(String, RefOr<OpenApiSchema>)>,
    ) -> Self {
        EndpointDoc { path, methods, operation, schemas }
    }

    // Macro `#[endpoint]` gọi với `Validate::MAX_ITEMS` của kiểu thân `ValidJson<T>`: trần khác mặc định thì
    // operation mang `x-max-items` (mặc định nêu một lần ở phần Conventions của tài liệu OpenAPI).
    #[doc(hidden)]
    #[must_use]
    pub fn __max_items(mut self, max_items: usize) -> Self {
        if max_items != super::DEFAULT_MAX_ITEMS {
            self.operation
                .extensions
                .get_or_insert_with(Default::default)
                .insert("x-max-items".to_owned(), max_items.into());
        }
        self
    }

    #[doc(hidden)]
    pub fn __filters(&self) -> Vec<MethodFilter> {
        self.methods.iter().map(filter).collect()
    }
}

// Đường đầy đủ của route `path` lồng dưới `prefix`, đúng cách axum ghép (`path_for_nested_route` của axum).
pub(super) fn nested_path(prefix: &str, path: &str) -> String {
    let path = if path.is_empty() { "/" } else { path };
    if prefix.ends_with('/') {
        format!("{prefix}{}", path.trim_start_matches('/'))
    } else if path == "/" {
        prefix.to_owned()
    } else {
        format!("{prefix}{path}")
    }
}

// Method mà tài liệu khai trên một path.
pub(super) fn documented_methods(item: &PathItem) -> Vec<Method> {
    [
        (&item.get, Method::GET),
        (&item.put, Method::PUT),
        (&item.post, Method::POST),
        (&item.delete, Method::DELETE),
        (&item.options, Method::OPTIONS),
        (&item.head, Method::HEAD),
        (&item.patch, Method::PATCH),
        (&item.trace, Method::TRACE),
    ]
    .into_iter()
    .filter_map(|(operation, method)| operation.is_some().then_some(method))
    .collect()
}

fn filter(method: &HttpMethod) -> MethodFilter {
    match method {
        HttpMethod::Get => MethodFilter::GET,
        HttpMethod::Put => MethodFilter::PUT,
        HttpMethod::Post => MethodFilter::POST,
        HttpMethod::Head => MethodFilter::HEAD,
        HttpMethod::Patch => MethodFilter::PATCH,
        HttpMethod::Trace => MethodFilter::TRACE,
        HttpMethod::Delete => MethodFilter::DELETE,
        HttpMethod::Options => MethodFilter::OPTIONS,
    }
}

/// An endpoint declared with `#[endpoint]`. Implemented only by the marker the attribute generates (same name as
/// the function); list the function in [`routes!`](crate::routes).
///
/// Every endpoint says who may call it — `permission = "…"`, `signed_in` or `public`; there is no default:
///
/// ```compile_fail
/// use autoxide_kernel::http::endpoint;
///
/// /// Ping.
/// #[endpoint(get, path = "/ping", responses((status = 200, description = "Alive.")))]
/// async fn ping() {}
/// ```
///
/// ```compile_fail
/// use autoxide_kernel::http::endpoint;
///
/// /// Ping; `x-permissions` is generated, never written.
/// #[endpoint(get, path = "/ping", public, extensions(("x-permissions" = json!([]))),
///     responses((status = 200, description = "Alive.")))]
/// async fn ping() {}
/// ```
///
/// ```compile_fail
/// use autoxide_kernel::http::endpoint;
///
/// /// Ping; `x-public` is generated by `public`, never written.
/// #[endpoint(get, path = "/ping", signed_in, extensions(("x-public" = json!(true))),
///     responses((status = 200, description = "Alive.")))]
/// async fn ping() {}
/// ```
///
/// ```compile_fail
/// use autoxide_kernel::http::endpoint;
///
/// /// Read; a raw string is still the reserved key.
/// #[endpoint(get, path = "/x", public, extensions((r"x-permissions" = json!([]))),
///     responses((status = 200, description = "Read.")))]
/// async fn read() {}
/// ```
///
/// ```compile_fail
/// use autoxide_kernel::http::endpoint;
///
/// /// Read; a key without `x-` is the same key once prefixed.
/// #[endpoint(get, path = "/x", permission = "notes.read", extensions(("permissions" = json!([]))),
///     responses((status = 200, description = "Read.")))]
/// async fn read() {}
/// ```
///
/// ```compile_fail
/// use autoxide_kernel::http::endpoint;
///
/// /// Read; an extension key must be a string literal.
/// #[endpoint(get, path = "/x", public, extensions((concat!("x-", "public") = json!(true))),
///     responses((status = 200, description = "Read.")))]
/// async fn read() {}
/// ```
///
/// ```compile_fail
/// use autoxide_kernel::http::endpoint;
///
/// /// Delete; the only approval kind is `agent`.
/// #[endpoint(delete, path = "/x", permission = "notes.write", approval = "human",
///     responses((status = 204, description = "Deleted.")))]
/// async fn remove() {}
/// ```
///
/// ```
/// use autoxide_kernel::http::endpoint;
///
/// /// Ping.
/// #[endpoint(get, path = "/ping", public, responses((status = 200, description = "Alive.")))]
/// async fn ping() {}
///
/// /// Who am I; the standard 401 is added.
/// #[endpoint(get, path = "/me", signed_in, responses((status = 200, description = "You.")))]
/// async fn me() {}
///
/// /// Read; the standard 401 and 403 are added.
/// #[endpoint(get, path = "/read", permission = ["notes.read", "notes.audit"],
///     responses((status = 200, description = "Read.")))]
/// async fn read() {}
///
/// let routes: autoxide_kernel::http::Routes = autoxide_kernel::routes![ping, me, read];
/// # let _ = routes;
/// ```
pub trait Endpoint {
    #[doc(hidden)]
    fn __describe() -> EndpointDoc;
}

/// The routes of a module with their OpenAPI description, built by [`routes!`](crate::routes). `S` is the state the
/// handlers take with [`State`](super::State); [`with_state`](Self::with_state) gives it.
// `Clone`: kernel giữ bản đăng ký trong `start` và trả lại mỗi lần được hỏi (`module/started.rs`).
#[derive(Clone)]
pub struct Routes<S = ()> {
    router: OpenApiRouter<S>,
    // Tên webhook khai hơn một lần trong chính bộ route này (`webhook` gọi hai lần, hay `merge` / `nest` hai bộ cùng
    // khai một tên): tài liệu chỉ giữ được một bản, nên kernel báo lỗi lúc khởi động (`webhook_collisions`). Builder
    // không trả `Result`, nên ghi lại ở đây thay vì báo ngay.
    repeated_webhooks: Vec<String>,
    // Endpoint đã `no_store` / `no_index` / `body_limit` / `allowed_while_read_only` / `reads_only`, theo (path, method) của tài liệu. Lớp của `Routes` chỉ bọc route: response
    // bị từ chối trước route (gate, giới hạn request) hay idempotency phát lại không đi qua, nên kernel đọc bảng này để
    // gắn cùng header ở lớp ngoài cùng (`route_marks`).
    marks: RouteMarkTable,
}

impl<S: Clone + Send + Sync + 'static> Default for Routes<S> {
    fn default() -> Self {
        Routes {
            router: OpenApiRouter::new(),
            repeated_webhooks: Vec::new(),
            marks: RouteMarkTable::new(),
        }
    }
}

impl<S: Clone + Send + Sync + 'static> Routes<S> {
    /// No routes.
    pub fn new() -> Self {
        Self::default()
    }

    #[doc(hidden)]
    pub fn __add(self, doc: EndpointDoc, router: MethodRouter<S>) -> Self {
        // axum gộp các method của cùng một path; utoipa gộp operation của cùng một path: thêm từng endpoint một là đủ.
        let mut paths = Paths::new();
        paths.add_path_operation(&doc.path, doc.methods, doc.operation);
        Routes { router: self.router.routes((doc.schemas, paths, router)), ..self }
    }

    /// Routes the kernel built with `utoipa` directly (its own routes predate `#[endpoint]`).
    pub(crate) fn from_router(router: OpenApiRouter<S>) -> Self {
        Routes { router, repeated_webhooks: Vec::new(), marks: RouteMarkTable::new() }
    }

    /// Adds the routes of `other` (same state type), webhooks included.
    pub fn merge(self, mut other: Routes<S>) -> Self {
        // `merge` của utoipa bỏ phần `webhooks` của tài liệu được gộp vào: giữ lại rồi đặt lên bản đã gộp.
        let webhooks = other.router.get_openapi_mut().webhooks.take();
        let mut repeated = self.repeated_webhooks;
        repeated.append(&mut other.repeated_webhooks);
        let mut router = self.router.merge(other.router);
        add_webhooks(&mut router, webhooks, &mut repeated);
        let mut marks = self.marks;
        marks.extend(other.marks);
        Routes { router, repeated_webhooks: repeated, marks }
    }

    /// Adds the routes of `other` under `path` (for example `/{id}/comments`). An operation of `other` on a path `self`
    /// already has joins that path's other operations (same path and method: axum refuses it while building).
    pub fn nest(self, path: &str, other: Routes<S>) -> Self {
        let mut repeated = self.repeated_webhooks;
        repeated.extend(other.repeated_webhooks);
        let mut marks = self.marks;
        marks.extend(
            other
                .marks
                .into_iter()
                .map(|((child, method), mark)| ((nested_path(path, &child), method), mark)),
        );
        // `OpenApiRouter::nest` của utoipa-axum THAY cả mục path đã có trong tài liệu, trong khi axum GỘP method của
        // cùng path: tài liệu (mà permission gate, lint và phép kiểm trùng route dựa vào) sẽ thiếu operation đang chạy.
        // Nên: phần axum để axum lồng, phần tài liệu tự ghép tiền tố rồi gộp từng operation.
        let (router, mut nested) = other.router.split_for_parts();
        let mut routes = self.router.nest(path, OpenApiRouter::from(router));
        // Webhook không có path nên không mang tiền tố; `OpenApi::merge` của utoipa bỏ chúng, nên gộp riêng.
        add_webhooks(&mut routes, nested.webhooks.take(), &mut repeated);
        let paths = std::mem::take(&mut nested.paths.paths);
        let mut prefixed = Paths::new();
        for (child, item) in paths {
            prefixed.paths.insert(nested_path(path, &child), item);
        }
        let document = routes.get_openapi_mut();
        document.paths.merge(prefixed);
        // Schema (components) của nhánh con: `OpenApi::merge` thêm cái chưa có, không đụng path (đã gộp ở trên).
        document.merge(nested);
        Routes { router: routes, repeated_webhooks: repeated, marks }
    }

    /// Declares a request this module sends out (a webhook) with body type `T` (a type with `#[derive(Schema)]`): it
    /// appears in the OpenAPI document's `webhooks` section.
    #[autoxide_macros::unstable_pub]
    pub fn webhook<T: super::Schema>(mut self, webhook: super::Webhook) -> Self {
        let document = self.router.get_openapi_mut();
        if document.webhooks.as_ref().is_some_and(|known| known.paths.contains_key(webhook.name()))
        {
            self.repeated_webhooks.push(webhook.name().to_owned());
        }
        webhook.document::<T::__Described>(document);
        self
    }

    /// Lets every route added so far write while an operator keeps the tenant read-only: the kernel then does
    /// not answer `403 tenant_read_only` for them. Everything else still applies: sign-in, permissions, limits, a
    /// suspended tenant. Routes added after this call are not marked.
    ///
    /// Only for what the law or a person's access to their own account requires at any time: withdrawing consent,
    /// unsubscribing, erasing or taking down on request, a link in a mail that confirms an address, a record or notice
    /// the law sets a deadline for (a data breach). Never for the ordinary work of the module: read-only is how a tenant is kept from changing data. The route may do only that
    /// work; for one that also does more (give or withdraw), check the rest with
    /// [`TenantDirectory::ensure_writable`](crate::tenancy::TenantDirectory::ensure_writable). The MCP
    /// tool that calls the same service is marked too:
    /// [`Tool::allowed_while_read_only`](crate::mcp::Tool::allowed_while_read_only).
    #[must_use]
    pub fn allowed_while_read_only(mut self) -> Self {
        self.record(RouteMarks { while_read_only: true, ..RouteMarks::default() });
        self
    }

    /// Says that every route added so far changes nothing, whatever its method: a `POST` that only reads because its
    /// input does not fit a URL (check an address, preview a template). The kernel then treats it like a `GET` where it
    /// refuses changes: a caller with read-only access (`403 read_only_access`) may call it, and so may anyone while
    /// the tenant is read-only (`403 tenant_read_only`). Everything else still applies: sign-in, permissions, limits.
    /// Routes added after this call are not marked.
    ///
    /// Only for a handler that stores, sends and queues nothing: the REST pair of a tool that is
    /// [`Tool::read_only`](crate::mcp::Tool::read_only). Never to let a real change through; for what must work while
    /// the tenant is read-only, see [`allowed_while_read_only`](Self::allowed_while_read_only).
    ///
    /// ```
    /// # use autoxide_kernel::http::{Routes, endpoint};
    /// # use autoxide_kernel::routes;
    /// /// Check an address; stores nothing.
    /// #[endpoint(post, path = "/validate", signed_in, responses((status = 200, description = "Valid.")))]
    /// async fn validate() {}
    ///
    /// /// Save an address.
    /// #[endpoint(post, path = "/", signed_in, responses((status = 200, description = "Saved.")))]
    /// async fn save() {}
    ///
    /// let checks: Routes = routes![validate];
    /// let writes: Routes = routes![save];
    /// let all = checks.reads_only().merge(writes);
    /// # let _ = all;
    /// ```
    #[must_use]
    pub fn reads_only(mut self) -> Self {
        self.record(RouteMarks { reads_only: true, ..RouteMarks::default() });
        self
    }

    /// Every response of the routes added so far — errors included, also those raised before the handler (sign-in,
    /// permission, unknown query parameter, rate and size limits) and idempotent replays — carries
    /// `Cache-Control: no-store`: no proxy or browser keeps it, and the idempotency layer keeps no success or redirect
    /// (a refusal, which holds no secret, is kept and replayed as usual). For routes whose answers may hold a secret
    /// shown once (tokens, new keys, recovery codes). `http::NoStore` does the same for one success response. Routes
    /// added after this call are not marked.
    #[must_use]
    pub fn no_store(self) -> Self {
        self.mark(RouteMarks { no_store: true, ..RouteMarks::default() })
    }

    /// Every response of the routes added so far — errors, including ones raised before the handler runs (missing
    /// token, unknown tenant, rate limits) and idempotent replays — carries `X-Robots-Tag: noindex`: search engines do not list the page. For public pages
    /// that are not meant to be found (draft previews, signed links). Combines with [`Routes::no_store`]. Routes
    /// added after this call are not marked.
    #[must_use]
    pub fn no_index(self) -> Self {
        self.mark(RouteMarks { no_index: true, ..RouteMarks::default() })
    }

    /// Sets the largest request body, in bytes, the routes added so far accept, instead of the shared limit
    /// (`AUTOXIDE_HTTP_BODY_LIMIT_BYTES`, 1 MiB by default): smaller for a public form, larger for a file upload. A
    /// longer body gets 413 `payload_too_large`: before the handler runs when `Content-Length` says so, otherwise as
    /// soon as reading passes the limit. The number
    /// may come from the module's configuration. Calling it again replaces the limit; routes added after this call keep
    /// the shared one, so give a route its own limit before merging it with the others:
    ///
    /// ```
    /// # use autoxide_kernel::http::{Routes, endpoint};
    /// # use autoxide_kernel::routes;
    /// /// Send the contact form.
    /// #[endpoint(post, path = "/contact", public, responses((status = 202, description = "Received.")))]
    /// async fn contact() {}
    ///
    /// /// List the messages.
    /// #[endpoint(get, path = "/", signed_in, responses((status = 200, description = "The messages.")))]
    /// async fn list() {}
    ///
    /// let public: Routes = routes![contact];
    /// let staff: Routes = routes![list];
    /// let all = public.body_limit(64 * 1024).no_store().merge(staff);
    /// # let _ = all;
    /// ```
    #[must_use]
    pub fn body_limit(mut self, max_bytes: usize) -> Self {
        self.record(RouteMarks { body_limit: Some(max_bytes), ..RouteMarks::default() });
        self
    }

    /// Lets the request body of the routes added so far take longer to arrive than the request timeout
    /// (`AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`), for a file sent over a slow network: as long as bytes keep coming, at
    /// 1 KiB per second or faster on average and never silent for the length of the timeout, and for at most `longest`
    /// (12 hours when more is asked for). A slower body is cut off with 503 `request_body_too_slow`, so a client cannot
    /// hold a connection by trickling. The timeout still covers the wait for the first bytes, and the work of the handler
    /// after the last one. Routes added after this call keep the plain timeout.
    ///
    /// Read the body as a stream ([`Upload`](crate::unstable::http::Upload)). A request with an `Idempotency-Key` keeps
    /// its key locked for as long as it may run, `longest` plus the timeout: if the server dies in the middle, sending it
    /// again answers `409 idempotency_key_in_progress` for that long, instead of about a minute on other routes.
    #[must_use]
    pub fn slow_body(mut self, longest: std::time::Duration) -> Self {
        // Khoá của `Idempotency-Key` dài theo `longest`, mà key chỉ được nhớ 24 giờ: khoá dài hơn thế thì mất tác dụng.
        let longest = longest.min(super::timeout::LONGEST);
        self.record(RouteMarks { slow_body: Some(longest), ..RouteMarks::default() });
        self
    }

    // Gắn header ở ngay route (lệnh chạy trong tiến trình của lô đồng bộ không qua lớp ngoài, và lớp
    // idempotency đọc `no-store` từ đây để không lưu secret) và ghi lại cho lớp ngoài cùng.
    fn mark(mut self, mark: RouteMarks) -> Self {
        self.record(mark);
        let router = self.router.layer(axum::middleware::map_response(
            move |mut response: axum::response::Response| async move {
                mark.apply(response.headers_mut());
                response
            },
        ));
        Routes { router, ..self }
    }

    // Ghi `mark` cho mọi endpoint đã thêm tới lúc này.
    fn record(&mut self, mark: RouteMarks) {
        for (path, item) in &self.router.get_openapi().paths.paths {
            for method in documented_methods(item) {
                self.marks.entry((path.clone(), method)).or_default().add(mark);
            }
        }
    }

    /// The OpenAPI description of these routes (a copy): their paths, the schemas they use, their webhooks.
    pub fn openapi(&self) -> super::OpenApiDocument {
        super::OpenApiDocument(self.router.get_openapi().clone())
    }

    /// Gives the handlers their state (`State<T>`, where `T` is `state`'s type).
    pub fn with_state<S2: Clone + Send + Sync + 'static>(self, state: S) -> Routes<S2> {
        Routes {
            router: self.router.with_state(state),
            repeated_webhooks: self.repeated_webhooks,
            marks: self.marks,
        }
    }
}

/// What would collide when `added` is merged into `earlier`: a path + method both declare (`"GET /"`), a path the
/// route matcher of axum cannot hold next to the earlier ones (`/{id}` and `/{key}`, or `/{id}` and `/{*rest}`, even
/// with different methods), and a webhook name both declare. axum stops the process on such a merge; the kernel
/// reports these instead. Collisions inside `earlier` itself are not looked for.
pub(crate) fn route_collisions<S: Clone + Send + Sync + 'static>(
    earlier: &OpenApiRouter<S>,
    added: &OpenApiRouter<S>,
) -> Vec<String> {
    const METHODS: [&str; 8] =
        ["get", "put", "post", "delete", "options", "head", "patch", "trace"];
    // Cặp (path, method) mà một router khai trong tài liệu OpenAPI của nó (route nào cũng có tài liệu, luật 6).
    let pairs = |router: &OpenApiRouter<S>| {
        let document = serde_json::to_value(&router.get_openapi().paths).unwrap_or_default();
        let mut found = std::collections::BTreeSet::new();
        if let Some(paths) = document.as_object() {
            for (path, item) in paths {
                for method in METHODS.iter().filter(|method| item.get(**method).is_some()) {
                    // Path rỗng là `/` với axum: chuẩn hoá trước khi so, để báo lỗi rõ thay vì để axum dừng tiến trình.
                    let path = if path.is_empty() { "/".to_owned() } else { path.clone() };
                    found.insert((path, method.to_uppercase()));
                }
            }
        }
        found
    };
    let mut collisions = Vec::new();
    // Webhook cùng tên: khi gộp tài liệu một bản đè bản kia, mất mô tả không báo.
    if let (Some(old), Some(new)) = (&earlier.get_openapi().webhooks, &added.get_openapi().webhooks)
    {
        for name in old.paths.keys().filter(|name| new.paths.contains_key(*name)) {
            collisions.push(format!("webhook `{name}` is declared twice"));
        }
    }
    let added = pairs(added);
    if added.is_empty() {
        return collisions;
    }
    let mut known: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for (path, method) in pairs(earlier) {
        known.entry(path).or_default().insert(method);
    }
    // Hỏi chính bộ khớp route của axum (matchit, cùng bản axum ghim). Cùng path và khác method thì axum gộp, không
    // xung đột.
    let mut matcher = matchit::Router::new();
    for path in known.keys() {
        let _ = matcher.insert(path.as_str(), ());
    }
    for (path, method) in &added {
        if let Some(methods) = known.get(path) {
            if methods.contains(method) {
                collisions.push(format!("{method} {path} is declared twice"));
            }
            continue;
        }
        if let Err(error) = matcher.insert(path.as_str(), ()) {
            collisions.push(format!("{method} {path} conflicts with an earlier route: {error}"));
            continue;
        }
        known.entry(path.clone()).or_default().insert(method.clone());
    }
    collisions
}

/// Puts `webhooks` into the document of `router`; a name the document already has is added to `repeated` (the later
/// one replaces it, which the kernel then refuses at startup).
fn add_webhooks<S: Clone + Send + Sync + 'static>(
    router: &mut OpenApiRouter<S>,
    webhooks: Option<Paths>,
    repeated: &mut Vec<String>,
) {
    let Some(webhooks) = webhooks else { return };
    let known = router.get_openapi_mut().webhooks.get_or_insert_default();
    for (name, item) in webhooks.paths {
        if known.paths.contains_key(&name) {
            repeated.push(name.clone());
        }
        known.paths.insert(name, item);
    }
}

impl Routes {
    /// Webhook names declared more than once across `modules` (module name, its routes): inside one module's routes, or
    /// by two modules. The document has one `webhooks` section for the whole program, so one declaration would silently
    /// replace the other; the kernel refuses to start instead.
    pub(crate) fn webhook_collisions<'a>(
        modules: impl IntoIterator<Item = (&'a str, &'a Routes)>,
    ) -> Vec<String> {
        let mut problems = Vec::new();
        let mut owners: std::collections::BTreeMap<&str, &str> = std::collections::BTreeMap::new();
        for (module, routes) in modules {
            let repeated: std::collections::BTreeSet<&String> =
                routes.repeated_webhooks.iter().collect();
            for name in repeated {
                problems.push(format!("webhook `{name}` is declared twice by module `{module}`"));
            }
            let Some(webhooks) = &routes.router.get_openapi().webhooks else { continue };
            for name in webhooks.paths.keys() {
                match owners.get(name.as_str()) {
                    Some(first) => problems.push(format!(
                        "webhook `{name}` is declared by modules `{first}` and `{module}`"
                    )),
                    None => {
                        owners.insert(name, module);
                    }
                }
            }
        }
        problems
    }

    /// The marked (path, method) pairs ([`Routes::no_store`], [`Routes::no_index`],
    /// [`Routes::body_limit`]).
    pub(super) fn marks(&self) -> &RouteMarkTable {
        &self.marks
    }

    // Cho kernel ghép vào router của module (chỗ duy nhất kiểu của utoipa-axum lộ ra, trong crate).
    pub(crate) fn into_router(self) -> OpenApiRouter {
        self.router
    }

    pub(crate) fn as_router(&self) -> &OpenApiRouter {
        &self.router
    }
}

// Hạng thử nghiệm (feature `unstable`), như `AppRouter::from_axum`: test của kernel dựng route bằng `#[utoipa::path]`
// viết tay — kể cả tài liệu cố ý sai mà `#[endpoint]` không cho viết, để kiểm `lint`. Bản dựng mặc định không có,
// nên chữ ký ổn định không nhắc thư viện sinh tài liệu.
#[cfg(feature = "unstable")]
impl<S> From<OpenApiRouter<S>> for Routes<S> {
    /// Routes written with the documentation library directly (experimental tier: feature `unstable`), for tests.
    fn from(router: OpenApiRouter<S>) -> Self {
        Routes { router, repeated_webhooks: Vec::new(), marks: RouteMarkTable::new() }
    }
}

impl<S> std::fmt::Debug for Routes<S> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Routes").finish_non_exhaustive()
    }
}

/// The [`Routes`] of the endpoints named (functions with `#[endpoint]`), in order:
/// `routes![list_notes, create_note].with_state(service)`.
#[macro_export]
macro_rules! routes {
    ($($handler:path),+ $(,)?) => {{
        let routes = $crate::http::Routes::new();
        $(
            let routes = {
                let doc = <$handler as $crate::http::Endpoint>::__describe();
                let router = doc.__filters().into_iter().fold(
                    $crate::__private::axum::routing::MethodRouter::new(),
                    |router, filter| router.on(filter, $handler),
                );
                routes.__add(doc, router)
            };
        )+
        routes
    }};
}
