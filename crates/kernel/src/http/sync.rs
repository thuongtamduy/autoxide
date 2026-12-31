//! The write batch of an offline app: `POST /api/v1/kernel/sync/batch`
//! takes the write commands queued on the device and runs EACH command like a real REST request - through
//! the module's router (authentication, permissions, agent approval), the idempotency layer,
//! error normalization and translation - so each command goes through exactly the same handler and service
//! as a REST call (architecture rule 8): there is no second write path. One failed command does not block
//! the others.
//!
//! The sub-router contains only the routes of modules that have `sync_resources` (not this route), so there
//! is no reference cycle; it is filled in after the HTTP layer finishes building the shared layers.
//!
//! Same file: `GET /api/v1/kernel/sync/resources` - the record types that can be synced, so the app knows
//! the path of the change stream and the path of the batch write.

use std::sync::{Arc, OnceLock};

use crate::http::Validate;
use axum::Router;
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use tower::ServiceExt;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::access::Principal;
use crate::error::{Error, FieldError};
use crate::http::{NoStore, ValidJson};
use crate::ops::request_log::{CallerSlot, OuterCaller};
use crate::response::{Data, Problem};
use crate::sync::SyncResource;

/// The maximum number of commands in one batch.
const MAX_OPERATIONS: usize = 100;
/// A response body of a command longer than this is not copied into the result.
const MAX_RESULT_BYTES: usize = 4 * 1024 * 1024;

/// The batch request's headers are NOT copied to the sub-commands: body, conditions and key belong to each
/// command.
const OWN_HEADERS: [header::HeaderName; 8] = [
    header::CONTENT_LENGTH,
    header::CONTENT_TYPE,
    header::TRANSFER_ENCODING,
    header::EXPECT,
    header::IF_MATCH,
    header::IF_NONE_MATCH,
    header::IF_MODIFIED_SINCE,
    header::IF_UNMODIFIED_SINCE,
];

/// The state of the two endpoints.
pub(super) struct SyncState {
    /// `(module name, declaration)`.
    pub(super) resources: Vec<(&'static str, SyncResource)>,
    /// The sub-router that runs the batch's commands; filled in at the end of `build`.
    pub(super) router: OnceLock<Router>,
    /// The request timeout: the commands are cut a little before it, inside the idempotency layer.
    pub(super) request_timeout: std::time::Duration,
}

pub(super) fn routes(state: Arc<SyncState>) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(sync_resources))
        .routes(routes!(sync_batch))
        .with_state(state)
}

/// A kind of record an offline app can keep in sync.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub(crate) struct SyncResourceView {
    /// `<module>.<name>`.
    #[schema(example = "notes.notes")]
    name: String,
    /// The list endpoint of these records; writes in a batch go under this path.
    #[schema(example = "/api/v1/notes")]
    path: String,
    /// The change feed: `GET` it with the `cursor` of the last change you applied.
    #[schema(example = "/api/v1/notes/changes")]
    changes: String,
    /// The permission needed to read them; its scope decides which records you get.
    #[schema(example = "notes.read")]
    read_permission: String,
    description: String,
}

/// List what an offline app can keep in sync.
///
/// Each kind of record has a change feed (`changes`): load the list endpoint once, then ask the
/// feed for what changed, keeping the `cursor` of the last change. Queue your writes on the device
/// and send them with `POST /api/v1/kernel/sync/batch`. Needs only to be signed in. By name
/// (`order=desc` reverses it); paged with `limit` / `cursor`.
#[utoipa::path(
    get,
    path = "/sync/resources",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_sync_resources",
    security(("bearer" = [])),
    params(crate::pagination::NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the kinds of records that can be kept in sync, by name.", body = crate::pagination::Page<SyncResourceView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn sync_resources(
    State(state): State<Arc<SyncState>>,
    _principal: Principal,
    Query(page): Query<crate::pagination::NaturalOrderPageQuery>,
) -> Result<crate::pagination::Page<SyncResourceView>, Error> {
    let page = crate::pagination::PageRequest::try_from(page)?;
    let views = state
        .resources
        .iter()
        .map(|(module, resource)| {
            let path = collection(module, resource);
            SyncResourceView {
                name: format!("{module}.{}", resource.name),
                changes: format!("{path}/changes"),
                path,
                read_permission: resource.read.name().to_owned(),
                description: resource.description.to_owned(),
            }
        })
        .collect();
    // Loại bản ghi đồng bộ được do module khai trong code (cố định theo bản build): phân trang trong bộ nhớ
    // theo tên.
    crate::pagination::page_of(views, |view| view.name.clone(), &page)
}

