//! `POST /api/v1/graphql`: GraphQL over the same REST handlers. The schema is projected from the
//! OpenAPI document when the server starts (`crate::graphql`); each field runs its REST operation through a
//! sub-router holding every module route and the layers a REST request meets inside the server (limits per
//! address, per API key and per tenant, permissions, agent approval, quota, idempotency, language, error
//! normalization). Like the sync batch, the sub-router does not contain this route: no reference cycle.
//!
//! The endpoint itself needs no sign-in: each field checks what its REST endpoint checks. Limits: body size, no
//! batching (a JSON array), number of root fields, depth and complexity (`AUTOXIDE_GRAPHQL_*`).

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa::openapi::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::error::{Error, ErrorKind};
use crate::graphql::{Caller, GraphqlConfig, classify_errors, root_fields};
use crate::response::Problem;

impl super::Api {
    /// The GraphQL schema projected from the OpenAPI document, in SDL (kept in `docs/schema.graphql`). An error
    /// lists what could not be projected (a relation naming an unknown type or operation).
    pub fn graphql_schema(&self) -> Result<String, String> {
        if !self.graphql_problems.is_empty() {
            return Err(format!(
                "the GraphQL schema is incomplete:\n  - {}",
                self.graphql_problems.join("\n  - ")
            ));
        }
        self.graphql
            .schema
            .get()
            .map(async_graphql::dynamic::Schema::sdl)
            .ok_or_else(|| "the GraphQL schema could not be built (see the log)".to_owned())
    }
}

// Chiếu OpenAPI thành schema GraphQL và đặt vào `state`; trả các khai báo không dùng được. Lỗi dựng schema chỉ
// ghi log (endpoint trả 500 nêu rõ), không chặn REST.
pub(super) fn build(
    state: &GraphqlState,
    setup: &crate::graphql::GraphqlSetup,
    openapi: &OpenApi,
    routes: &[(&'static str, OpenApiRouter)],
) -> Vec<String> {
    if !setup.config.enabled {
        return Vec::new();
    }
    let document = match serde_json::to_value(openapi) {
        Ok(document) => document,
        Err(error) => return vec![format!("cannot read the OpenAPI document: {error}")],
    };
    let modules: Vec<&str> = routes.iter().map(|(name, _)| *name).collect();
    match crate::graphql::project(&document, &modules, setup) {
        Ok(projected) => {
            let _ = state.schema.set(projected.schema);
            for problem in &projected.problems {
                tracing::error!(problem = %problem, "GraphQL relation skipped");
            }
            projected.problems
        }
        Err(error) => {
            tracing::error!(error = %error, "the GraphQL schema could not be built");
            vec![error]
        }
    }
}

// Router con chạy field: route của module, bọc các lớp một request REST gặp bên trong máy chủ — như lô ghi đồng bộ
// (thân, panic, chuẩn hoá lỗi, ngôn ngữ, idempotency), thêm chặn NUL trong URL, hạn chót của field NẰM TRONG lớp
// idempotency (hết giờ giữa chừng thì lưu "không rõ kết quả" như REST, gọi lại không làm hai lần), giới hạn theo
// địa chỉ và log. Xác thực, sổ database đi theo extension do `Caller` chép.
pub(super) fn sub_router(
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
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            super::body_limit::limit(body_limits.clone(), request, next)
        }))
        .layer(middleware::from_fn(super::app::refuse_nul_in_url))
        .layer(middleware::from_fn(super::timeout::call_deadline))
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(super::problem::PanicToProblem))
        .layer(middleware::map_response(super::problem::normalize))
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            super::language::localize(translations.clone(), request, next)
        }))
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            super::idempotency::idempotency(idempotency.clone(), request, next)
        }))
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            super::rate_limit::limit(limiter.clone(), request, next)
        }))
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            super::language::localize_outer(outer_translations.clone(), request, next)
        }))
        .layer(middleware::from_fn(move |request: Request, next: Next| {
            super::log::log_requests(request_log.clone(), request, next)
        }))
}

/// Path of the GraphQL endpoint.
pub const GRAPHQL_PATH: &str = "/api/v1/graphql";

