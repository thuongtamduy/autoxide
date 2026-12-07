// Chạy một field GraphQL bằng chính handler REST: dựng request HTTP nội bộ (danh tính, khách, ngôn ngữ của request
// GraphQL; đối số thành path / query / header / thân) rồi gửi vào router con — các route của module cùng mọi lớp mà
// một request REST đi qua bên trong (giới hạn theo địa chỉ, theo khách, permission, duyệt của agent, gói,
// idempotency, ngôn ngữ, chuẩn hoá lỗi). Không có đường ghi thứ hai (luật kiến trúc 8).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_graphql::dynamic::FieldValue;
use async_graphql::{ErrorExtensions, Name, Value};
use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Extensions, HeaderMap, HeaderName, HeaderValue, Method, Version, header};
use serde_json::Value as Json;

use crate::error::{Error, ErrorKind};
use tower::ServiceExt;

use super::relation::Relation;
use super::shape::{self, Shape};

// Thân response của một field dài hơn mức này thì báo lỗi (như lô ghi đồng bộ).
const MAX_RESULT_BYTES: usize = 4 * 1024 * 1024;
// Một lô nạp quan hệ mang tối đa chừng này id.
pub(super) const BATCH: usize = 100;
// Quan hệ `many` theo `next_cursor` tối đa chừng này trang cho một lô.
const MAX_RELATION_PAGES: usize = 10;
// Mỗi request GraphQL gọi REST nhiều nhất chừng này lần (field gốc + lô quan hệ + trang của lô), chạy đồng thời
// nhiều nhất `MAX_CONCURRENT_CALLS` (không vét pool kết nối database), và tạo ra nhiều nhất `MAX_OUTPUT_BYTES` byte
// giá trị lá.
const MAX_CALLS: usize = 50;
const MAX_CONCURRENT_CALLS: usize = 4;
const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;
// Tổng byte thân REST một request GraphQL đọc về: thân đã parse được giữ tới khi trả lời xong (kể cả phần không ai
// chọn), và một số nhỏ trong JSON chiếm 32 byte khi đã parse — 20 alias cùng đọc một bản ghi lớn giữ 20 bản cùng lúc.
const MAX_BODY_BYTES_TOTAL: usize = 16 * 1024 * 1024;

// Header của request GraphQL KHÔNG chép sang request nội bộ: thân, điều kiện, khoá và duyệt là của từng field;
// nén để đọc thẳng JSON.
const OWN_HEADERS: [HeaderName; 13] = [
    header::CONTENT_LENGTH,
    header::CONTENT_TYPE,
    header::TRANSFER_ENCODING,
    header::EXPECT,
    header::ACCEPT,
    header::ACCEPT_ENCODING,
    header::IF_MATCH,
    header::IF_NONE_MATCH,
    header::IF_MODIFIED_SINCE,
    header::IF_UNMODIFIED_SINCE,
    header::RANGE,
    header::IF_RANGE,
    header::CONNECTION,
];

// Nơi đặt một đối số trong request REST.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Path,
    Query,
    Header,
    Body,
}

// Một đối số của field: tên GraphQL, tên trên dây (tham số / header), kiểu.
#[derive(Debug, Clone)]
pub(super) struct Arg {
    pub(super) name: String,
    pub(super) wire: String,
    pub(super) place: Place,
    pub(super) shape: Shape,
    pub(super) required: bool,
    pub(super) description: Option<String>,
}

// Kết quả của operation.
#[derive(Debug, Clone)]
pub(super) enum ResultKind {
    /// `{"data": T}` → `T`.
    Data(Shape),
    /// `Page<T>` → connection.
    Page(Shape),
    // Thân khác (không bọc envelope) → nguyên thân.
    Whole(Shape),
    // Không thân (204) → `true`.
    Empty,
}

// Một operation REST đã chiếu thành field.
#[derive(Debug)]
pub(super) struct Operation {
    pub(super) id: String,
    pub(super) method: Method,
    pub(super) path: String,
    pub(super) args: Vec<Arg>,
    pub(super) result: ResultKind,
    pub(super) description: String,
    pub(super) deprecated: bool,
}