/// Writes queued on a device while it was offline.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BatchRequest {
    /// 1 to 100 writes, run one after the other in this order.
    operations: Vec<BatchOperation>,
}

/// One write, as you would send it to the REST endpoint.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BatchOperation {
    /// Your id for this write, 1 to 100 characters; its result carries it back.
    #[schema(example = "op-1")]
    id: String,
    method: BatchMethod,
    /// Path of the REST endpoint, under the `path` of a sync resource
    /// (`GET /api/v1/kernel/sync/resources`).
    #[schema(example = "/api/v1/notes/0190f5c2-7b1a-7cde-8f00-123456789abc")]
    path: String,
    /// Sent as the `Idempotency-Key` header. Keep it with the queued write and send the same key
    /// when you send the batch again: a write already done answers what it answered the first time.
    #[schema(example = "8b2f6a3e-5c1d-4e7f-9a0b-1c2d3e4f5a6b")]
    idempotency_key: String,
    /// Sent as the `If-Match` header: the `ETag` (`version`) of the record you changed. If someone
    /// changed it since, the result is `412` with the current record in the body's `current`.
    if_match: Option<String>,
    /// The JSON body of the write, if it has one.
    body: Option<serde_json::Value>,
}

/// HTTP method of a write.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "UPPERCASE")]
pub(crate) enum BatchMethod {
    Post,
    Put,
    Patch,
    Delete,
}

impl BatchMethod {
    fn method(self) -> Method {
        match self {
            BatchMethod::Post => Method::POST,
            BatchMethod::Put => Method::PUT,
            BatchMethod::Patch => Method::PATCH,
            BatchMethod::Delete => Method::DELETE,
        }
    }
}

/// What one write answered.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub(crate) struct BatchResult {
    /// The `id` you gave the write.
    id: String,
    /// The HTTP status the REST endpoint answered, e.g. `201`, `200`, `204`, `412`.
    #[schema(example = 200)]
    status: u16,
    /// The `ETag` header of the answer (version of the record after the write), if any.
    etag: Option<String>,
    /// The `Location` header of the answer (the record created), if any.
    location: Option<String>,
    /// The JSON body of the answer: `{"data": …}`, or a problem (`code`, `detail`…) when the write
    /// failed; `null` when the answer has no body.
    body: Option<serde_json::Value>,
}

