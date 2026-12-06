//! A fake server for a provider (step 70 P7): a connector tests requests,
//! signatures and webhooks exactly per the provider's documentation without going on the network.
//!
//! ```ignore
//! let server = FakeProviderServer::start().await;
//! server.reply("POST", "/v1/orders", 200, json!({"code": 0, "id": "A1"}));
//! // … point the connector at `server.url()` (variable `AUTOXIDE_<NAME>_API_URL`), call the connector …
//! let seen = server.take_requests();
//! assert_eq!(seen[0].header("authorization"), Some("Bearer tenant-a-key"));
//! ```
//!
//! Answers are queued by (method, path): each request takes the answer at the head of the queue; when one
//! answer is left it is reused forever (the connector calling again gets the same answer). A request with no
//! answer → 501 and is still recorded. A fake that must compute its answer from the request (a token endpoint
//! checking a PKCE verifier, a JWKS that rotates) sets [`FakeProviderServer::answer_with`]: it is asked first,
//! and `None` falls back to the queued answers.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use autoxide_kernel::http::Headers;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

/// A request the fake server has received.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ProviderRequest {
    pub method: String,
    pub path: String,
    /// Raw query string (without the `?`), empty when absent.
    pub query: String,
    pub headers: Headers,
    pub body: Bytes,
}

impl ProviderRequest {
    /// Value of header `name` (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)
    }

    /// Body read as JSON; `Value::Null` when it is not JSON.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    /// Value of parameter `name` in the query string (not percent-decoded).
    pub fn query_param(&self, name: &str) -> Option<&str> {
        self.query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find_map(|(key, value)| (key == name).then_some(value))
    }
}

/// One answer of the fake server: status, body, extra headers, and how long to wait before sending it (a
/// timeout test). `server.reply_with("POST", "/v1/messages", Reply::json(429, body).header("retry-after", "7"))`.
#[derive(Debug, Clone)]
pub struct Reply {
    status: u16,
    content_type: &'static str,
    body: Bytes,
    headers: Vec<(String, String)>,
    delay: std::time::Duration,
}

impl Reply {
    /// A JSON answer.
    pub fn json(status: u16, body: Value) -> Self {
        Reply::raw(status, "application/json", body.to_string().into_bytes())
    }

    /// A raw-body answer (PDF, XML, text…).
    pub fn raw(status: u16, content_type: &'static str, body: impl Into<Bytes>) -> Self {
        Reply {
            status,
            content_type,
            body: body.into(),
            headers: Vec::new(),
            delay: std::time::Duration::ZERO,
        }
    }

    /// Also sends header `name: value` (replacing a header of the same name, `content-type` included). A name or
    /// value that is not a valid HTTP header is left out.
    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Waits `delay` before answering.
    #[must_use]
    pub fn delay(mut self, delay: std::time::Duration) -> Self {
        self.delay = delay;
        self
    }
}

// Hàm trả lời động: `Arc` để lấy ra khỏi `Mutex` rồi gọi mà không giữ lock (hàm có thể tự khoá trạng thái của nó).
type Responder = Arc<dyn Fn(&ProviderRequest) -> Option<Reply> + Send + Sync>;

#[derive(Default)]
struct Shared {
    replies: Mutex<HashMap<(String, String), VecDeque<Reply>>>,
    requests: Mutex<Vec<ProviderRequest>>,
    responder: Mutex<Option<Responder>>,
}

/// A fake HTTP server on `127.0.0.1`, random port. Shuts down when the test process ends.
#[derive(Clone)]
pub struct FakeProviderServer {
    url: String,
    shared: Arc<Shared>,
}

