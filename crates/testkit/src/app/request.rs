// Phần gọi HTTP của `TestApp`: `TestRequest`, `TestStream`, `TestResponse`.

use std::fmt;

use crate::http::Method;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Request, header};
use serde_json::Value;
use tower::ServiceExt as _;

use super::{TestApp, TestAppError, fail};

impl TestApp {
    /// Starts a request. `uri` is the full path, e.g. `/api/v1/notes/{id}`.
    pub fn request(&self, method: impl Into<Method>, uri: &str) -> TestRequest<'_> {
        let method = method.into();
        let builder = match method.to_http() {
            Ok(http_method) => Request::builder().method(http_method),
            // Tên method đã được `Method` kiểm là token; còn lỗi thì để `send` báo qua bộ dựng.
            Err(_) => Request::builder().method(method.as_str()),
        };
        TestRequest {
            app: self,
            method: method.to_string(),
            path: uri.split('?').next().unwrap_or(uri).to_owned(),
            checked: true,
            counted: true,
            idempotency_key: method_is_post(&method),
            builder: builder.uri(uri),
            body: None,
        }
    }
}

pub struct TestRequest<'a> {
    app: &'a TestApp,
    method: String,
    /// Path, without the query part.
    path: String,
    /// Check the response against the OpenAPI contract (on by default).
    checked: bool,
    /// Count a successful answer in the API test coverage (off for the leak scanners, which call every endpoint).
    counted: bool,
    /// Add a new random `Idempotency-Key` when the test sends none (on for `POST`, which requires one when signed in).
    idempotency_key: bool,
    builder: axum::http::request::Builder,
    body: Option<Body>,
}

/// Whether a request of `method` gets an automatic `Idempotency-Key` (see [`TestRequest::without_idempotency_key`]).
fn method_is_post(method: &Method) -> bool {
    method.as_str().eq_ignore_ascii_case("post")
}

impl TestRequest<'_> {
    /// `Authorization: Bearer <token>`.
    pub fn token(self, token: &str) -> Self {
        self.header(header::AUTHORIZATION.as_str(), &format!("Bearer {token}"))
    }

    /// `Host: <host>` — a request to a tenant's custom domain (declared with
    /// [`TestAppBuilder::domain`](crate::TestAppBuilder::domain)).
    pub fn host(self, host: &str) -> Self {
        self.header(header::HOST.as_str(), host)
    }

    /// Adds a header.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.builder = self.builder.header(name, value);
        self
    }

    /// JSON body (with `Content-Type: application/json`).
    pub fn json(self, body: Value) -> Self {
        let mut request = self.header(header::CONTENT_TYPE.as_str(), "application/json");
        request.body = Some(Body::from(body.to_string()));
        request
    }

    /// Raw body (set `Content-Type` yourself with [`TestRequest::header`]).
    pub fn bytes(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = Some(Body::from(body.into()));
        self
    }

    /// A body sent in `chunks`, with no `Content-Length`: an upload whose size the client does not announce (set
    /// `Content-Type` yourself with [`TestRequest::header`]). Each chunk arrives only after the server waited for it, as
    /// from a network, and is taken from `chunks` only then.
    pub fn chunks(
        mut self,
        chunks: impl IntoIterator<Item = Vec<u8>, IntoIter: Send + 'static>,
    ) -> Self {
        use futures_util::StreamExt as _;
        // Nhường lượt trước mỗi mảnh: thân có sẵn ngay thì test không thấy được điều xảy ra trong lúc máy chủ chờ thân.
        let arriving = futures_util::stream::iter(chunks).then(|chunk| async move {
            tokio::task::yield_now().await;
            Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(chunk))
        });
        self.body = Some(Body::from_stream(arriving));
        self
    }

    fn add_idempotency_key(&mut self) {
        let sent = self
            .builder
            .headers_ref()
            .is_some_and(|headers| headers.contains_key("idempotency-key"));
        if self.idempotency_key && !sent {
            let builder = std::mem::take(&mut self.builder);
            self.builder = builder.header("idempotency-key", uuid::Uuid::new_v4().to_string());
        }
    }

    /// Sends no `Idempotency-Key` unless the test adds one with [`header`](Self::header) — for a test of a `POST`
    /// without a key (by default a `POST` gets a new random key, as the SDKs do).
    pub fn without_idempotency_key(mut self) -> Self {
        self.idempotency_key = false;
        self
    }

    /// Does not check the response against the OpenAPI contract — only for tests that deliberately produce an
    /// answer outside the contract. A contract mismatch is usually a real bug (in the docs or the code): fix
    /// it instead of calling this.
    pub fn unchecked(mut self) -> Self {
        self.checked = false;
        self
    }

    /// Does not count the answer in the API test coverage: for the leak scanners, which call every endpoint as
    /// someone who must see nothing — an empty page there is not a test of the endpoint.
    pub(crate) fn uncounted(mut self) -> Self {
        self.counted = false;
        self
    }

    /// Sends through the router (no network port opened) and reads the whole answer. A response that deviates
    /// from the endpoint's OpenAPI contract (undeclared status code, wrong media type, wrong body schema) is
    /// an error — unless [`unchecked`](Self::unchecked) is called.
    pub async fn send(mut self) -> Result<TestResponse, TestAppError> {
        self.add_idempotency_key();
        let request = self
            .builder
            .body(self.body.unwrap_or_else(Body::empty))
            .map_err(|e| fail("request", e))?;
        // Lỗi của `Router` là `Infallible` (không bao giờ xảy ra): `let Ok(…) = …` không cần nhánh lỗi.
        let Ok(response) = self.app.router.clone().oneshot(request).await;
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .map_err(|e| fail("body", e))?;
        if self.checked {
            let content_type =
                headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok());
            crate::contract::check(
                &self.app.contract,
                &self.method,
                &self.path,
                status.as_u16(),
                content_type,
                &body,
            )
            .map_err(|e| fail("response does not match docs/openapi.json", e))?;
        }
        // Đếm SAU khi kiểm hợp đồng: câu trả lời sai hợp đồng (send trả lỗi) không tính là đã có test.
        if self.counted
            && status.as_u16() < 400
            && let Some(template) =
                crate::contract::template(&self.app.contract, &self.method, &self.path)
        {
            crate::coverage::http(&self.method, template);
        }
        Ok(TestResponse {
            status: crate::http::StatusCode::of(status),
            headers,
            body: body.to_vec(),
        })
    }

    /// Sends through the router and returns the answer while its body is still coming: the status now, the body
    /// piece by piece with [`TestStream::next_chunk`] — for an endpoint that never ends its body (Server-Sent
    /// Events). Not checked against the OpenAPI contract: the body is never complete.
    pub async fn open_stream(mut self) -> Result<TestStream, TestAppError> {
        self.add_idempotency_key();
        let request = self
            .builder
            .body(self.body.unwrap_or_else(Body::empty))
            .map_err(|e| fail("request", e))?;
        let Ok(response) = self.app.router.clone().oneshot(request).await;
        let status = crate::http::StatusCode::of(response.status());
        Ok(TestStream { status, body: response.into_body().into_data_stream() })
    }
}