// Một trang đã đọc: giá trị cha của connection.
pub(super) struct PageValue {
    pub(super) edges: Vec<EdgeValue>,
    pub(super) next_cursor: Option<String>,
    pub(super) total: Option<i64>,
}

// Một phần tử của trang.
pub(super) struct EdgeValue {
    pub(super) node: Json,
    pub(super) cursor: Option<String>,
}

// Người gọi của một request GraphQL: router con và phần của request gốc mà mọi field dùng lại.
pub(crate) struct Caller {
    router: Router,
    headers: HeaderMap,
    extensions: Extensions,
    version: Version,
    batches: std::sync::Mutex<HashMap<String, Arc<Batch>>>,
    // Hạn chót của cả request GraphQL (theo timeout của request): field bắt đầu sau đó không chạy; field đang chạy bị
    // cắt bên trong lớp idempotency (`CallDeadline`) để kết quả "không rõ" được ghi lại như REST.
    deadline: tokio::time::Instant,
    calls: AtomicUsize,
    permits: tokio::sync::Semaphore,
    output: AtomicUsize,
    // Lỗi vượt ngân sách đầu ra đã báo chưa: chỉ báo một lần, các field sau thành `null` im lặng (mỗi lá một lỗi thì
    // chính danh sách lỗi lại phình — hàng chục nghìn lỗi bị bỏ vẫn tốn RAM và CPU).
    overrun: std::sync::atomic::AtomicBool,
    bodies: AtomicUsize,
    // Request là mutation: cây con của field gốc bị cắt vì ngân sách thì báo "đã làm, kết quả bị bỏ" ở field gốc.
    mutation: bool,
    // `ETag` REST của từng field gốc (khoá trả lời: alias hay tên field): trả trong `extensions.etags` của response để
    // client gửi lại qua `if_match` (khoá lạc quan như REST).
    etags: std::sync::Mutex<BTreeMap<String, String>>,
    // Mặt nạ biến vắng của từng field gốc (`prune::absent_masks`).
    absent: crate::graphql::AbsentMasks,
}

impl Caller {
    // Từ phần đầu của request GraphQL. Extension chép theo DANH SÁCH TRẮNG (`http::kept_extensions`, chung với lô ghi
    // đồng bộ): mỗi field xác thực và giải khách lại như một request REST (giới hạn theo API key đếm từng field).
    pub(crate) fn new(
        router: Router,
        headers: &HeaderMap,
        extensions: &Extensions,
        version: Version,
        deadline: tokio::time::Instant,
    ) -> Self {
        let mut own = HeaderMap::new();
        for (name, value) in headers {
            let skipped = OWN_HEADERS.contains(name)
                || name.as_str() == "idempotency-key"
                || name == crate::ops::approvals::APPROVAL_HEADER;
            if !skipped {
                own.append(name.clone(), value.clone());
            }
        }
        own.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        let kept = crate::http::kept_extensions(extensions);
        Caller {
            router,
            headers: own,
            extensions: kept,
            version,
            batches: std::sync::Mutex::new(HashMap::new()),
            deadline,
            calls: AtomicUsize::new(0),
            permits: tokio::sync::Semaphore::new(MAX_CONCURRENT_CALLS),
            output: AtomicUsize::new(0),
            overrun: std::sync::atomic::AtomicBool::new(false),
            bodies: AtomicUsize::new(0),
            mutation: false,
            etags: std::sync::Mutex::new(BTreeMap::new()),
            absent: crate::graphql::AbsentMasks::new(),
        }
    }

    // Mặt nạ biến vắng của các field gốc (xem trường `absent`).
    pub(crate) fn with_absent(mut self, absent: crate::graphql::AbsentMasks) -> Self {
        self.absent = absent;
        self
    }