/// State of the endpoint; the schema and the sub-router are filled in at the end of `http::build`.
pub(super) struct GraphqlState {
    pub(super) config: GraphqlConfig,
    pub(super) request_timeout: Duration,
    pub(super) translations: Arc<crate::i18n::Translations>,
    pub(super) schema: OnceLock<async_graphql::dynamic::Schema>,
    pub(super) router: OnceLock<Router>,
    // Câu trả lời của câu chỉ hỏi introspection (schema không đổi sau khi khởi động, không theo người gọi).
    pub(super) introspection: crate::graphql::IntrospectionCache,
    // Giới hạn theo địa chỉ (chung với REST): lần dựng introspection không trúng cache tính `SCHEMA_WEIGHT` lượt.
    pub(super) limiter: OnceLock<Option<Arc<super::rate_limit::RateLimiter>>>,
}

pub(super) fn routes(state: Arc<GraphqlState>) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(graphql)).with_state(state)
}

/// A GraphQL request (GraphQL over HTTP, `application/json`).
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GraphqlRequest {
    /// The query or mutation document.
    #[schema(
        example = "{ organizations_list_units(first: 10) { nodes { id name } pageInfo { endCursor } } }"
    )]
    query: String,
    /// Which operation of `query` to run, when it holds several.
    operation_name: Option<String>,
    /// Values of the variables the operation declares.
    variables: Option<serde_json::Map<String, serde_json::Value>>,
    /// Protocol extensions some clients send (e.g. persisted query hashes); accepted and ignored.
    #[schema(value_type = Option<Object>)]
    #[allow(dead_code)]
    extensions: Option<serde_json::Value>,
}

/// A GraphQL response: `data` with what could be read, `errors` for each field (or the whole request) that
/// failed.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct GraphqlResponse {
    /// The selected fields; a field that failed is `null`. Absent when the request failed before running.
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<serde_json::Value>,
    /// What failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<GraphqlError>,
    /// `etags`: the `ETag` of each top-level field whose REST answer has one, by response key (alias or field
    /// name). Send it back in the field's `if_match` to change the record only if nobody changed it since.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    extensions: Option<serde_json::Value>,
}

/// One error of a GraphQL response.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct GraphqlError {
    /// What went wrong and what to change, in the language of `Accept-Language` for REST errors.
    message: String,
    /// Where in the query (line, column).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    locations: Vec<GraphqlLocation>,
    /// Which field failed: names and list indexes from the root.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    path: Vec<GraphqlPathSegment>,
    /// `code`: the stable code (the REST `code` for a field error); `status`: the REST status; other members of
    /// the REST problem (`errors`, `current`…), `retry_after`, or `approval` for a command waiting for approval.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    extensions: Option<serde_json::Value>,
}

/// One step of an error path: a field name (or alias), or an index in a list.
#[derive(Debug, Serialize, ToSchema)]
#[serde(untagged)]
pub(crate) enum GraphqlPathSegment {
    Field(String),
    Index(usize),
}

/// A position in a GraphQL document.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct GraphqlLocation {
    line: usize,
    column: usize,
}

