//! The HTTP layer of the idempotency key (see `crate::idempotency`).

use crate::time::Timestamp;
use jiff::SignedDuration;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

use crate::error::Error;
use crate::idempotency::{Begin, IdempotencyStore, StoredResponse};

/// The header the client sends.
pub const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");
/// The header that marks a response as a stored copy.
pub const IDEMPOTENT_REPLAYED: HeaderName = HeaderName::from_static("idempotent-replayed");
/// The maximum length of a key.
const MAX_KEY_LENGTH: usize = 255;
/// The response headers that are stored and returned on a retry.
const KEPT_HEADERS: [HeaderName; 6] = [
    header::CONTENT_TYPE,
    header::ETAG,
    header::LOCATION,
    header::RETRY_AFTER,
    header::WWW_AUTHENTICATE,
    header::CONTENT_LANGUAGE,
];

/// Marker on a response: the request may have finished its work even though it returned an error (timeout,
/// or a panic midway; the transaction may have committed). The idempotency layer does not allow re-running
/// with the same key.
#[derive(Debug, Clone, Copy)]
pub(super) struct OutcomeUnknown;

/// Marker on a response whose HTTP status reads as success but which carries a failure that will pass (an MCP
/// tool refused by the rate limit, or failing on the server, answers HTTP 200 with the error inside JSON-RPC), or whose
/// parts each keep their own result (a sync batch): the idempotency layer drops the run as for a 429 or 5xx, so sending
/// again with the same key does the work.
#[derive(Debug, Clone, Copy)]
pub(super) struct RetryLater;

/// Whether `error` is temporary for the idempotency layer: a server error, a temporary status (429, 408, 425), a
/// refusal while the tenant is read-only or suspended, a share refused because of what happened at the same moment, or a
/// challenge the caller answers and retries (`step_up_required`, `insufficient_scope`). A run that ended so is not kept.
pub(crate) fn is_retryable(error: &Error) -> bool {
    // Khách chỉ đọc hay tạm khoá là trạng thái sẽ qua: khi đó cùng lệnh phải chạy, nên không giữ lời từ chối làm kết quả.
    // Tạm khoá tới được đây khi khách bị khoá lúc đang chờ thân của một lượt tải lên lớn (key giữ trước khi đọc thân).
    // Hai lời từ chối của chia sẻ (`ops::shares`) cũng vậy: chưa ghi gì, và câu của chúng bảo gửi lại.
    matches!(
        error.code(),
        "tenant_read_only" | "tenant_suspended" | "kernel.share_busy" | "kernel.share_access_ended"
    ) || error.challenge().is_some_and(answerable)
        || StatusCode::from_u16(error.kind().status())
            .is_ok_and(|status| status.is_server_error() || is_temporary(status))
}

/// A `WWW-Authenticate` challenge the caller answers and then retries the same command: a recent sign-in (RFC
/// 9470 `insufficient_user_authentication`, our `step_up_required`) or a wider OAuth scope (`insufficient_scope`).
/// Nothing ran; keeping the refusal would answer the retry with it for a day.
fn answerable(challenge: &str) -> bool {
    challenge.contains("insufficient_user_authentication")
        || challenge.contains("insufficient_scope")
}

/// A response larger than this is not stored (replaced by an explanation): the idempotency store does not
/// bloat from large responses (file reads over MCP...).
const MAX_STORED_BODY: usize = 256 * 1024;

pub(super) struct Settings {
    pub store: Arc<dyn IdempotencyStore>,
    /// Where the task that runs the command and saves its result is tracked: shutdown waits for it.
    pub detached: super::DetachedTasks,
    /// Authenticates the caller BEFORE reading the request body: a stranger cannot make the server hold a
    /// request body in memory or write any row to the store (measured during review). The same authenticator
    /// the handlers use (with the API key rate limit): the result is kept in the request and reused, so it is
    /// counted once.
    pub authenticator: Option<Arc<dyn crate::access::Authenticator>>,
    /// The request body limit (read up front to hash it).
    pub body_limits: Arc<super::body_limit::BodyLimits>,
    /// The maximum duration of one request: once exceeded, the first attempt is treated as dead.
    pub request_timeout: Duration,
    /// The database registry: idempotency records live in the database of the caller's tenant. `None`: the
    /// app has no database registry (only in tests that build the router by hand) - idempotency is skipped.
    pub databases: Option<crate::tenancy::DatabaseRegistry>,
    /// The OAuth resources: a token used outside its audience is never served from the store.
    pub resources: Arc<super::oauth::ProtectedResources>,
}