    // Đối số `args` của field gốc có khoá trả lời `key`, bỏ các field object là biến client không gửi; `None` khi không
    // có gì để bỏ (dùng nguyên `args`).
    pub(super) fn without_absent(
        &self,
        key: &str,
        args: &async_graphql::indexmap::IndexMap<Name, Value>,
    ) -> Option<async_graphql::indexmap::IndexMap<Name, Value>> {
        let masks = self.absent.get(key)?;
        let mut args = args.clone();
        for (name, mask) in masks {
            if let Some(value) = args.get_mut(name) {
                crate::graphql::drop_absent(value, mask);
            }
        }
        Some(args)
    }

    // Ghi `ETag` của field gốc có khoá trả lời `key`.
    pub(super) fn note_etag(&self, key: &str, etag: String) {
        if let Ok(mut etags) = self.etags.lock() {
            etags.insert(key.to_owned(), etag);
        }
    }

    /// The `ETag` of each top-level field whose REST answer carried one, by response key; empty when none did.
    pub(crate) fn etags(&self) -> BTreeMap<String, String> {
        self.etags.lock().map(|etags| etags.clone()).unwrap_or_default()
    }

    // Đánh dấu request là mutation (xem trường `mutation`).
    pub(crate) fn for_mutation(mut self, mutation: bool) -> Self {
        self.mutation = mutation;
        self
    }

    pub(crate) fn is_mutation(&self) -> bool {
        self.mutation
    }

    // Trừ `bytes` vào ngân sách byte đầu ra của request: alias lặp một field chữ dài trên trang 200 phần tử nhân bản
    // giá trị nhiều lần mà độ phức tạp không thấy (mỗi field tính 1). `Err(true)` lần vượt đầu tiên (báo lỗi), sau đó
    // `Err(false)` (field thành `null`, không thêm lỗi).
    pub(crate) fn charge(&self, bytes: usize) -> Result<(), bool> {
        let used = self.output.fetch_add(bytes, Ordering::Relaxed).saturating_add(bytes);
        if used > MAX_OUTPUT_BYTES {
            return Err(!self.overrun.swap(true, Ordering::Relaxed));
        }
        Ok(())
    }

    // Ngân sách đã hết: field chưa chạy thì khỏi chạy (không gọi REST, không dựng giá trị).
    pub(crate) fn spent(&self) -> bool {
        self.output.load(Ordering::Relaxed) > MAX_OUTPUT_BYTES
    }
}

// Lỗi vượt ngân sách đầu ra (báo một lần mỗi request, xem `Caller::charge`).
pub(crate) fn overrun_error() -> async_graphql::Error {
    graphql_error(Error::new(
        ErrorKind::PayloadTooLarge,
        "graphql_response_too_large",
        "The answer is too large; select fewer fields or ask for smaller pages.",
    ))
}

// Field gốc không chạy vì ngân sách đầu ra đã hết (field trước đã dùng hết): chưa làm gì, gửi lại riêng được. Lỗi ở
// đúng path của field, để client không tưởng lệnh ghi đã chạy.
pub(crate) fn budget_not_started() -> async_graphql::Error {
    graphql_error(Error::new(
        ErrorKind::PayloadTooLarge,
        "graphql_budget_not_started",
        "Not run: earlier fields used up the size limit of the answer before this one started; nothing was done. \
         Send it again in another request.",
    ))
}

// Lệnh ghi đã chạy (đã commit) nhưng kết quả vượt ngân sách đầu ra: nói rõ đã làm, để client không gửi lại như thất
// bại (đọc lại bằng query).
pub(crate) fn result_omitted() -> async_graphql::Error {
    graphql_error(Error::new(
        ErrorKind::PayloadTooLarge,
        "graphql_result_omitted",
        "Done, but the result is too large to return; read it back with a query instead of running this again.",
    ))
}