/// An answer whose body is read as it comes, from [`TestRequest::open_stream`].
pub struct TestStream {
    status: crate::http::StatusCode,
    body: axum::body::BodyDataStream,
}

impl TestStream {
    /// The status.
    pub fn status_code(&self) -> crate::http::StatusCode {
        self.status
    }

    /// The next piece of the body, waiting at most `wait`; `None` when the body has ended, failed, or nothing came
    /// in time.
    pub async fn next_chunk(&mut self, wait: std::time::Duration) -> Option<Vec<u8>> {
        use futures_util::StreamExt as _;
        match tokio::time::timeout(wait, self.body.next()).await {
            Ok(Some(Ok(bytes))) => Some(bytes.to_vec()),
            _ => None,
        }
    }
}

impl fmt::Debug for TestStream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("TestStream").field("status", &self.status).finish_non_exhaustive()
    }
}

/// An answer whose body has been fully read.
#[derive(Debug)]
pub struct TestResponse {
    status: crate::http::StatusCode,
    // Kiểu `http` chỉ ở bên trong: test đọc header qua `header` / `header_all` / `has_header` (tên là chuỗi), nên
    // không phải khai `axum` / `http`.
    headers: HeaderMap,
    body: Vec<u8>,
}

impl TestResponse {
    /// The status (`assert_eq!(response.status_code(), StatusCode::CREATED)` with
    /// [`autoxide_testkit::http::StatusCode`](crate::http::StatusCode)).
    pub fn status_code(&self) -> crate::http::StatusCode {
        self.status
    }

    /// Header value as a string (name in any case); `""` when absent or not ASCII. The first value when the
    /// header is repeated ([`header_all`](Self::header_all) gives every one).
    pub fn header(&self, name: impl AsRef<str>) -> &str {
        self.headers
            .get(name.as_ref())
            .and_then(|value: &HeaderValue| value.to_str().ok())
            .unwrap_or("")
    }

    /// Every value of a repeated header (`Vary`, `Set-Cookie`), in order; values that are not ASCII are skipped.
    pub fn header_all(&self, name: impl AsRef<str>) -> Vec<&str> {
        self.headers.get_all(name.as_ref()).iter().filter_map(|value| value.to_str().ok()).collect()
    }

    /// Every header as `(name, value)`, names in lower case, in order; values that are not ASCII are skipped.
    pub fn header_pairs(&self) -> Vec<(&str, &str)> {
        self.headers
            .iter()
            .filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?)))
            .collect()
    }

    /// Whether the response has header `name`.
    pub fn has_header(&self, name: impl AsRef<str>) -> bool {
        self.headers.contains_key(name.as_ref())
    }

    /// The body as bytes.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Body as JSON; `Value::Null` when empty or not JSON.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    /// Body as text (UTF-8, broken characters replaced).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}