pub(super) async fn idempotency(
    settings: Option<Arc<Settings>>,
    request: Request,
    next: Next,
) -> Response {
    let Some(settings) = settings else {
        return next.run(request).await;
    };
    let writes =
        matches!(*request.method(), Method::POST | Method::PUT | Method::PATCH | Method::DELETE);
    let Some(key) = request.headers().get(&IDEMPOTENCY_KEY).cloned() else {
        return next.run(request).await;
    };
    if !writes {
        return next.run(request).await;
    }
    match run(settings, key, request, next).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

/// The key of an `Idempotency-Key` header value. The IETF draft (draft-ietf-httpapi-idempotency-key-header) makes
/// the value a Structured Field string, `"abc"`; a bare token `abc` is accepted too and is the same key. `None` for a
/// quoted value that is not a valid sf-string (no closing quote, a `\` before anything but `"` or `\`).
fn key_text(raw: &str) -> Option<String> {
    let Some(quoted) = raw.strip_prefix('"') else {
        return Some(raw.to_owned());
    };
    let inner = quoted.strip_suffix('"')?;
    let mut key = String::with_capacity(inner.len());
    let mut characters = inner.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => match characters.next() {
                Some(escaped @ ('"' | '\\')) => key.push(escaped),
                _ => return None,
            },
            '"' => return None,
            other => key.push(other),
        }
    }
    Some(key)
}