// Gửi `operation` với đối số `args` qua router REST; trả thân JSON (`Null` khi không thân).
// Thân JSON kèm `ETag` của response REST (nếu có).
pub(super) async fn call(
    caller: &Caller,
    operation: &Operation,
    args: &async_graphql::indexmap::IndexMap<Name, Value>,
) -> Result<(Json, Option<String>), async_graphql::Error> {
    if caller.calls.fetch_add(1, Ordering::Relaxed) >= MAX_CALLS {
        return Err(graphql_error(Error::new(
            ErrorKind::BadRequest,
            "graphql_too_many_calls",
            "This query makes too many REST calls (top-level fields and relation batches); split it into \
             several requests.",
        )));
    }
    // Thân REST đọc về đã quá trần: lời gọi sau không chạy (lệnh ghi không được chạy rồi bỏ kết quả).
    if caller.bodies.load(Ordering::Relaxed) > MAX_BODY_BYTES_TOTAL {
        return Err(budget_not_started());
    }
    let mut request = rest_request(caller, operation, args)?;
    let _permit = caller.permits.acquire().await.map_err(|_| internal("permits closed"))?;
    if tokio::time::Instant::now() >= caller.deadline {
        // Hết giờ trước khi bắt đầu: chưa chạy gì, gọi lại an toàn — mã riêng như REST (`request_not_started`), khác
        // field bị cắt giữa chừng (`request_timeout`, kết quả không rõ).
        return Err(graphql_error(crate::http::not_started()));
    }
    request.extensions_mut().insert(crate::http::CallDeadline(caller.deadline));
    let response = caller
        .router
        .clone()
        .oneshot(request)
        .await
        .map_err(|_| internal("the REST call failed"))?;
    let status = response.status();
    let pending = response.extensions().get::<crate::ops::approvals::Pending>().is_some();
    let retry_after = response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    // Phiên bản bản ghi chỉ nằm trong header `ETag` (cả ở 412: bản hiện tại): giữ lại cho client gửi về qua `if_match`.
    let etag = response
        .headers()
        .get(header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    // Lệnh ghi thành công mà thân trả về quá trần: đã thực hiện, chỉ bỏ kết quả — nói rõ để client không gửi lại.
    let done = operation.method != axum::http::Method::GET && status.is_success();
    let bytes = match axum::body::to_bytes(response.into_body(), MAX_RESULT_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) if done => return Err(result_omitted()),
        // Một trang quá lớn: lỗi của người gọi (xin trang nhỏ hơn), không phải lỗi máy chủ.
        Err(_) => return Err(overrun_error()),
    };
    let read = caller.bodies.fetch_add(bytes.len(), Ordering::Relaxed).saturating_add(bytes.len());
    if read > MAX_BODY_BYTES_TOTAL {
        if done {
            return Err(result_omitted());
        }
        return Err(graphql_error(Error::new(
            ErrorKind::PayloadTooLarge,
            "graphql_response_too_large",
            "The REST answers behind this query are too large together; select fewer top-level fields or ask \
             for smaller pages.",
        )));
    }
    let json: Json = if bytes.is_empty() {
        Json::Null
    } else {
        match serde_json::from_slice(&bytes) {
            Ok(json) => json,
            // Lỗi không phải JSON (hiếm): giữ đúng status REST.
            Err(_) if !status.is_success() => Json::Null,
            Err(_) => return Err(internal("the REST answer is not JSON")),
        }
    };
    if pending {
        // Agent gọi lệnh cần duyệt: chưa làm gì; kèm yêu cầu duyệt để người gọi gửi lại với `approval`.
        let approval = Value::from_json(json.get("data").cloned().unwrap_or(Json::Null))
            .unwrap_or(Value::Null);
        return Err(async_graphql::Error::new(
            "This command waits for a person's approval. Once approved, call the field again with the same \
             arguments and `approval` set to the approval id.",
        )
        .extend_with(|_, extensions| {
            extensions.set("code", "approval_required");
            extensions.set("status", 202);
            extensions.set("approval", approval);
        }));
    }
    if !status.is_success() {
        let error = problem(status.as_u16(), &json, retry_after);
        return Err(match etag {
            Some(etag) => error.extend_with(|_, extensions| extensions.set("etag", etag)),
            None => error,
        });
    }
    Ok((json, etag))
}