/// Send writes queued while offline.
///
/// Runs each write, in order, exactly as its REST endpoint would (same permissions, checks and
/// answers), and answers one result per write; a failed write does not stop the others. Give each
/// write an `idempotency_key` and keep it: sending the batch again does not repeat what was done.
/// Send the record's `ETag` in `if_match`: a write over someone else's change answers `412` with
/// the current record. Each write needs the permission of its endpoint. Each write counts as one
/// request against the rate limits (per address, per API key, per tenant), on top of the batch
/// request: a write over a limit answers `429` (`rate_limited` or `tenant_rate_limited`) in its
/// result and is not run; send it again later with the same key. The answer of the batch
/// itself is not kept. With the results in hand, send again only the writes that answered `429` or
/// `503`; if the answer was lost, send the whole batch again. Either way use a new `Idempotency-Key`
/// header and keep the `idempotency_key` of each write.
#[utoipa::path(
    post,
    path = "/sync/batch",
    extensions(("x-permissions" = json!([]))),
    operation_id = "sync_batch",
    security(("bearer" = [])),
    request_body = BatchRequest,
    responses(
        (status = 200, description = "One result per write, in the order sent.", body = Data<Vec<BatchResult>>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "The batch is invalid (no writes, more than 100, a path outside the sync resources…); see `errors`. Nothing was run.", body = Problem),
    )
)]
async fn sync_batch(
    State(state): State<Arc<SyncState>>,
    _principal: Principal,
    parts: Parts,
    ValidJson(input): ValidJson<BatchRequest>,
) -> Result<Response, Error> {
    check(&state.resources, &input)?;
    let router = state.router.get().ok_or_else(|| Error::internal("sync router not ready"))?;
    // Hạn chót của mọi lệnh, trước hạn của cả request lô một khoảng: lệnh đang chạy bị cắt BÊN TRONG lớp idempotency
    // (lưu "không rõ kết quả", gửi lại cùng key không làm hai lần); lệnh chưa bắt đầu thì không chạy (gửi lại an toàn).
    let deadline = super::timeout::inner_deadline(&parts.extensions, state.request_timeout);
    // Cỡ cấp phát cố định, không theo số lệnh client gửi (`check` đã chặn quá `MAX_OPERATIONS`).
    let mut results = Vec::with_capacity(MAX_OPERATIONS);
    for operation in input.operations {
        results.push(run(router, &parts, operation, deadline).await?);
    }
    // Response lô không bao giờ được lưu, cả ở lớp idempotency bao ngoài: nó gộp thân của từng
    // lệnh, mà mỗi lệnh đã giữ kết quả theo key riêng và theo đúng luật của route đó (`no-store`, lỗi tạm, chờ duyệt).
    // Gửi lại cùng header thì từng lệnh tự trả lời: đã xong thì phát lại, chưa chạy hay lỗi tạm thì chạy.
    let mut response = NoStore(Data { data: results }).into_response();
    response.extensions_mut().insert(super::idempotency::RetryLater::Passing);
    Ok(response)
}

/// Whether `path` is the write batch's. It writes nothing of its own: each write inside has its own idempotency key.
pub(super) fn is_batch(path: &str) -> bool {
    path.strip_prefix(super::API_PREFIX).is_some_and(|rest| rest == "/kernel/sync/batch")
}