async fn run(
    settings: Arc<Settings>,
    key: HeaderValue,
    request: Request,
    next: Next,
) -> Result<Response, Error> {
    let key = key
        .to_str()
        .ok()
        .and_then(key_text)
        .filter(|key| (1..=MAX_KEY_LENGTH).contains(&key.len()))
        .ok_or_else(|| {
            Error::bad_request(
                "idempotency_key_invalid",
                "The `Idempotency-Key` header must be 1 to {max} visible ASCII characters, bare or \
                 quoted as a Structured Field string (`\"…\"`); a random UUID is a good choice.",
            )
            .with_param("max", MAX_KEY_LENGTH)
        })?;
    // Người gọi = danh tính đã xác thực (người dùng, và API key nếu có) — không phải chuỗi
    // token: access token đổi mỗi lần làm mới, lần gửi lại sau đó vẫn phải nhận ra. Không
    // xác thực được thì bỏ qua idempotency: handler tự trả lỗi, không đọc, không lưu gì.
    let (principal, request) = authenticate(&settings, request).await?;
    // Token OAuth dùng sai resource: không đọc hay lưu gì, lớp xác thực bên trong trả 401.
    let Some(principal) =
        principal.filter(|principal| settings.resources.admits(request.uri().path(), principal))
    else {
        return Ok(next.run(request).await);
    };
    let Some(databases) = &settings.databases else {
        return Ok(next.run(request).await);
    };
    // Khách người gọi đang làm việc (kể cả nhân sự nền tảng vào khách khác bằng header).
    let mut tenant = databases.tenant(principal.tenant_id()).await?;
    // Người gọi chỉ đọc ("xem như", lần cấp hỗ trợ `read`): lệnh ghi luôn bị từ chối ở extractor; không đọc,
    // không lưu gì vào phạm vi key của người bị xem.
    // Khách chỉ đọc vẫn đi tiếp: route và tool đánh dấu `allowed_while_read_only` chạy thật nên gửi lại cùng key không được
    // làm hai lần; lời từ chối `tenant_read_only` thì `settle` không giữ (`is_retryable`).
    if principal.is_read_only() {
        return Ok(next.run(request).await);
    }
    // Khách tạm khoá: từ chối ngay ở đây. Không để handler tự từ chối: nó hỏi lại khách, và khách vừa được mở lại thì lệnh
    // chạy mà không có dòng nào giữ key — gửi lại cùng key là chạy hai lần. Cũng không ghi dòng nào cho khách đó, nên gửi lại
    // cùng key sau khi khách mở lại thì lệnh được làm thật.
    crate::tenancy::ensure_serving(&tenant)?;
    // Người gọi trong khách: cùng tài khoản (cùng `user_id`) ở hai khách là hai phạm vi. Khách mặc
    // định giữ phạm vi như bản một khách: nâng cấp không làm mất key đang còn hiệu lực.
    let api_key = principal.credential_id().map(|id| id.as_bytes().to_vec()).unwrap_or_default();
    let scope = if tenant.is_platform() {
        hash(&[principal.user_id().as_bytes(), &api_key])
    } else {
        hash(&[tenant.id().as_uuid().as_bytes(), principal.user_id().as_bytes(), &api_key])
    };
    let limit = settings.body_limits.for_request(&request);
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok());
    // Chỉ giữ trong bộ nhớ thân không lớn hơn giới hạn mặc định. Route nhận thân lớn (tải
    // file lên, tới hàng GB) mà thân thật sự lớn thì KHÔNG đọc trước: thân chảy thẳng vào
    // handler như khi không có key, và dấu của request dùng độ dài thay cho nội dung.
    // Đọc trước cả trăm MB chỉ để băm sẽ cho người chỉ cần đăng nhập giữ RAM máy chủ.
    let buffer_limit = limit.min(settings.body_limits.default_limit());
    let streamed = streams(limit, buffer_limit, declared);
    let slow_body = settings.body_limits.slow_body(&request);
    let (parts, body) = request.into_parts();
    let content_type =
        parts.headers.get(header::CONTENT_TYPE).map(HeaderValue::as_bytes).unwrap_or_default();
    let target = parts.uri.path_and_query().map(|target| target.as_str()).unwrap_or_default();
    let (body, content, raw) = if streamed {
        let length = declared.map(|length| length.to_string()).unwrap_or_default();
        (body, format!("streamed:{length}").into_bytes(), None)
    } else {
        // Đọc thân trong giới hạn thời gian của request: client gửi nhỏ giọt không giữ được
        // kết nối và bộ nhớ mãi. Route khai `slow_body` thì theo luật tốc độ của route đó. Chưa giữ gì ở database lúc chờ.
        let read = |body| axum::body::to_bytes(body, buffer_limit);
        let read = match slow_body {
            Some(longest) => {
                super::timeout::paced(settings.request_timeout, longest, body, read).await?
            }
            None => tokio::time::timeout(settings.request_timeout, read(body))
                .await
                .map_err(|_| super::timed_out(settings.request_timeout))?,
        };
        let bytes = read.map_err(|_| super::body_limit::too_large(buffer_limit))?;
        let mut content = b"buffered:".to_vec();
        // `/mcp`: `id` của JSON-RPC không thuộc dấu của lệnh (client đánh id mới mỗi lần thử).
        match super::mcp::fingerprint_body(parts.uri.path(), &bytes) {
            Some(normalized) => content.extend_from_slice(&normalized),
            None => content.extend_from_slice(&bytes),
        }
        // Khách có thể bị tạm khoá hay xoá trong lúc chờ thân: hỏi lại, và từ chối ngay ở đây vì cùng lý do như trên.
        tenant = databases.tenant(principal.tenant_id()).await?;
        crate::tenancy::ensure_serving(&tenant)?;
        (Body::from(bytes.clone()), content, Some(bytes))
    };
    // Cùng key mà khác đường dẫn, query, loại nội dung, điều kiện (`If-Match`, `If-None-Match`) hay thân: là request khác
    // (client đọc lại rồi gửi `If-Match` mới thì không nhận lại lỗi 412 cũ).
    // Mọi dòng `If-Match` (nhiều dòng là một danh sách, RFC 9110 §5.3), không chỉ dòng đầu.
    let sent = |name: header::HeaderName| -> Vec<u8> {
        let lines = parts.headers.get_all(name).iter().map(HeaderValue::as_bytes);
        lines.collect::<Vec<_>>().join(&b","[..])
    };
    let mut condition = sent(header::IF_MATCH);
    // `If-None-Match: *` (lệnh tạo lần đầu) cũng là điều kiện; không gửi thì dấu như trước.
    if parts.headers.contains_key(header::IF_NONE_MATCH) {
        condition.extend_from_slice(b"\nif-none-match: ");
        condition.extend(sent(header::IF_NONE_MATCH));
    }
    let fingerprint = keyed_hash(
        &tenant,
        &[parts.method.as_str().as_bytes(), target.as_bytes(), content_type, &condition, &content],
    )
    .await?;
    // Lần đầu còn có thể chạy bao lâu: khoá phải dài hơn, không thì lần gửi lại nhận lại dòng và lệnh chạy hai lần. Route
    // khai `slow_body` (`timeout::paced`): cả lúc thân đang tới, rồi hạn thường để xử lý.
    let running = match slow_body {
        Some(longest) if streamed => super::timeout::longest_run(settings.request_timeout, longest),
        // Thân đã nằm trong bộ nhớ: handler có thể chờ gần hết hạn mới đọc nó, rồi có thêm một hạn nữa.
        Some(_) => super::timeout::longest_run(settings.request_timeout, Duration::ZERO),
        None => settings.request_timeout,
    };
    let lock = SignedDuration::try_from(running + LOCK_MARGIN).map_err(Error::internal)?;
    // Hạn chót của mọi lần ghi lên dòng này (lưu, bỏ): trước khi khoá hết hạn một khoảng, để kết quả kịp lưu trước khi
    // lần gửi lại nhận lại dòng. Ghi muộn hơn thì nơi lưu tự rào (lần chạy nhận lại mang `id` mới, ghi theo `id` cũ
    // không trúng dòng nào); bỏ cuộc trước hạn thì dòng ở lại "đang chạy" như khi database hỏng.
    let save_by = tokio::time::Instant::now() + running + LOCK_MARGIN - SAVE_MARGIN;
    let begin =
        settings.store.begin(&tenant, &scope, &key, &fingerprint, Timestamp::now() + lock).await?;
    // Số đo theo kết quả của `begin`: nhãn thuộc tập nhỏ cố định.
    metrics::counter!("idempotency_requests_total", "outcome" => outcome_label(&begin, streamed))
        .increment(1);
    let id = match begin {
        Begin::Started { id } => id,
        // Thân chảy thẳng vào handler (lớn hơn giới hạn mặc định) chỉ ghi độ dài vào dấu: cùng key, cùng cỡ mà khác nội
        // dung vẫn khớp dấu. Không phát lại câu trả lời đã lưu (có thể là của nội dung khác): báo rõ để client tự kiểm
        // kết quả lần trước hay gửi bằng key mới. Lần đầu và lúc đang chạy vẫn như mọi request (chống chạy hai lần).
        Begin::Replay(_) if streamed => {
            return Err(Error::conflict(
                "idempotency_key_used_streamed",
                "This `Idempotency-Key` was already used for a request whose body was too large to \
                 compare, so its stored response is not replayed. Check whether the earlier request \
                 took effect, or send it again with a new key.",
            ));
        }
        Begin::Replay(mut stored) => {
            // Lời từ chối lớp này lưu thay kết quả: dựng lại từ `code`, để lần gửi lại đọc nó bằng ngôn ngữ của mình.
            // Response của handler thì phát lại y nguyên, kể cả ngôn ngữ của lần đầu.
            if let Some(refusal) = Refusal::stored(&stored) {
                let mut response = refusal.error().into_response();
                response
                    .headers_mut()
                    .insert(IDEMPOTENT_REPLAYED, HeaderValue::from_static("true"));
                return Ok(response);
            }
            // `/mcp`: câu trả lời mang `id` của request gửi lần này, không phải của lần đầu.
            if let Some(raw) = &raw {
                stored.body = super::mcp::stored_for_request(parts.uri.path(), raw, stored.body);
            }
            return Ok(replay(stored));
        }
        Begin::InProgress => {
            return Err(Error::conflict(
                "idempotency_key_in_progress",
                "A request with this `Idempotency-Key` is still running. Retry in a moment to \
                 get its result.",
            )
            .with_retry_after(1));
        }
        Begin::Mismatch => {
            let error = Error::new(
                crate::error::ErrorKind::Validation,
                "idempotency_key_reused",
                "This `Idempotency-Key` was already used for a different request. Use a new \
                 key for each distinct request.",
            );
            // Lời gọi tool MCP nhận lỗi tool (`isError`) như mọi lỗi khác của tool, không phải HTTP 422 trần:
            // gắn dấu rồi để máy chủ MCP trả lời (nó có bản dịch, theo ngôn ngữ của client).
            let raw = raw.as_deref().unwrap_or_default();
            if !super::mcp::is_tool_call(parts.uri.path(), raw) {
                return Err(error);
            }
            let mut parts = parts;
            parts.extensions.insert(super::mcp::ReusedKey(Arc::new(error)));
            return Ok(next.run(Request::from_parts(parts, body)).await);
        }
    };

    // Chạy lệnh VÀ lưu kết quả trong task riêng: lớp timeout bên ngoài hay client ngắt kết nối huỷ future của request
    // thì lệnh (đã giữ dòng "đang chạy") vẫn chạy tới cùng và kết quả vẫn được lưu — không thì dòng ở lại "đang
    // chạy", hết `locked_until` lần gửi lại làm lệnh ghi lần hai. Thời gian chạy vẫn do lớp timeout bên trong giới
    // hạn (`enforce_timeout` của router chính, `call_deadline` của router con). Task mang span của request (log, trace).
    // Task được theo dõi (`DetachedTasks`): tắt tiến trình thì máy chủ chờ nó lưu xong rồi mới đóng database.
    // Chỗ cho task chạy lệnh (`DetachedTasks`, trần chung bằng giới hạn số kết nối: lệnh vẫn chạy sau khi client ngắt
    // nên giới hạn số kết nối không chặn được chúng). Chỉ lệnh thật sự chạy mới lấy chỗ — lần gửi lại nhận kết quả đã
    // lưu hay 409 ở trên không tốn chỗ. Hết chỗ thì KHÔNG chờ (chờ là giữ kết nối, và client ngắt giữa lúc chờ thì
    // dòng "đang chạy" kẹt tới hết khoá): bỏ dòng, trả 503 chưa chạy — gửi lại cùng key là chạy. Lệnh của lô đồng bộ
    // chạy bên trong một lệnh đã giữ chỗ thì không lấy thêm.
    let slot = if parts.extensions.get::<super::detached::SlotHeld>().is_some() {
        super::detached::Slot::default()
    } else if let Some(slot) = settings.detached.try_slot() {
        slot
    } else {
        if let Err(error) = abandon(&settings, &tenant, id, save_by).await {
            tracing::warn!(error = %error, "cannot release the idempotency key of a command not started");
        }
        return Err(super::timeout::not_started().with_retry_after(1));
    };
    let detached = settings.detached.clone();
    let mut parts = parts;
    parts.extensions.insert(super::detached::SlotHeld);
    let saving = detached.spawn(slot, tracing::Instrument::in_current_span(async move {
        let response = next.run(Request::from_parts(parts, body)).await;
        let (response, outcome) = settle(&settings, &tenant, id, save_by, response).await;
        if let Err(error) = &outcome {
            tracing::error!(error = %error, "cannot save the idempotent outcome; the key stays locked");
        }
        response
    }));
    saving.await.map_err(Error::internal)
}