/// Run a GraphQL query or mutation.
///
/// The schema mirrors the REST API: each `GET` operation is a `Query` field and each other JSON operation a
/// `Mutation` field, named by its `operationId`, with its path, query and body (`input`) as arguments. Lists are
/// Relay connections (`first` / `after`). Each field runs the REST endpoint with your credentials (send them as
/// for REST): the same permissions, tenant, rate limits (one request per root field), idempotency
/// (`idempotency_key`) and agent approval (`approval`). A failed field is `null` with an error whose
/// `extensions.code` is the REST `code`. A root field's REST `ETag` comes back in `extensions.etags` (keyed by
/// alias or name): send it as `if_match`. At most 20 root fields, depth 10, complexity 1000, a 64 KiB body;
/// no batching, no subscriptions (`AUTOXIDE_GRAPHQL_*` settings). The schema is at `docs/schema.graphql`, or ask
/// for it (introspection).
#[utoipa::path(
    post,
    path = "/api/v1/graphql",
    tag = "graphql",
    operation_id = "graphql",
    extensions(("x-public" = json!(true))),
    security((), ("bearer" = []), ("apiKey" = [])),
    request_body = GraphqlRequest,
    responses(
        (status = 200, description = "The result: `data` and, when something failed, `errors` (each with `extensions.code`).", body = GraphqlResponse),
        (status = 400, description = "The body is not JSON (`invalid_json`) or is a batch (`graphql_batch_unsupported`: send one request at a time).", body = Problem),
        (status = 401, description = "The credentials sent do not hold (expired, revoked…); the same codes as REST: refresh them and send again.", body = Problem),
        (status = 403, description = "The credentials may not be used here (another tenant's: `tenant_mismatch`, an address the API key does not allow…); the same codes as REST.", body = Problem),
        (status = 422, description = "The body is not a GraphQL request (`invalid_body`: unknown member, wrong type).", body = Problem),
        (status = 404, description = "GraphQL is turned off on this server; code `graphql_disabled`.", body = Problem),
        (status = 413, description = "The body is larger than the limit; code `payload_too_large`.", body = Problem),
        (status = 415, description = "The body is not `application/json`; code `unsupported_media_type`.", body = Problem),
    )
)]
async fn graphql(
    State(state): State<Arc<GraphqlState>>,
    request: Request,
) -> Result<Response, Error> {
    if !state.config.enabled {
        return Err(Error::new(
            ErrorKind::NotFound,
            "graphql_disabled",
            "GraphQL is turned off on this server. Use the REST API (/api/v1/openapi.json), or set \
             AUTOXIDE_GRAPHQL=true and restart.",
        ));
    }
    let json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"));
    if !json {
        return Err(Error::new(
            ErrorKind::UnsupportedMediaType,
            "unsupported_media_type",
            "The content type is not supported. Send JSON with `content-type: application/json`.",
        ));
    }
    // Hạn chót của mọi field: trước hạn của cả request một khoảng, để lớp idempotency kịp ghi "không rõ kết quả".
    let deadline = super::timeout::inner_deadline(request.extensions(), state.request_timeout);
    let (mut parts, body) = request.into_parts();
    let limit = state.config.max_body_bytes;
    let bytes = axum::body::to_bytes(body, limit).await.map_err(|error| {
        if super::is_too_large(&error) {
            super::body_limit::too_large(limit)
        } else {
            Error::new(ErrorKind::BadRequest, "bad_request", "The request could not be processed.")
        }
    })?;
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'[') {
        return Err(Error::new(
            ErrorKind::BadRequest,
            "graphql_batch_unsupported",
            "Batched GraphQL requests are not accepted: send one request (a JSON object) at a time, or \
             select several fields in one query.",
        ));
    }
    let input: GraphqlRequest = serde_json::from_slice(&bytes).map_err(|error| {
        if error.is_data() {
            Error::new(
                ErrorKind::Validation,
                "invalid_body",
                "The request body is invalid: {detail}",
            )
            .with_param("detail", error.to_string())
        } else {
            Error::new(
                ErrorKind::BadRequest,
                "invalid_json",
                "The request body is not valid JSON: {detail}",
            )
            .with_param("detail", error.to_string())
        }
    })?;
    let (Some(schema), Some(router)) = (state.schema.get(), state.router.get()) else {
        return Err(Error::internal("the GraphQL schema is not built"));
    };
    // Trước khi parse: parser đệ quy theo độ lồng không giới hạn (tràn stack = cả tiến trình chết).
    // Lỗi riêng của GraphQL dịch theo `code` như lỗi REST (lỗi trả bằng `Err` đi qua lớp ngôn ngữ của router).
    let language = crate::i18n::Language::negotiate(
        parts.headers.get(header::ACCEPT_LANGUAGE).and_then(|value| value.to_str().ok()),
    );
    let refuse =
        |error: Error| refused(&state.translations.message(&error, language), error.code());
    // Một lượt quét chữ cho mọi trần trước khi parse.
    let shape = crate::graphql::scan(&input.query);
    // Chuỗi khối không đóng: parser dò tới hết thân ở mỗi chỗ như vậy (bậc hai theo thân); query thật không có.
    if shape.unclosed_block {
        return Ok(refuse(
            Error::new(
                ErrorKind::BadRequest,
                "graphql_invalid_query",
                "The query is invalid: {detail}",
            )
            .with_param("detail", "a block string is not closed"),
        ));
    }
    let nesting_cap = state.config.max_depth.saturating_mul(2).saturating_add(16).max(64);
    if shape.deepest > nesting_cap {
        return Ok(refuse(Error::new(
            ErrorKind::BadRequest,
            "graphql_too_deep",
            "The query nests brackets too deeply.",
        )));
    }
    if shape.longest_name > MAX_NAME_BYTES {
        return Ok(refuse(
            Error::new(
                ErrorKind::BadRequest,
                "graphql_name_too_long",
                "A name in the query is longer than {max} characters; use shorter names.",
            )
            .with_param("max", MAX_NAME_BYTES),
        ));
    }
    if shape.tokens > MAX_TOKENS {
        return Ok(refuse(
            Error::new(
                ErrorKind::BadRequest,
                "graphql_too_many_tokens",
                "The query has more than {max} names, values and punctuation marks; split it into several requests.",
            )
            .with_param("max", MAX_TOKENS),
        ));
    }
    let mut request = async_graphql::Request::new(input.query);
    if let Some(name) = &input.operation_name {
        request = request.operation_name(name.clone());
    }
    // Cỡ từng biến để tính số bản sao thư viện sẽ dựng; giá trị chuyển hẳn vào request, không giữ bản thứ hai.
    let variables = input.variables.unwrap_or_default();
    let variable_weights = crate::graphql::variable_weights(&variables);
    if !variables.is_empty() {
        request = request
            .variables(async_graphql::Variables::from_json(serde_json::Value::Object(variables)));
    }
    // Chỉ giữ operation sẽ chạy và fragment nó với tới: nhiều rule kiểm hợp lệ chạy trên cả document, theo từng
    // operation × mọi fragment, và thư viện giữ mọi lỗi trong bộ nhớ.
    // Lỗi cú pháp: giữ lỗi của lần parse này và trả nó, không chạy `execute` (thư viện không nhớ lỗi, sẽ parse lại).
    let mut syntax_error = None;
    let pruned = match request.parsed_query() {
        Ok(document) => match crate::graphql::prune(document, input.operation_name.as_deref()) {
            Some(pruned) => Some(pruned),
            None => {
                return Ok(refuse(Error::new(
                    ErrorKind::BadRequest,
                    "graphql_operation_required",
                    "Name the operation to run in `operationName`: the document has several operations, or \
                     none with that name.",
                )));
            }
        },
        Err(error) => {
            syntax_error = Some(error);
            None
        }
    };
    // Biến không gửi trong object đầu vào: field vắng, không phải `null` (PATCH qua GraphQL không được xoá dữ liệu người
    // gọi không nhắc tới) — mặt nạ theo field gốc, áp lúc dựng request REST.
    let mut absent = crate::graphql::AbsentMasks::new();
    if let Some(pruned) = pruned {
        let variables = &request.variables;
        absent = crate::graphql::absent_masks(&pruned, |name| variables.contains_key(name));
        request.set_parsed_query(pruned);
    }
    if syntax_error.is_none()
        && let Ok(document) = request.parsed_query()
    {
        // Trước mọi phép đếm đệ quy theo chuỗi spread (chuỗi dài làm tràn stack); thư viện cũng từ chối > 32 tầng.
        if crate::graphql::spread_depth(document) > MAX_SPREAD_DEPTH {
            return Ok(refuse(Error::new(
                ErrorKind::BadRequest,
                "graphql_too_deep",
                "The query nests brackets too deeply.",
            )));
        }
        if root_fields(document, input.operation_name.as_deref())
            .is_some_and(|count| count > state.config.max_root_fields)
        {
            return Ok(refuse(
                Error::new(
                    ErrorKind::BadRequest,
                    "graphql_too_many_fields",
                    "The query selects more than {max} top-level fields; split it into several requests.",
                )
                .with_param("max", state.config.max_root_fields),
            ));
        }
        // Trước bước kiểm hợp lệ của `async-graphql`, vốn mở từng fragment và nổ lũy thừa với "fragment bomb".
        if crate::graphql::expanded_size(document, state.config.max_complexity)
            > state.config.max_complexity
        {
            return Ok(refuse(Error::new(
                ErrorKind::BadRequest,
                "graphql_too_complex",
                "Query is too complex.",
            )));
        }
        // Mỗi phần viết sai (field, spread, directive, đối số, biến) là một lỗi kiểm hợp lệ, và rule gộp field so mọi
        // field cùng tên trả về với field đầu (mỗi đối số khác một lỗi — bình phương theo số field trùng tên, nhân số
        // set gom lại cùng fragment): chặn trước khi kiểm. Trần gấp đôi số field cho phép: một query hợp lệ
        // viết thêm đối số, directive bên cạnh mỗi field.
        // Trần cố định ở trên: số lỗi kiểm hợp lệ không được lớn theo cấu hình độ phức tạp (tới 100000).
        let max_parts = state.config.max_complexity.saturating_mul(2).min(MAX_PARTS);
        if crate::graphql::written_parts(document, max_parts) > max_parts
            || crate::graphql::merge_cost(document, max_parts) > max_parts
            || crate::graphql::variable_copies(document, &variable_weights, max_parts) > max_parts
        {
            return Ok(refuse(
                Error::new(
                    ErrorKind::BadRequest,
                    "graphql_too_many_parts",
                    "The query writes more than {max} fields, fragments, variables, directives and arguments; split \
                     it into several requests.",
                )
                .with_param("max", max_parts),
            ));
        }
        // Introspection không đi qua trần byte đầu ra của field dữ liệu: mỗi alias của nó là một bản sao schema.
        if crate::graphql::introspection_repeated(document) {
            return Ok(refuse(Error::new(
                ErrorKind::BadRequest,
                "graphql_introspection_repeated",
                "The query asks for the schema more than once: select `__schema` or `__type` once, without aliases \
                 for the same field inside it.",
            )));
        }
        // Thay trần độ sâu của thư viện: introspection chuẩn của client GraphQL lồng `ofType` sâu hơn trần của field
        // dữ liệu.
        if crate::graphql::too_deep(document, state.config.max_depth) {
            return Ok(refuse(Error::new(
                ErrorKind::BadRequest,
                "graphql_too_deep",
                "The query is nested too deeply.",
            )));
        }
    }
    // Credential gửi kèm mà hỏng (hết hạn, bị thu hồi): trả 401 / 403 như REST ngay, để client làm mới token rồi gửi
    // lại, thay vì mỗi field một lỗi trong response 200. Kết quả xác thực không đi theo các field (`Caller::new`).
    if parts.headers.contains_key(header::AUTHORIZATION)
        && let Some(authenticator) =
            parts.extensions.get::<Arc<dyn crate::access::Authenticator>>().cloned()
    {
        crate::tenancy::request::authenticate(&authenticator, &mut parts).await?;
    }
    // Câu chỉ hỏi introspection đã gặp: trả bản đã lưu, không chạy lại (dựng cả schema tốn CPU, không cần đăng nhập).
    let cache_key = match syntax_error {
        Some(_) => None,
        None => {
            let variables = std::mem::take(&mut request.variables);
            let key = request
                .parsed_query()
                .ok()
                .and_then(|document| crate::graphql::cache_key(document, &variables));
            request.variables = variables;
            key
        }
    };
    // Single-flight: request cùng khoá chưa có trong cache chờ lần dựng đầu rồi đọc cache, không dựng lại.
    let mut _flight = None;
    if let Some(key) = cache_key.as_deref() {
        if let Some(body) = state.introspection.get(key) {
            tracing::debug!(bytes = body.len(), "graphql introspection answered from cache");
            return Ok(json_reply(body));
        }
        _flight = Some(state.introspection.flight(key).await);
        if let Some(body) = state.introspection.get(key) {
            tracing::debug!(bytes = body.len(), "graphql introspection answered from cache");
            return Ok(json_reply(body));
        }
    }
    // Dựng introspection (không trúng cache) tốn CPU theo cỡ schema mà không cần đăng nhập: tính thêm lượt vào giới
    // hạn theo địa chỉ, như REST hết lượt thì `429 rate_limited`.
    let asks_schema = syntax_error.is_none()
        && request.parsed_query().ok().is_some_and(crate::graphql::asks_schema);
    // Introspection tắt thì không dựng gì: không tính thêm.
    if asks_schema
        && state.config.introspection
        && let Some(limiter) = state.limiter.get().and_then(Option::as_ref)
        && let Some(wait) = limiter.charge(parts.extensions.get(), SCHEMA_WEIGHT - 1)
    {
        return Err(super::rate_limit::refused(limiter, wait));
    }
    let mutation = request.parsed_query().ok().is_some_and(|document| {
        document.operations.iter().any(|(_, operation)| {
            operation.node.ty == async_graphql::parser::types::OperationType::Mutation
        })
    });
    let caller = Arc::new(
        Caller::new(router.clone(), &parts.headers, &parts.extensions, parts.version, deadline)
            .for_mutation(mutation)
            .with_absent(absent),
    );
    let mut response = match syntax_error {
        Some(error) => async_graphql::Response::from_errors(vec![error]),
        None => schema.execute(request.data(caller.clone())).await,
    };
    // Lớp chặn cuối: cỡ `data` trước khi serialize (chỗ ngân sách lúc dựng tính thiếu). Vượt thì bỏ `data`: query một
    // lỗi `graphql_response_too_large`; mutation thì mỗi field gốc đã chạy một lỗi `graphql_result_omitted` ở path
    // của nó (lệnh đã commit, không để client tưởng thất bại).
    let mut omitted_roots = Vec::new();
    if crate::graphql::json_size(&response.data, MAX_RESPONSE_BYTES) > MAX_RESPONSE_BYTES {
        if !mutation {
            return Ok(refuse(Error::new(
                ErrorKind::PayloadTooLarge,
                "graphql_response_too_large",
                "The answer is too large; select fewer fields or ask for smaller pages.",
            )));
        }
        if let async_graphql::Value::Object(roots) = std::mem::take(&mut response.data) {
            omitted_roots = roots
                .into_iter()
                .filter(|(_, value)| !matches!(value, async_graphql::Value::Null))
                .map(|(key, _)| key.to_string())
                .collect();
        }
    }
    classify_errors(&mut response.errors);
    // Dịch trước khi cắt: câu dịch dựng lại từ lỗi gốc với đủ tham số (đoạn query parser chép vào), nên phải cắt sau.
    crate::graphql::localize(&mut response.errors, &state.translations, language);
    for key in omitted_roots {
        let error = Error::new(
            ErrorKind::PayloadTooLarge,
            "graphql_result_omitted",
            "Done, but the result is too large to return; read it back with a query instead of running this again.",
        );
        let mut extensions = async_graphql::ErrorExtensionValues::default();
        extensions.set("code", error.code());
        let mut omitted =
            async_graphql::ServerError::new(state.translations.message(&error, language), None);
        omitted.path = vec![async_graphql::PathSegment::Field(key)];
        omitted.extensions = Some(extensions);
        response.errors.insert(0, omitted);
    }
    let omitted = crate::graphql::trim_errors(&mut response.errors, MAX_ERRORS);
    if omitted > 0 {
        let error = Error::new(
            ErrorKind::BadRequest,
            "graphql_too_many_errors",
            "{omitted} more errors were left out; fix the errors above and send the query again.",
        )
        .with_param("omitted", omitted);
        let mut extensions = async_graphql::ErrorExtensionValues::default();
        extensions.set("code", error.code());
        let mut extra =
            async_graphql::ServerError::new(state.translations.message(&error, language), None);
        extra.extensions = Some(extensions);
        response.errors.push(extra);
    }
    let errors: Vec<GraphqlError> = response
        .errors
        .into_iter()
        .map(|error| GraphqlError {
            message: error.message,
            locations: error
                .locations
                .into_iter()
                .map(|position| GraphqlLocation { line: position.line, column: position.column })
                .collect(),
            path: error
                .path
                .into_iter()
                .map(|segment| match segment {
                    async_graphql::PathSegment::Field(name) => GraphqlPathSegment::Field(name),
                    async_graphql::PathSegment::Index(index) => GraphqlPathSegment::Index(index),
                })
                .collect(),
            extensions: error
                .extensions
                .and_then(|extensions| serde_json::to_value(extensions).ok()),
        })
        .collect();
    let data =
        response.data.into_json().ok().filter(|data| !(data.is_null() && !errors.is_empty()));
    let etags = caller.etags();
    let extensions = (!etags.is_empty()).then(|| serde_json::json!({ "etags": etags }));
    let body = GraphqlResponse { data, errors, extensions };
    if let Some(key) = cache_key
        && body.errors.is_empty()
        && body.data.is_some()
        && body.extensions.is_none()
        && let Ok(bytes) = serde_json::to_vec(&body)
    {
        let bytes = axum::body::Bytes::from(bytes);
        tracing::debug!(bytes = bytes.len(), "graphql introspection answer cached");
        state.introspection.put(key, bytes.clone());
        return Ok(json_reply(bytes));
    }
    Ok(reply(body))
}