// Request REST của field: đối số vào path / query / header / thân; danh tính, khách, ngôn ngữ của request GraphQL.
// Hàm đồng bộ riêng: bộ ghép query string (`form_urlencoded`) không `Sync`, không được sống qua `await` của
// `call` (future của resolver phải `Send`).
fn rest_request(
    caller: &Caller,
    operation: &Operation,
    args: &async_graphql::indexmap::IndexMap<Name, Value>,
) -> Result<Request, async_graphql::Error> {
    let mut path = operation.path.clone();
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    let mut has_query = false;
    let mut headers = caller.headers.clone();
    let mut body = None;
    for arg in &operation.args {
        let Some(value) = args.get(arg.name.as_str()).filter(|value| **value != Value::Null) else {
            continue;
        };
        match arg.place {
            Place::Path => {
                let text = checked_text(value)?;
                if text.is_empty() {
                    return Err(invalid_argument(&arg.name, "must not be empty"));
                }
                path = path.replace(&format!("{{{}}}", arg.wire), &encode_segment(&text));
            }
            Place::Query => {
                query.append_pair(&arg.wire, &checked_text(value)?);
                has_query = true;
            }
            Place::Header => {
                let name = HeaderName::from_bytes(arg.wire.as_bytes())
                    .map_err(|_| internal("invalid header name"))?;
                let value = HeaderValue::from_str(&text(value))
                    .map_err(|_| invalid_argument(&arg.name, "must be visible ASCII characters"))?;
                headers.insert(name, value);
            }
            Place::Body => {
                let json = value
                    .clone()
                    .into_json()
                    .map_err(|_| invalid_argument(&arg.name, "is not JSON"))?;
                body = Some(
                    serde_json::to_vec(&json)
                        .map_err(|_| invalid_argument(&arg.name, "is not JSON"))?,
                );
            }
        }
    }
    let uri = if has_query { format!("{path}?{}", query.finish()) } else { path };
    let mut request = Request::new(match body {
        Some(bytes) => {
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            Body::from(bytes)
        }
        None => Body::empty(),
    });
    *request.method_mut() = operation.method.clone();
    *request.uri_mut() = uri.parse().map_err(|_| internal("invalid path"))?;
    *request.version_mut() = caller.version;
    *request.headers_mut() = headers;
    *request.extensions_mut() = caller.extensions.clone();
    Ok(request)
}

// Giá trị field từ thân REST theo kiểu kết quả.
// Số byte giá trị mà field gốc dựng ra từ `body` (trang: các phần tử được tính khi chọn `nodes` / `edges`).
// `entries`: tổng byte các mục của mỗi object dựng ra trên field gốc (`shape::copied_bytes`).
pub(super) fn result_bytes(body: &Json, result: &ResultKind, entries: usize) -> usize {
    match result {
        ResultKind::Empty => shape::PER_VALUE,
        ResultKind::Page(_) => shape::object_bytes(entries),
        ResultKind::Whole(kind) => shape::copied_bytes(body, kind, entries),
        ResultKind::Data(kind) => body
            .get("data")
            .map_or(shape::PER_VALUE, |data| shape::copied_bytes(data, kind, entries)),
    }
}

// Thân không đúng envelope OpenAPI khai là lỗi, không phải `null` / trang rỗng im lặng.
pub(super) fn field_value(
    body: Json,
    result: &ResultKind,
) -> Result<Option<FieldValue<'static>>, async_graphql::Error> {
    match result {
        ResultKind::Empty => Ok(Some(FieldValue::value(true))),
        ResultKind::Whole(shape) => Ok(shape::owned(body, shape)),
        ResultKind::Data(shape) => match body {
            Json::Object(mut map) if map.contains_key("data") => {
                Ok(shape::owned(map.remove("data").unwrap_or(Json::Null), shape))
            }
            _ => Err(internal("the REST answer has no `data`")),
        },
        ResultKind::Page(_) => page_value(body)
            .map(|page| Some(FieldValue::owned_any(page)))
            .ok_or_else(|| internal("the REST answer is not a page")),
    }
}