/// Label of the `idempotency_requests_total` metric: `started` (first run), `replayed` (stored result returned),
/// `in_progress` (409, the first attempt still runs), `key_reused` (422, same key, different request),
/// `streamed_conflict` (409, key reused by an upload whose body was not compared).
fn outcome_label(begin: &Begin, streamed: bool) -> &'static str {
    match begin {
        Begin::Started { .. } => "started",
        Begin::Replay(_) if streamed => "streamed_conflict",
        Begin::Replay(_) => "replayed",
        Begin::InProgress => "in_progress",
        Begin::Mismatch => "key_reused",
    }
}

/// Authenticates the caller through the same path the handler's `Principal` extractor uses
/// (`tenancy::request::authenticate`: API key IP range, OAuth audience, tenant check of `multi` mode, page
/// origin) and keeps the result, success or failure, in the request: the layers inside and the handler reuse it
/// instead of authenticating (and counting against the API key's limit) a second time. `None` without an
/// `Authorization` header or when authentication fails; the `request_timeout` error when authenticating takes
/// too long.
async fn authenticate(
    settings: &Settings,
    request: Request,
) -> Result<(Option<crate::access::Principal>, Request), Error> {
    let Some(authenticator) = &settings.authenticator else { return Ok((None, request)) };
    if !request.headers().contains_key(header::AUTHORIZATION) {
        return Ok((None, request));
    }
    let (mut parts, body) = request.into_parts();
    // Hai thứ này do các lớp bên trong gắn vào request; kết quả xác thực được giữ lại cho handler nên phải qua
    // đúng các bước kiểm như khi handler tự xác thực — thiếu sổ database thì bước kiểm khách của chế độ `multi`
    // bị bỏ qua, thiếu `Resources` thì token OAuth bị từ chối.
    if let Some(databases) = &settings.databases {
        parts.extensions.insert(databases.clone());
    }
    parts.extensions.insert(super::oauth::Resources(settings.resources.clone()));
    // `Box::pin`: future xác thực lồng nhiều tầng; đóng hộp để future của lớp này không phình theo.
    // Lớp này nằm ngoài lớp giới hạn thời gian của request: tự giới hạn (tra khách, đếm API key qua database có thể
    // chậm). Hết giờ KHÔNG được coi như "không xác thực được": handler tự xác thực lại có thể thành công và chạy
    // lệnh ghi mà không có dòng chống chạy lặp. Trả 503 (thử lại được, không lưu gì), handler không chạy.
    let principal = tokio::time::timeout(
        settings.request_timeout,
        Box::pin(crate::tenancy::request::authenticate(authenticator, &mut parts)),
    )
    .await
    .map_err(|_| super::timed_out(settings.request_timeout))?
    .ok();
    Ok((principal, Request::from_parts(parts, body)))
}