// Số lượt của giới hạn theo địa chỉ mà một lần dựng introspection tính (request đó đã tính một lượt, nên thêm
// `SCHEMA_WEIGHT - 1`). Dựng câu introspection chuẩn tốn cỡ hàng trăm ms CPU (ƯỚC LƯỢNG ~170 ms cho schema đầy đủ,
// suy từ bản debug và cỡ câu trả lời ~2 MB; chưa đo bằng bản release) so với vài ms của một request thường. Trọng số
// chọn theo con số đó: ở mặc định 600 lượt / phút, một địa chỉ dựng được ~30 lần / phút thay vì 600. Đo lại: dựng bản
// release, gửi câu introspection chuẩn khác văn bản (để không trúng cache) nhiều lần, lấy thời gian CPU của tiến trình
// chia số lần. Câu trúng cache không tính thêm.
const SCHEMA_WEIGHT: u32 = 20;

// Số lỗi nhiều nhất trong một response (sau khi bỏ lỗi trùng); phần thừa gộp thành một lỗi `graphql_too_many_errors`.
const MAX_ERRORS: usize = 50;

// Chuỗi fragment spread sâu nhất (như trần đệ quy của thư viện).
const MAX_SPREAD_DEPTH: usize = 32;

// Cỡ JSON lớn nhất của `data` một response (đo trước khi serialize): lưới cuối, sát trên ngân sách dựng giá trị lúc
// chạy (32 MiB, `graphql/execute.rs`, tính cả introspection, alias và escape) — chỉ chỗ ngân sách tính thiếu chạm tới.
const MAX_RESPONSE_BYTES: usize = 40 * 1024 * 1024;