// Thân `Page<T>` thành trang: con trỏ trang sau gắn vào phần tử cuối.
fn page_value(body: Json) -> Option<PageValue> {
    let Json::Object(mut map) = body else { return None };
    let pagination = map.remove("pagination")?;
    let next_cursor = pagination.get("next_cursor").and_then(Json::as_str).map(str::to_owned);
    let total = pagination.get("total").and_then(Json::as_i64);
    let Some(Json::Array(items)) = map.remove("data") else { return None };
    let last = items.len().saturating_sub(1);
    let edges = items
        .into_iter()
        .enumerate()
        .map(|(index, node)| EdgeValue {
            node,
            cursor: if index == last { next_cursor.clone() } else { None },
        })
        .collect();
    Some(PageValue { edges, next_cursor, total })
}

// Lỗi Problem của REST thành lỗi GraphQL: `message` là `detail` (đã dịch theo `Accept-Language`),
// `extensions.code` là `code` của REST, cùng `status` và mọi thành phần khác (`errors`, `current`…).
fn problem(status: u16, body: &Json, retry_after: Option<u64>) -> async_graphql::Error {
    let message = body
        .get("detail")
        .or_else(|| body.get("title"))
        .and_then(Json::as_str)
        .unwrap_or("The request failed.")
        .to_owned();
    let code = body
        .get("code")
        .and_then(Json::as_str)
        .map_or_else(|| format!("http_{status}"), str::to_owned);
    let others: Vec<(String, Value)> = body
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| {
            !matches!(key.as_str(), "type" | "title" | "detail" | "status" | "code" | "instance")
        })
        .filter_map(|(key, value)| {
            Value::from_json(value.clone()).ok().map(|value| (key.clone(), value))
        })
        .collect();
    async_graphql::Error::new(message).extend_with(|_, extensions| {
        extensions.set("code", code);
        extensions.set("status", i32::from(status));
        if let Some(seconds) = retry_after {
            extensions.set("retry_after", seconds);
        }
        for (key, value) in others {
            extensions.set(key, value);
        }
    })
}

fn invalid_argument(name: &str, problem: &'static str) -> async_graphql::Error {
    graphql_error(
        Error::new(
            ErrorKind::Validation,
            "graphql_invalid_argument",
            "The argument `{name}` is invalid: it {problem}.",
        )
        .with_param("name", name)
        .with_param("problem", problem),
    )
}

fn internal(message: &str) -> async_graphql::Error {
    tracing::warn!(reason = message, "GraphQL field failed");
    graphql_error(could_not_answer()).extend_with(|_, extensions| extensions.set("status", 500))
}

/// The error of a field the server failed to answer (the cause is only logged).
pub(super) fn could_not_answer() -> Error {
    Error::new(ErrorKind::Internal, "internal_error", "The server could not answer this field.")
}

/// Kinds of errors `async-graphql` reports itself (parsing, validation, limits).
pub(super) enum LibraryError {
    TooComplex,
    InvalidQuery,
}

// Lỗi thư viện báo, thành `Error` của kernel để dịch theo `code`. Ở file này (không ở `limits.rs`): luật `i18n` của
// xtask đọc chuỗi mã ngay sau chỗ tạo lỗi, mà ký tự `'"'` trong bộ đếm ngoặc của `limits.rs` làm nó đọc lệch.
pub(super) fn library_error(kind: LibraryError, detail: &str) -> Error {
    match kind {
        LibraryError::TooComplex => {
            Error::new(ErrorKind::BadRequest, "graphql_too_complex", "Query is too complex.")
        }
        LibraryError::InvalidQuery => Error::new(
            ErrorKind::BadRequest,
            "graphql_invalid_query",
            "The query is invalid: {detail}",
        )
        .with_param("detail", detail),
    }
}