/// Decides what to store for the run `id` that just returned `response`, then returns the response to the
/// client.
async fn settle(
    settings: &Settings,
    tenant: &crate::tenancy::TenantContext,
    id: uuid::Uuid,
    save_by: tokio::time::Instant,
    response: Response,
) -> (Response, Result<(), Error>) {
    let status = response.status();
    if response.extensions().get::<OutcomeUnknown>().is_some() {
        // Hết giờ hay panic: việc có thể đã xong. Không bỏ (chạy lại có thể làm hai lần),
        // không lưu lỗi 5xx như kết quả: lần gửi lại nhận lời giải thích.
        let outcome = keep(settings, tenant, id, save_by, Refusal::Unknown).await;
        return (response, outcome);
    }
    // Lệnh chờ người duyệt: không giữ 202, để agent gửi lại cùng key khi được duyệt. Lớp duyệt từ chối (chưa ai duyệt, đã
    // dùng rồi…) cũng vậy: lệnh chưa chạy, giữ lại thì lần gửi sau khi được duyệt vẫn nhận lời từ chối cũ.
    let pending = crate::ops::approvals::did_not_run(&response);
    // Mọi lỗi mang chính `Error` trong extensions: lời từ chối vì trạng thái sẽ qua (`tenant_read_only`…) không giữ, dù
    // kernel trả lúc lấy khách hay handler tự kiểm (`TenantDirectory::ensure_writable`) trả.
    let retry_later = response.extensions().get::<RetryLater>().is_some()
        || response.extensions().get::<Arc<Error>>().is_some_and(|error| is_retryable(error))
        || response
            .headers()
            .get_all(header::WWW_AUTHENTICATE)
            .iter()
            .any(|value| value.to_str().is_ok_and(answerable));
    if status.is_server_error() || is_temporary(status) || pending || retry_later {
        // Lỗi phía máy chủ, hay lỗi tạm (429 vượt giới hạn, 408): không lưu, để client gửi lại
        // được với cùng key khi hết giới hạn.
        return (response, abandon(settings, tenant, id, save_by).await);
    }
    // Chuyển hướng cũng vậy: `Location` có thể mang giá trị dùng một lần. Lỗi thì không có gì để giấu, lưu như thường.
    if (status.is_success() || status.is_redirection()) && no_store(response.headers()) {
        // Response chứa secret chỉ trả một lần (API key mới, token, mã khôi phục): không lưu
        // nó vào database. Lần gửi lại nhận lời giải thích thay vì chạy lại việc.
        let outcome = keep(settings, tenant, id, save_by, Refusal::NotKept).await;
        return (response, outcome);
    }
    let (response_parts, body) = response.into_parts();
    let body = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(body) => body,
        Err(error) => {
            let error = Error::internal(error);
            let abandoned = abandon(settings, tenant, id, save_by).await;
            return (error.into_response(), abandoned);
        }
    };
    // Response gốc có thể là lỗi 4xx (không tạm) cũng quá cỡ: câu không được nói "đã thành công".
    let outcome = if body.len() > MAX_STORED_BODY {
        keep(settings, tenant, id, save_by, Refusal::TooLarge).await
    } else {
        let stored = stored(&response_parts, &body);
        match complete(settings, tenant, id, save_by - FALLBACK_BUDGET, stored).await {
            Ok(()) => Ok(()),
            // Lưu kết quả hỏng tới sát hạn khoá (database bận lâu, mất kết nối): việc đã xong, client vẫn nhận đúng
            // response. Ghi ít nhất "không rõ kết quả" trong phần hạn chừa riêng cho nó, để lần gửi lại không làm
            // lại; cả việc đó cũng hỏng thì dòng còn khoá tới `locked_until` rồi lần gửi lại chạy lại (đã ghi log).
            Err(error) => {
                tracing::error!(
                    error = %error,
                    "cannot save the idempotent result; keeping it as unknown"
                );
                keep(settings, tenant, id, save_by, Refusal::Unknown).await
            }
        }
    };
    (Response::from_parts(response_parts, Body::from(body)), outcome)
}