impl FakeProviderServer {
    /// Opens the server. `Err` when the port cannot be opened.
    pub async fn start() -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        // Một handler nhận mọi request (đây không phải API của Autoxide nên không qua `routes!`).
        let service = axum::handler::Handler::with_state(answer, shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move { axum::serve(listener, service.into_make_service()).await });
        Ok(FakeProviderServer { url: format!("http://{address}"), shared })
    }

    /// Base address, e.g. `http://127.0.0.1:41873` (no trailing `/`).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Queues a JSON answer for `method` `path`.
    pub fn reply(&self, method: &str, path: &str, status: u16, body: Value) {
        self.reply_with(method, path, Reply::json(status, body));
    }

    /// Queues a raw-body answer (PDF, XML, text…) for `method` `path`.
    pub fn reply_raw(
        &self,
        method: &str,
        path: &str,
        status: u16,
        content_type: &'static str,
        body: impl Into<Bytes>,
    ) {
        self.reply_with(method, path, Reply::raw(status, content_type, body));
    }

    /// Queues `reply` (with its headers and delay) for `method` `path`.
    pub fn reply_with(&self, method: &str, path: &str, reply: Reply) {
        self.shared
            .replies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry((method.to_ascii_uppercase(), path.to_owned()))
            .or_default()
            .push_back(reply);
    }

    /// Computes answers from the request: `responder` is asked first for every request, and `None` falls back to
    /// the queued answers ([`reply`](Self::reply)). Setting it again replaces the previous one.
    pub fn answer_with(
        &self,
        responder: impl Fn(&ProviderRequest) -> Option<Reply> + Send + Sync + 'static,
    ) {
        *self.shared.responder.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Arc::new(responder));
    }

    /// All requests received since the previous take, in order of arrival.
    pub fn take_requests(&self) -> Vec<ProviderRequest> {
        std::mem::take(&mut *self.shared.requests.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

async fn answer(
    State(shared): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let key = (method.as_str().to_owned(), uri.path().to_owned());
    // Sang `Headers` của kernel (test của module không gọi tên thư viện HTTP); giá trị không phải chữ thì bỏ, như
    // `header` vẫn đọc ra "không có".
    let mut text_headers = Headers::new();
    for (name, value) in &headers {
        if let Ok(value) = value.to_str() {
            text_headers.insert(name.as_str(), value);
        }
    }
    let request = ProviderRequest {
        method: key.0.clone(),
        path: key.1.clone(),
        query: uri.query().unwrap_or_default().to_owned(),
        headers: text_headers,
        body,
    };
    let responder = shared.responder.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let computed = responder.and_then(|responder| responder(&request));
    shared.requests.lock().unwrap_or_else(PoisonError::into_inner).push(request);
    let canned = computed.or_else(|| {
        let mut replies = shared.replies.lock().unwrap_or_else(PoisonError::into_inner);
        replies.get_mut(&key).and_then(|queue| {
            if queue.len() > 1 { queue.pop_front() } else { queue.front().cloned() }
        })
    });
    let Some(canned) = canned else {
        return (StatusCode::NOT_IMPLEMENTED, "no reply was set for this request").into_response();
    };
    tokio::time::sleep(canned.delay).await;
    let status = StatusCode::from_u16(canned.status).unwrap_or(StatusCode::OK);
    let mut response =
        (status, [(axum::http::header::CONTENT_TYPE, canned.content_type)], canned.body)
            .into_response();
    for (name, value) in &canned.headers {
        if let (Ok(name), Ok(value)) = (
            axum::http::HeaderName::try_from(name.as_str()),
            axum::http::HeaderValue::from_str(value),
        ) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn ghi_request_va_tra_cau_da_xep() {
        let server = FakeProviderServer::start().await.unwrap();
        server.reply("POST", "/v1/orders", 200, json!({"id": "A1"}));
        server.reply("POST", "/v1/orders", 409, json!({"id": "A1", "again": true}));
        let client = autoxide_kernel::unstable::provider::http_client(
            std::time::Duration::from_secs(5),
            autoxide_kernel::unstable::provider::Target::Fixed,
        )
        .unwrap();
        let call = |path: &str| {
            let request = client
                .post(format!("{}{path}", server.url()))
                .header("authorization", "Bearer k")
                .body("{\"a\":1}");
            autoxide_kernel::unstable::provider::send(request, "fake", "test")
        };
        let first = call("/v1/orders?x=1").await.unwrap();
        assert_eq!((first.status, first.json().unwrap()["id"].as_str()), (200, Some("A1")));
        // Câu cuối hàng được dùng lại.
        assert_eq!(call("/v1/orders").await.unwrap().status, 409);
        assert_eq!(call("/v1/orders").await.unwrap().status, 409);
        assert_eq!(call("/unknown").await.unwrap().status, 501);
        let seen = server.take_requests();
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[0].header("Authorization"), Some("Bearer k"));
        assert_eq!(seen[0].query_param("x"), Some("1"));
        assert_eq!(seen[0].json(), json!({"a": 1}));
        assert!(server.take_requests().is_empty());
    }

    #[tokio::test]
    async fn cau_tra_loi_co_header_va_do_tre() {
        let server = FakeProviderServer::start().await.unwrap();
        let delay = std::time::Duration::from_millis(150);
        let reply = Reply::json(429, json!({"busy": true})).header("retry-after", "7").delay(delay);
        server.reply_with("POST", "/v1/messages", reply);
        let client = autoxide_kernel::unstable::provider::http_client(
            std::time::Duration::from_secs(5),
            autoxide_kernel::unstable::provider::Target::Fixed,
        )
        .unwrap();
        let started = std::time::Instant::now();
        let answer = client.post(format!("{}/v1/messages", server.url())).send().await.unwrap();
        assert!(started.elapsed() >= delay);
        assert_eq!(answer.status().as_u16(), 429);
        assert_eq!(answer.headers()["retry-after"], "7");
    }

    // Hàm trả lời động được hỏi trước; `None` rơi về câu đã xếp; request vẫn được ghi lại.
    #[tokio::test]
    async fn tra_loi_dong_truoc_cau_da_xep() {
        let server = FakeProviderServer::start().await.unwrap();
        server.reply("GET", "/queued", 200, json!({"from": "queue"}));
        server.answer_with(|request| {
            (request.path == "/echo").then(|| {
                Reply::json(201, json!({"got": request.query_param("q")})).header("x-fake", "1")
            })
        });
        let client = autoxide_kernel::unstable::provider::http_client(
            std::time::Duration::from_secs(5),
            autoxide_kernel::unstable::provider::Target::Fixed,
        )
        .unwrap();
        let echo = client.get(format!("{}/echo?q=7", server.url())).send().await.unwrap();
        assert_eq!(
            (echo.status().as_u16(), echo.headers()["x-fake"].to_str().unwrap()),
            (201, "1")
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&echo.bytes().await.unwrap()).unwrap(),
            json!({"got": "7"})
        );
        let queued = client.get(format!("{}/queued", server.url())).send().await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&queued.bytes().await.unwrap()).unwrap(),
            json!({"from": "queue"})
        );
        assert_eq!(server.take_requests().len(), 2);
    }
}