/// A GraphQL error from a kernel [`Error`]: `extensions.code` is its `code`, the `Error` goes along as the
/// source so the endpoint translates the message by `code` (`limits::localize`), like a REST problem.
pub(super) fn graphql_error(error: Error) -> async_graphql::Error {
    let code = error.code().to_owned();
    let mut graphql = async_graphql::Error::new(error.message());
    graphql.source = Some(Arc::new(error));
    graphql.extend_with(|_, extensions| extensions.set("code", code))
}

// Như `text`, từ chối ký tự NUL như REST (lớp `refuse_nul_in_url`): tới database thì Postgres lỗi còn SQLite không.
fn checked_text(value: &Value) -> Result<String, async_graphql::Error> {
    let text = text(value);
    if text.contains('\0') {
        return Err(graphql_error(crate::http::nul_refused()));
    }
    Ok(text)
}

// Giá trị một đối số dạng chữ cho path / query / header.
fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Enum(name) => name.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Boolean(flag) => flag.to_string(),
        other => other.clone().into_json().map(|json| json.to_string()).unwrap_or_default(),
    }
}

// Mã hoá một đoạn đường dẫn: chỉ giữ ký tự không cần mã (RFC 3986 `unreserved`), nên id lạ không đổi được route.
fn encode_segment(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

// Một lô nạp quan hệ đang gom id.
struct Batch {
    keys: std::sync::Mutex<Vec<String>>,
    result: tokio::sync::OnceCell<Result<Arc<Vec<Json>>, async_graphql::Error>>,
}

// Bản ghi liên quan của `parent` theo `relation`: gom id của mọi cha cùng tầng thành lô ≤ 100 id, mỗi lô một lời
// gọi REST `target`.
pub(super) async fn related(
    caller: &Caller,
    target: &Operation,
    relation: &Relation,
    parent: &Json,
) -> Result<Vec<Json>, async_graphql::Error> {
    // Id có dấu phẩy không gửi được trong danh sách cách nhau bằng dấu phẩy: coi như không có bản ghi liên quan.
    let Some(key) = parent
        .get(relation.key)
        .filter(|key| !key.is_null())
        .map(scalar_text)
        .filter(|key| !key.is_empty() && !key.contains(','))
    else {
        return Ok(Vec::new());
    };
    let slot = format!("{}.{}", relation.on, relation.field);
    let batch = {
        let mut batches =
            caller.batches.lock().map_err(|_| internal("relation loader poisoned"))?;
        let open = batches
            .get(&slot)
            .filter(|batch| batch.keys.lock().is_ok_and(|keys| keys.len() < BATCH))
            .cloned();
        let batch = match open {
            Some(batch) => batch,
            None => {
                let batch = Arc::new(Batch {
                    keys: std::sync::Mutex::new(Vec::new()),
                    result: tokio::sync::OnceCell::new(),
                });
                batches.insert(slot.clone(), batch.clone());
                batch
            }
        };
        if let Ok(mut keys) = batch.keys.lock()
            && !keys.contains(&key)
        {
            keys.push(key.clone());
        }
        batch
    };
    // Nhường một lượt: các field anh em (phần tử khác của cùng danh sách) kịp ghi id vào lô trước khi lô chạy.
    tokio::task::yield_now().await;
    let found = batch
        .result
        .get_or_init(|| async {
            // Đóng lô (bỏ khỏi bảng dưới cùng khoá với lúc ghi id): id tới sau vào lô mới.
            let keys = {
                let mut batches =
                    caller.batches.lock().map_err(|_| internal("relation loader poisoned"))?;
                if batches.get(&slot).is_some_and(|open| Arc::ptr_eq(open, &batch)) {
                    batches.remove(&slot);
                }
                batch
                    .keys
                    .lock()
                    .map(|keys| keys.clone())
                    .map_err(|_| internal("relation loader poisoned"))?
            };
            load(caller, target, relation, &keys).await.map(Arc::new)
        })
        .await
        .clone()?;
    Ok(found
        .iter()
        .filter(|item| item.get(relation.matches).map(scalar_text).as_deref() == Some(key.as_str()))
        .cloned()
        .collect())
}

// Một lời gọi `target` cho các id `keys` (theo `next_cursor` khi là trang).
async fn load(
    caller: &Caller,
    target: &Operation,
    relation: &Relation,
    keys: &[String],
) -> Result<Vec<Json>, async_graphql::Error> {
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    let name_of = |wire: &str| {
        target
            .args
            .iter()
            .find(|arg| arg.place == Place::Query && arg.wire == wire)
            .map(|arg| arg.name.clone())
    };
    let parameter = name_of(relation.parameter).unwrap_or_default();
    // `first` / `after` của trang (tên có thể đã đổi nếu operation có tham số trùng tên).
    let (first, after) = (name_of("limit"), name_of("cursor"));
    for _ in 0..MAX_RELATION_PAGES {
        let mut args = async_graphql::indexmap::IndexMap::new();
        args.insert(Name::new(&parameter), Value::from(keys.join(",")));
        if let Some(first) = &first {
            args.insert(Name::new(first), Value::from(200));
        }
        if let (Some(after), Some(cursor)) = (&after, &cursor) {
            args.insert(Name::new(after), Value::from(cursor.clone()));
        }
        let (body, _) = call(caller, target, &args).await?;
        let Json::Object(mut map) = body else {
            return Err(internal("the REST answer of a relation is not an object"));
        };
        match map.remove("data") {
            Some(Json::Array(page)) => items.extend(page),
            _ => return Err(internal("the REST answer of a relation has no list")),
        }
        cursor = map
            .get("pagination")
            .and_then(|pagination| pagination.get("next_cursor"))
            .and_then(Json::as_str)
            .map(str::to_owned);
        if cursor.is_none() || !relation.many {
            return Ok(items);
        }
    }
    Err(graphql_error(
        Error::new(
            ErrorKind::PayloadTooLarge,
            "graphql_relation_too_large",
            "Too many related records to load as `{field}`; list them with `{operation}` instead.",
        )
        .with_param("field", relation.field)
        .with_param("operation", relation.operation),
    ))
}

// Giá trị field quan hệ.
pub(super) fn related_value(
    found: Vec<Json>,
    item: &Shape,
    many: bool,
) -> Option<FieldValue<'static>> {
    if many {
        Some(FieldValue::list(
            found.into_iter().map(|value| shape::owned(value, item).unwrap_or(FieldValue::NULL)),
        ))
    } else {
        found.into_iter().next().and_then(|value| shape::owned(value, item))
    }
}