/// A temporary error: retrying later will behave differently.
fn is_temporary(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_EARLY
    )
}

/// Why the row of a run holds an explanation (409) instead of what the run answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// The answer held a secret shown once.
    NotKept,
    /// The server cannot tell whether the run took effect.
    Unknown,
    /// The answer was larger than [`MAX_STORED_BODY`].
    TooLarge,
}

impl Refusal {
    const ALL: [Refusal; 3] = [Refusal::NotKept, Refusal::Unknown, Refusal::TooLarge];

    fn error(self) -> Error {
        match self {
            Refusal::NotKept => Error::conflict(
                "idempotency_result_not_kept",
                "The first request with this `Idempotency-Key` succeeded, but its response held \
                 a secret that the server does not keep. Do not repeat it: look the result up \
                 instead (for example list your API keys), or use a new key to do it again.",
            ),
            Refusal::Unknown => Error::conflict(
                "idempotency_result_unknown",
                "The first request with this `Idempotency-Key` did not finish in time (or its result \
                 could not be saved), so the server cannot tell whether it took effect. Look the result up before \
                 repeating it, then use a new key.",
            ),
            Refusal::TooLarge => Error::conflict(
                "idempotency_result_too_large",
                "The first request with this `Idempotency-Key` was already handled (it may have \
                 succeeded or failed), but its response was too large to keep. Do not repeat it: \
                 look the result up instead, or use a new key to send it again.",
            ),
        }
    }

    /// The refusal `stored` holds, `None` when it is the answer of the run itself.
    // Câu trả lời của handler luôn mang `Content-Language` (lớp ngôn ngữ đứng trong lớp này) còn lời từ chối thì không: một
    // handler dùng trùng mã không bị nhầm. Dạng của dòng không đổi, dòng lưu bởi bản trước cũng đọc được.
    fn stored(stored: &StoredResponse) -> Option<Refusal> {
        let is_problem = stored.headers.iter().any(|(name, value)| {
            name == header::CONTENT_TYPE.as_str() && value == crate::response::PROBLEM_CONTENT_TYPE
        });
        let from_handler =
            stored.headers.iter().any(|(name, _)| name == header::CONTENT_LANGUAGE.as_str());
        if stored.status != StatusCode::CONFLICT.as_u16() || !is_problem || from_handler {
            return None;
        }
        let body: serde_json::Value = serde_json::from_slice(&stored.body).ok()?;
        let code = body.get("code")?.as_str()?;
        Refusal::ALL.into_iter().find(|refusal| refusal.error().code() == code)
    }
}

/// Stores `refusal` as the result of the run `id`.
async fn keep(
    settings: &Settings,
    tenant: &crate::tenancy::TenantContext,
    id: uuid::Uuid,
    save_by: tokio::time::Instant,
    refusal: Refusal,
) -> Result<(), Error> {
    let (parts, body) = refusal.error().into_response().into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.map_err(Error::internal)?;
    complete(settings, tenant, id, save_by, stored(&parts, &body)).await
}

/// How long the row of a run stays locked after the request timeout: a run that died is taken over after that.
const LOCK_MARGIN: Duration = Duration::from_secs(30);
/// Writes to the row of a run stop this long before its lock expires.
const SAVE_MARGIN: Duration = Duration::from_secs(5);

/// The part of the time before `save_by` kept for storing "outcome unknown" when saving the result keeps failing.
const FALLBACK_BUDGET: Duration = Duration::from_secs(3);
// Lưu chính phải còn hạn sau khi chừa phần cho "không rõ kết quả": trình biên dịch chặn nếu ai đổi hằng số sai.
const _: () = assert!(FALLBACK_BUDGET.as_secs() < LOCK_MARGIN.as_secs() - SAVE_MARGIN.as_secs());