// Trần trên của số phần viết ra / bước kiểm hợp lệ, dù `AUTOXIDE_GRAPHQL_MAX_COMPLEXITY` lớn tới đâu.
const MAX_PARTS: usize = 10_000;

// Tên dài nhất trong query (operation, biến, kiểu, field…): câu lỗi lặp lại tên, nên tên dài nhân số lỗi.
const MAX_NAME_BYTES: usize = 256;
// Trần số token trước khi parse: parser tốn CPU và bộ nhớ theo token, thân 1 MiB toàn `[]` tốn hàng trăm ms. 65 536 token
// (đo bản release: ~40 ms toàn `[]`, ~70 ms toàn tên) rộng hơn mọi query viết tay; thân mặc định 64 KiB hầu như không
// chạm tới. Dấu cách, tab, dấu phẩy không tính: thân 1 MiB toàn các ký tự đó parse dưới 30 ms.
const MAX_TOKENS: usize = 65_536;

// Request bị từ chối trước khi chạy: một lỗi GraphQL có `code`, không có `data`.
fn refused(message: &str, code: &str) -> Response {
    reply(GraphqlResponse {
        data: None,
        errors: vec![GraphqlError {
            message: message.to_owned(),
            locations: Vec::new(),
            path: Vec::new(),
            extensions: Some(serde_json::json!({ "code": code })),
        }],
        extensions: None,
    })
}

// 200 với thân JSON đã serialize (câu introspection lấy từ cache), cùng header như `reply`.
fn json_reply(body: axum::body::Bytes) -> Response {
    let mut response = Response::new(axum::body::Body::from(body));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

// 200 `application/json`, không lưu cache (kết quả theo người gọi).
fn reply(body: GraphqlResponse) -> Response {
    let mut response = axum::Json(body).into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