/// Validates the whole batch before running any command; reports every error at once.
fn check(resources: &[(&'static str, SyncResource)], input: &BatchRequest) -> Result<(), Error> {
    let mut problems = Vec::new();
    if input.operations.is_empty() || input.operations.len() > MAX_OPERATIONS {
        problems.push(
            FieldError::new("operations", "length", "must hold 1 to {max} writes")
                .with_param("max", MAX_OPERATIONS),
        );
    }
    for (index, operation) in input.operations.iter().enumerate() {
        if !(1..=100).contains(&operation.id.chars().count()) {
            problems.push(FieldError::new(
                format!("operations[{index}].id"),
                "length",
                "must be 1 to 100 characters",
            ));
        }
        if !allowed(resources, &operation.path) {
            problems.push(FieldError::new(
                format!("operations[{index}].path"),
                "invalid",
                "must be a path under a sync resource (`GET /api/v1/kernel/sync/resources`)",
            ));
        }
        if operation.idempotency_key.trim().is_empty() {
            problems.push(FieldError::new(
                format!("operations[{index}].idempotency_key"),
                "required",
                "is required: keep one key per queued write",
            ));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

/// The list path of resource type `resource` of module `module`.
fn collection(module: &str, resource: &SyncResource) -> String {
    format!("{}/{module}{}", super::API_PREFIX, resource.path)
}

/// `path` is a valid URI path (no space, only ASCII) under the path of a syncable type, with no odd segments
/// (`..`, `//`).
fn allowed(resources: &[(&'static str, SyncResource)], path: &str) -> bool {
    // Kiểm trước khi chạy lệnh nào: đường dẫn hỏng phát hiện lúc chạy thì các lệnh trước đã ghi rồi.
    // Chữ không ASCII phải mã hoá phần trăm (RFC 3986); `Uri` của thư viện vẫn nhận chúng.
    if !path.is_ascii() || path.parse::<axum::http::Uri>().is_err() {
        return false;
    }
    let bare = path.split(['?', '#']).next().unwrap_or_default();
    if bare.contains("//") || bare.split('/').any(|segment| segment == "." || segment == "..") {
        return false;
    }
    resources.iter().any(|(module, resource)| {
        let base = collection(module, resource);
        bare == base || bare.strip_prefix(&base).is_some_and(|rest| rest.starts_with('/'))
    })
}

/// On a command that must not run: the layer inside the request log ([`refuse_unsent`]) answers with this error.
#[derive(Clone)]
struct NotSent(Arc<Error>);

/// Answers a command marked [`NotSent`]; the others pass.
// Đi qua router như mọi lệnh thay vì trả lỗi ngay trong `run`: nhật ký có dòng với đường dẫn MẪU của route (đường dẫn thô
// không bao giờ vào nhật ký), và lỗi được dịch ở cùng một chỗ.
async fn refuse_unsent(request: Request, next: Next) -> Response {
    match request.extensions().get::<NotSent>() {
        Some(NotSent(error)) => error.replay().into_response(),
        None => next.run(request).await,
    }
}

/// Runs one command through the sub-router with the identity of the batch request.
async fn run(
    router: &Router,
    parts: &Parts,
    operation: BatchOperation,
    deadline: tokio::time::Instant,
) -> Result<BatchResult, Error> {
    // Lô hết giờ trước khi tới lượt: lệnh không chạy, gửi lại an toàn.
    let late = tokio::time::Instant::now() >= deadline;
    let mut not_sent = late.then(super::timeout::not_started);
    let body = match &operation.body {
        Some(value) => Body::from(serde_json::to_vec(value).map_err(Error::internal)?),
        None => Body::empty(),
    };
    let mut request = Request::new(body);
    *request.method_mut() = operation.method.method();
    // `check` đã kiểm đường dẫn là URI hợp lệ; lỗi ở đây chỉ còn là lỗi của lệnh này, không của cả lô.
    match operation.path.parse() {
        Ok(uri) => *request.uri_mut() = uri,
        Err(_) => not_sent = Some(invalid_path()),
    }
    *request.version_mut() = parts.version;
    // Danh tính, khách, ngôn ngữ đi theo request lô; thân và điều kiện là của từng lệnh.
    let headers = request.headers_mut();
    for (name, value) in &parts.headers {
        if !OWN_HEADERS.contains(name) && name.as_str() != "idempotency-key" {
            headers.append(name.clone(), value.clone());
        }
    }
    if operation.body.is_some() {
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    }
    match HeaderValue::from_str(&operation.idempotency_key) {
        Ok(key) => {
            headers.insert("idempotency-key", key);
        }
        Err(_) => {
            not_sent.get_or_insert_with(|| {
                Error::validation(vec![FieldError::new(
                    "idempotency_key",
                    "invalid",
                    "must be visible ASCII characters",
                )])
            });
        }
    }
    if let Some(version) = &operation.if_match {
        match HeaderValue::from_str(version) {
            Ok(value) => {
                headers.insert(header::IF_MATCH, value);
            }
            Err(_) => {
                not_sent.get_or_insert_with(crate::version::changed);
            }
        }
    }
    // Phần mở rộng theo danh sách trắng (bộ xác thực, sổ database, địa chỉ client…): không mang kết
    // quả xác thực hay dấu "đã đếm" của request lô, nên mỗi lệnh xác thực lại và được tính một lượt ở cả ba giới hạn
    // (theo địa chỉ ở router con, theo API key khi xác thực, theo khách ở route của module).
    *request.extensions_mut() = super::kept_extensions(&parts.extensions);
    request.extensions_mut().insert(super::CallDeadline(deadline));
    if let Some(caller) = parts.extensions.get::<CallerSlot>() {
        request.extensions_mut().insert(OuterCaller(caller.clone()));
    }
    if let Some(error) = not_sent {
        request.extensions_mut().insert(NotSent(Arc::new(error)));
    }
    let response = router.clone().oneshot(request).await.map_err(Error::internal)?;
    let status = response.status().as_u16();
    // Đọc header trước khi lấy thân: closure mượn response không được sống qua `await`
    // (thân response không `Sync`).
    let (etag, location) = {
        let text = |name: header::HeaderName| {
            response.headers().get(name).and_then(|value| value.to_str().ok()).map(str::to_owned)
        };
        (text(header::ETAG), text(header::LOCATION))
    };
    // Lệnh đã chạy: thân quá lớn (hay đọc lỗi) chỉ bỏ thân của kết quả này — trạng thái, ETag, Location vẫn trả; lỗi
    // cả lô ở đây làm client mất kết quả của mọi lệnh đã chạy.
    let body = match axum::body::to_bytes(response.into_body(), MAX_RESULT_BYTES).await {
        Ok(bytes) if !bytes.is_empty() => serde_json::from_slice(&bytes).ok(),
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(error = %error, "sync batch result body not kept");
            None
        }
    };
    Ok(BatchResult { id: operation.id, status, etag, location, body })
}

/// A command's path that is not a valid URI.
fn invalid_path() -> Error {
    Error::validation(vec![FieldError::new(
        "path",
        "invalid",
        "must be a path under a sync resource (`GET /api/v1/kernel/sync/resources`)",
    )])
}

/// Sub-router for the sync write batch: the routes of modules that have syncable records under
/// `/api/v1/<module>`, wrapped in the layers a single command needs like a real REST request - idempotency,
/// language, error normalization, panic catching, the command's deadline (inside idempotency: a command cut
/// midway is stored as "outcome unknown"), body limit, the limit per client address, and the tenant's request log (one
/// row per command). The authenticator and
/// database registry travel with the batch request's extensions (`kept_extensions`); each command is counted against
/// the three rate limits like a request of its own.
pub(super) fn sync_router(
    routes: Vec<(&'static str, OpenApiRouter)>,
    body_limits: Arc<super::body_limit::BodyLimits>,
    translations: Arc<crate::i18n::Translations>,
    idempotency: Option<Arc<super::idempotency::Settings>>,
    limiter: Option<Arc<super::rate_limit::RateLimiter>>,
    request_log: Option<crate::ops::request_log::RequestLog>,
) -> Router {
    let outer_translations = translations.clone();
    let mut router = Router::new();
    for (name, routes) in routes {
        router = router.nest(&format!("{}/{name}", super::API_PREFIX), Router::from(routes));
    }
    router
        .layer(axum::extract::DefaultBodyLimit::disable())
        .layer(axum::middleware::from_fn(move |request: Request, next: Next| {
            super::body_limit::limit(body_limits.clone(), request, next)
        }))
        // `%00` trong path / query của lệnh: như router chính (Postgres lỗi 500, SQLite thì không).
        .layer(axum::middleware::from_fn(super::app::refuse_nul_in_url))
        .layer(axum::middleware::from_fn(super::timeout::call_deadline))
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(super::problem::PanicToProblem))
        .layer(axum::middleware::map_response(super::problem::normalize))
        .layer(axum::middleware::from_fn(move |request: Request, next: Next| {
            super::language::localize(translations.clone(), request, next)
        }))
        .layer(axum::middleware::from_fn(move |request: Request, next: Next| {
            super::idempotency::idempotency(idempotency.clone(), request, next)
        }))
        .layer(axum::middleware::from_fn(move |request: Request, next: Next| {
            super::rate_limit::limit(limiter.clone(), request, next)
        }))
        .layer(axum::middleware::from_fn(refuse_unsent))
        .layer(axum::middleware::from_fn(move |request: Request, next: Next| {
            super::language::localize_outer(outer_translations.clone(), request, next)
        }))
        .layer(axum::middleware::from_fn(move |request: Request, next: Next| {
            super::log::log_requests(request_log.clone(), request, next)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::Permission;

    #[test]
    fn chi_nhan_duong_dan_duoi_loai_dong_bo_duoc() {
        const READ: Permission = Permission::new("notes.read", "Read.");
        let resources = [("notes", SyncResource::new("notes", "", READ, "Notes."))];
        assert!(allowed(&resources, "/api/v1/notes"));
        assert!(allowed(&resources, "/api/v1/notes/abc?x=1"));
        assert!(!allowed(&resources, "/api/v1/notesx"));
        assert!(!allowed(&resources, "/api/v1/notes/../kernel/sync/batch"));
        assert!(!allowed(&resources, "/api/v1/notes//x"));
        assert!(!allowed(&resources, "/api/v1/kernel/sync/batch"));
        assert!(!allowed(&resources, "/api/v1/notes/x y"), "not a URI: space");
        assert!(!allowed(&resources, "/api/v1/notes/é"), "not a URI: not ASCII");
    }
}