/// Stores the result of run `id`, retrying until `until` (see [`retry_until`]): a lost save lets a resend run the
/// write again once the lock expires. A save after another run took the row over changes nothing (the store fences
/// by run `id`).
async fn complete(
    settings: &Settings,
    tenant: &crate::tenancy::TenantContext,
    id: uuid::Uuid,
    until: tokio::time::Instant,
    response: StoredResponse,
) -> Result<(), Error> {
    retry_until(until, || {
        let saving = settings.store.complete(tenant, id, response.clone());
        async move { saving.await.map(|saved| fenced(saved, id, "saving the result")) }
    })
    .await
}

/// Logs a write the store refused: run `id` no longer holds its key (another request took the expired lock over, or
/// the key was removed) or its result is already saved (an earlier attempt committed but reported an error). Nothing
/// to retry.
fn fenced(done: bool, id: uuid::Uuid, what: &'static str) {
    if !done {
        tracing::warn!(
            run = %id,
            action = what,
            "the idempotent run no longer holds its key or its result is already saved; its write was dropped"
        );
    }
}

/// Runs `attempt` until it succeeds, with growing pauses (0.1 s doubling up to 2 s); no attempt starts at or after
/// `until`, and one still running at `until` is cut there.
async fn retry_until<F, Fut>(until: tokio::time::Instant, mut attempt: F) -> Result<(), Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), Error>>,
{
    let mut pause = Duration::from_millis(100);
    for number in 1_u32.. {
        if tokio::time::Instant::now() >= until {
            break;
        }
        let error = match tokio::time::timeout_at(until, attempt()).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => error,
            Err(_) => break,
        };
        if tokio::time::Instant::now() + pause >= until {
            return Err(error);
        }
        tracing::warn!(error = %error, attempt = number, "saving the idempotent result failed; retrying");
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_secs(2));
    }
    Err(Error::internal("saving the idempotent result ran out of time"))
}

/// Gives up run `id` (the request may be sent again with the same key), if it can before `save_by`.
async fn abandon(
    settings: &Settings,
    tenant: &crate::tenancy::TenantContext,
    id: uuid::Uuid,
    save_by: tokio::time::Instant,
) -> Result<(), Error> {
    tokio::time::timeout_at(save_by, settings.store.abandon(tenant, id))
        .await
        .unwrap_or_else(|_| Err(Error::internal("giving up the idempotent run ran out of time")))
        .map(|done| fenced(done, id, "giving up the run"))
}

/// The stored copy of a response: status, the headers to keep, body.
fn stored(parts: &axum::http::response::Parts, body: &[u8]) -> StoredResponse {
    let headers = KEPT_HEADERS
        .iter()
        .filter_map(|name| {
            let value = parts.headers.get(name)?.to_str().ok()?;
            Some((name.as_str().to_owned(), value.to_owned()))
        })
        .collect();
    StoredResponse { status: parts.status.as_u16(), headers, body: body.to_vec() }
}

/// Whether the response has `Cache-Control: no-store`.
fn no_store(headers: &axum::http::HeaderMap) -> bool {
    headers.get_all(header::CACHE_CONTROL).iter().any(|value| {
        value.to_str().is_ok_and(|value| {
            value.split(',').any(|directive| directive.trim().eq_ignore_ascii_case("no-store"))
        })
    })
}

/// Whether the request body streams straight into the handler (not read up front to hash it): only when the
/// route accepts a body larger than what is kept in memory and the body does not declare itself small.
fn streams(limit: usize, buffer_limit: usize, declared: Option<usize>) -> bool {
    limit > buffer_limit && declared.is_none_or(|length| length > buffer_limit)
}

/// The stored response, rebuilt.
fn replay(stored: StoredResponse) -> Response {
    let mut response = Response::new(Body::from(stored.body));
    *response.status_mut() = StatusCode::from_u16(stored.status).unwrap_or(StatusCode::OK);
    for (name, value) in stored.headers {
        if let (Ok(name), Ok(value)) = (HeaderName::try_from(name), HeaderValue::from_str(&value)) {
            response.headers_mut().insert(name, value);
        }
    }
    response.headers_mut().insert(IDEMPOTENT_REPLAYED, HeaderValue::from_static("true"));
    response
}

/// The HMAC of the parts joined together as in [`hash`], under a key derived from the server's root key.
// Như băm lệnh chờ duyệt (`ops::approvals`): dấu nằm lại trong database, còn thân request là dữ liệu của người gọi.
// Khoá gốc đọc một lần rồi giữ trong tiến trình nên không thêm truy vấn. Đổi khoá gốc: lần gửi lại key cũ thành "khác
// request" (từ chối), không bao giờ chạy lại lệnh. Khách do sổ database của một máy chủ đã khởi động trao luôn có khoá;
// chỉ sổ dựng tay (test) thì không, khi đó dùng `hash`.
async fn keyed_hash(
    tenant: &crate::tenancy::TenantContext,
    parts: &[&[u8]],
) -> Result<String, Error> {
    use hmac::{Hmac, KeyInit, Mac};
    let Some(secret) = tenant.secret() else { return Ok(hash(parts)) };
    let key = secret.derive("autoxide/idempotency/fingerprint/v1").await?;
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&key)
        .map_err(|error| Error::internal(format!("hmac key: {error}")))?;
    for part in parts {
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part);
    }
    Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