// Id dạng chữ để so (chuỗi giữ nguyên, số thành chữ).
fn scalar_text(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ma_hoa_doan_duong_dan_khong_doi_duoc_route() {
        assert_eq!(encode_segment("abc-1_2.3~"), "abc-1_2.3~");
        assert_eq!(encode_segment("../kernel"), "..%2Fkernel");
        assert_eq!(encode_segment("a b?c#d"), "a%20b%3Fc%23d");
    }

    #[test]
    fn trang_gan_con_tro_vao_phan_tu_cuoi() {
        let page = page_value(serde_json::json!({
            "data": [{"id": 1}, {"id": 2}],
            "pagination": {"limit": 2, "next_cursor": "abc", "total": 5}
        }))
        .unwrap();
        assert_eq!(page.edges.len(), 2);
        assert_eq!(page.edges[0].cursor, None);
        assert_eq!(page.edges[1].cursor.as_deref(), Some("abc"));
        assert_eq!(page.total, Some(5));
    }

    #[test]
    fn loi_problem_giu_code_rest() {
        let error = problem(
            422,
            &serde_json::json!({"code": "invalid_body", "detail": "Bad.", "errors": [{"field": "x"}]}),
            None,
        );
        assert_eq!(error.message, "Bad.");
        let extensions = error.extensions.unwrap();
        assert_eq!(extensions.get("code"), Some(&Value::from("invalid_body")));
        assert_eq!(extensions.get("status"), Some(&Value::from(422)));
        assert!(extensions.get("errors").is_some());
    }
}