/// The SHA-256 of the parts joined together (each part with its length, so that `ab|c` differs from
/// `a|bc`).
fn hash(parts: &[&[u8]]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    URL_SAFE_NO_PAD.encode(digest.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Dạng sf-string của bản thảo IETF (`"abc"`) và dạng trần (`abc`) là cùng một key; chuỗi trích dẫn hỏng bị từ chối.
    #[test]
    fn key_trong_ngoac_kep_la_cung_key() {
        assert_eq!(key_text("abc").as_deref(), Some("abc"));
        assert_eq!(key_text("\"abc\"").as_deref(), Some("abc"));
        assert_eq!(key_text(r#""a\"b\\c""#).as_deref(), Some(r#"a"b\c"#));
        assert_eq!(key_text("\"\"").as_deref(), Some(""));
        for broken in ["\"", "\"abc", r#""a"b""#, r#""a\b""#, r#""abc\""#] {
            assert_eq!(key_text(broken), None, "{broken}");
        }
    }

    // Lỗi tạm và lời từ chối người gọi trả lời được (xác nhận lại, xin thêm scope) không được giữ; lỗi cuối thì giữ.
    #[test]
    fn loi_tam_va_thach_thuc_khong_giu() {
        assert!(is_retryable(&Error::unavailable("x", "Busy.")));
        assert!(is_retryable(&Error::forbidden("tenant_read_only", "Locked.")));
        assert!(is_retryable(&Error::forbidden("tenant_suspended", "Suspended.")));
        let step_up = Error::unauthenticated("step_up_required", "Again.")
            .with_challenge("Bearer error=\"insufficient_user_authentication\", max_age=900");
        assert!(is_retryable(&step_up));
        let scope = Error::forbidden("permission_denied", "No.")
            .with_challenge("Bearer error=\"insufficient_scope\", scope=\"notes.write\"");
        assert!(is_retryable(&scope));
        assert!(!is_retryable(&Error::forbidden("permission_denied", "No.")));
        assert!(!is_retryable(
            &Error::unauthenticated("invalid_token", "Bad.").with_challenge("Bearer")
        ));
        assert!(!is_retryable(&Error::conflict("x.taken", "Taken.")));
        // Hai lời từ chối của chia sẻ bảo "gửi lại": không giữ, không thì lần gửi lại cùng key nhận lại chính nó.
        assert!(is_retryable(&Error::conflict("kernel.share_busy", "Again.")));
        assert!(is_retryable(&Error::conflict("kernel.share_access_ended", "Again.")));
    }

    #[tokio::test]
    async fn thu_lai_khong_bat_dau_lan_nao_sau_han() {
        let until = tokio::time::Instant::now() + Duration::from_secs(1);
        let mut starts = Vec::new();
        let result = retry_until(until, || {
            starts.push(tokio::time::Instant::now());
            async { Err(Error::internal("busy")) }
        })
        .await;
        assert!(result.is_err());
        // Nghỉ 0,1 rồi 0,2 giây…: nhiều lần trong 1 giây (chừa chỗ cho máy CI chậm).
        assert!(starts.len() >= 2, "{}", starts.len());
        assert!(starts.iter().all(|start| *start < until));
    }

    #[tokio::test]
    async fn lan_thu_treo_bi_cat_dung_han() {
        let until = tokio::time::Instant::now() + Duration::from_millis(300);
        let result = retry_until(until, std::future::pending::<Result<(), Error>>).await;
        assert!(result.is_err());
        let now = tokio::time::Instant::now();
        assert!(now >= until && now < until + Duration::from_secs(5));
    }

    #[tokio::test]
    async fn lan_thu_thanh_cong_thi_dung() {
        let until = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut count = 0;
        let result = retry_until(until, || {
            count += 1;
            let ok = count == 3;
            async move { if ok { Ok(()) } else { Err(Error::internal("busy")) } }
        })
        .await;
        assert!(result.is_ok());
        assert_eq!(count, 3);
    }

    #[test]
    fn chi_than_lon_cua_route_than_lon_moi_khong_doc_truoc() {
        const MIB: usize = 1024 * 1024;
        // Route thường: luôn đọc trước (giới hạn = mức giữ trong bộ nhớ).
        assert!(!streams(MIB, MIB, None));
        assert!(!streams(MIB, MIB, Some(10 * MIB)));
        // Route tải lên: thân nhỏ thì đọc trước, lớn hoặc không khai độ dài thì không.
        assert!(!streams(100 * MIB, MIB, Some(1000)));
        assert!(streams(100 * MIB, MIB, Some(2 * MIB)));
        assert!(streams(100 * MIB, MIB, None));
    }
}
