//! Responses besides the envelopes of [`response`](crate::response): [`NoContent`], [`Download`],
//! [`DownloadStream`], [`PublicCache`], the [`NoStore`] wrapper and the hand-built [`Reply`].

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::{Disposition, content_disposition};

/// `204 No Content`: the request succeeded and there is nothing to send back (a delete, for example).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoContent;

impl IntoResponse for NoContent {
    fn into_response(self) -> Response {
        StatusCode::NO_CONTENT.into_response()
    }
}

/// A response that carries a secret shown only once (a new API key, a webhook signing secret): the wrapped
/// response with `Cache-Control: no-store`, so no proxy or browser keeps it and the idempotency layer does not
/// store it in the database - a retry with the same `Idempotency-Key` gets `409 idempotency_result_not_kept`
/// instead of the secret again. `Ok(NoStore(Created::new(path, data)))`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoStore<T>(pub T);

impl<T: IntoResponse> IntoResponse for NoStore<T> {
    fn into_response(self) -> Response {
        let mut response = self.0.into_response();
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
}

/// A file to download: its bytes, media type and file name (`Content-Disposition: attachment`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Download {
    /// The content of the file.
    pub bytes: Vec<u8>,
    /// Its media type, e.g. `text/csv; charset=utf-8`.
    pub content_type: String,
    /// The name the client saves it as.
    pub file_name: String,
}

impl Download {
    /// A file named `file_name` of type `content_type`.
    pub fn new(
        bytes: Vec<u8>,
        content_type: impl Into<String>,
        file_name: impl Into<String>,
    ) -> Self {
        Download { bytes, content_type: content_type.into(), file_name: file_name.into() }
    }
}

impl IntoResponse for Download {
    fn into_response(self) -> Response {
        let content_type = HeaderValue::from_str(&self.content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream"));
        let disposition = content_disposition(Disposition::Attachment, &self.file_name);
        let mut response = (StatusCode::OK, self.bytes).into_response();
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, content_type);
        if let Ok(value) = HeaderValue::from_str(&disposition) {
            headers.insert(header::CONTENT_DISPOSITION, value);
        }
        response
    }
}

/// A file to download read as a stream ([`StoredFile`](crate::storage::StoredFile) from storage): never held in
/// memory in full. `Content-Length` is the stored size, `Content-Disposition: attachment` with `file_name`.
pub struct DownloadStream {
    file: crate::storage::StoredFile,
    content_type: String,
    file_name: String,
}

impl DownloadStream {
    /// `file`, of type `content_type`, saved by the client as `file_name`.
    pub fn new(
        file: crate::storage::StoredFile,
        content_type: impl Into<String>,
        file_name: impl Into<String>,
    ) -> Self {
        DownloadStream { file, content_type: content_type.into(), file_name: file_name.into() }
    }
}

impl std::fmt::Debug for DownloadStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DownloadStream")
            .field("size", &self.file.size)
            .field("content_type", &self.content_type)
            .field("file_name", &self.file_name)
            .finish_non_exhaustive()
    }
}

impl IntoResponse for DownloadStream {
    fn into_response(self) -> Response {
        let content_type = HeaderValue::from_str(&self.content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream"));
        let disposition = content_disposition(Disposition::Attachment, &self.file_name);
        let size = self.file.size;
        let mut response = axum::body::Body::from_stream(self.file.content).into_response();
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, content_type);
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
        if let Ok(value) = HeaderValue::from_str(&disposition) {
            headers.insert(header::CONTENT_DISPOSITION, value);
        }
        response
    }
}

/// A public, anonymous read that caches may keep for `max_age` seconds (`Cache-Control: public, max-age=…`), with
/// an optional `ETag` — e.g. a reference list that changes only when an administrator imports a new one. The
/// kernel's cache layer still turns `public` into `private` for a signed-in request, and answers `304` when
/// `If-None-Match` matches the `ETag`. Wraps any result a handler returns (`Data`, `Page`).
///
/// The handler picks `max_age` itself, so `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS` does not apply and no
/// `Vary: Accept-Language` is added: use it only for bodies that do not depend on the language and that may be
/// kept that long. Content that can change at any time uses the `public, no-cache` convention of the cache layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicCache<T> {
    body: T,
    etag: Option<String>,
    max_age: u32,
}

impl<T> PublicCache<T> {
    /// `body`, cacheable for `max_age` seconds.
    pub fn new(body: T, max_age: u32) -> Self {
        PublicCache { body, etag: None, max_age }
    }

    /// With the `ETag` header `etag` (a quoted string such as `"abc123"`); `None` sends none. A value that is not
    /// a valid header is left out.
    #[must_use]
    pub fn with_etag(mut self, etag: Option<String>) -> Self {
        self.etag = etag;
        self
    }
}

// Cài trait của axum cho kiểu kernel: chi tiết bên trong, ngoài hợp đồng (D-20261128-library-layer-plan mục 1).
impl<T: IntoResponse> IntoResponse for PublicCache<T> {
    fn into_response(self) -> Response {
        let mut response = self.body.into_response();
        let headers = response.headers_mut();
        if let Some(value) = self.etag.and_then(|etag| HeaderValue::from_str(&etag).ok()) {
            headers.insert(header::ETAG, value);
        }
        if let Ok(value) = HeaderValue::from_str(&format!("public, max-age={}", self.max_age)) {
            headers.insert(header::CACHE_CONTROL, value);
        }
        response
    }
}

/// A response built by hand, for a handler that decides the status and headers itself — serving a stored file with
/// `ETag`, `304 Not Modified`, `206 Partial Content` and `Range` (RFC 9110). Start from [`ok`](Self::ok),
/// [`partial`](Self::partial), [`not_modified`](Self::not_modified) or [`problem`](Self::problem), add headers,
/// and optionally a [`stream`](Self::stream) body (sent as it is read, never held in memory in full).
///
/// ```
/// use autoxide_kernel::http::Reply;
///
/// # fn main() -> Result<(), autoxide_kernel::error::Error> {
/// let reply = Reply::not_modified().header("etag", "\"v1\"")?.header("cache-control", "no-cache")?;
/// # let _ = reply;
/// # Ok(())
/// # }
/// ```
pub struct Reply {
    status: StatusCode,
    problem: Option<crate::error::Error>,
    headers: axum::http::HeaderMap,
    body: Option<crate::storage::ByteStream>,
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reply")
            .field("status", &self.status)
            .field("problem", &self.problem)
            .field("headers", &self.headers)
            .finish_non_exhaustive()
    }
}

impl Reply {
    fn with_status(status: StatusCode) -> Self {
        Reply { status, problem: None, headers: axum::http::HeaderMap::new(), body: None }
    }

    /// `200 OK`.
    pub fn ok() -> Self {
        Reply::with_status(StatusCode::OK)
    }

    /// `206 Partial Content` (a byte range of the content; add `Content-Range`).
    pub fn partial() -> Self {
        Reply::with_status(StatusCode::PARTIAL_CONTENT)
    }

    /// `304 Not Modified` (the client's copy named in `If-None-Match` is current); never has a body.
    pub fn not_modified() -> Self {
        Reply::with_status(StatusCode::NOT_MODIFIED)
    }

    /// `error` as its usual Problem response, with the headers added after (e.g. `Content-Range: bytes */<size>`
    /// on a `416`).
    pub fn problem(error: crate::error::Error) -> Self {
        Reply { problem: Some(error), ..Reply::ok() }
    }

    /// Sets header `name` (lowercase, e.g. `content-type`) to `value`, replacing an earlier value. A name or value
    /// that is not a valid header is an internal error: the handler built it from its own data.
    pub fn header(mut self, name: &str, value: &str) -> Result<Self, crate::error::Error> {
        let name = axum::http::HeaderName::from_bytes(name.as_bytes())
            .map_err(crate::error::Error::internal)?;
        let value = HeaderValue::from_str(value).map_err(crate::error::Error::internal)?;
        self.headers.insert(name, value);
        Ok(self)
    }

    /// The body, sent as it is read; set `content-length` yourself when it is known.
    #[must_use]
    pub fn stream(mut self, content: crate::storage::ByteStream) -> Self {
        self.body = Some(content);
        self
    }
}

// Cài trait của axum cho kiểu kernel: chi tiết bên trong, ngoài hợp đồng (D-20261128-library-layer-plan mục 1).
impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        let mut response = match (self.problem, self.body) {
            (Some(error), _) => error.into_response(),
            (None, Some(body)) => {
                (self.status, axum::body::Body::from_stream(body)).into_response()
            }
            (None, None) => self.status.into_response(),
        };
        response.headers_mut().extend(self.headers);
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tra_204_va_tep_tai_ve() {
        assert_eq!(NoContent.into_response().status(), StatusCode::NO_CONTENT);
        let response = Download::new(b"a,b\n".to_vec(), "text/csv; charset=utf-8", "đơn hàng.csv")
            .into_response();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/csv; charset=utf-8");
        let disposition =
            response.headers()[header::CONTENT_DISPOSITION].to_str().unwrap_or_default();
        assert!(disposition.starts_with("attachment;"), "{disposition}");
        let response = NoStore(NoContent).into_response();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        // Content-Type sai cú pháp: không lỗi, dùng kiểu nhị phân chung.
        let response = Download::new(Vec::new(), "bad\nvalue", "x").into_response();
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/octet-stream");
    }

    #[tokio::test]
    async fn tra_loi_tu_dung_trang_thai_header_va_stream() {
        use futures_util::StreamExt as _;
        use http_body_util::BodyExt as _;
        let content = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"abc"))]).boxed();
        let response = Reply::partial()
            .header("content-range", "bytes 0-2/10")
            .unwrap()
            .header("content-length", "3")
            .unwrap()
            .stream(content)
            .into_response();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 0-2/10");
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "3");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"abc");

        let response = Reply::not_modified().header("etag", "\"v\"").unwrap().into_response();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(response.headers()[header::ETAG], "\"v\"");
        assert!(Reply::ok().header("bad name", "x").is_err());
        assert!(Reply::ok().header("etag", "bad\nvalue").is_err());

        let error = crate::error::Error::new(
            crate::error::ErrorKind::RangeNotSatisfiable,
            "test.range",
            "Outside.",
        );
        let response =
            Reply::problem(error).header("content-range", "bytes */10").unwrap().into_response();
        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes */10");
    }

    #[test]
    fn cache_cong_khai_them_etag_va_cache_control() {
        let response = PublicCache::new(NoContent, 86_400)
            .with_etag(Some("\"abc\"".to_owned()))
            .into_response();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(response.headers()[header::ETAG], "\"abc\"");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "public, max-age=86400");
        let response = PublicCache::new(NoContent, 60)
            .with_etag(Some("bad\nvalue".to_owned()))
            .into_response();
        assert!(response.headers().get(header::ETAG).is_none());
        assert_eq!(response.headers()[header::CACHE_CONTROL], "public, max-age=60");
    }

    #[tokio::test]
    async fn tai_ve_dang_stream_co_do_dai_va_ten_tep() {
        use axum::body::HttpBody as _;
        let chunks: Vec<Result<bytes::Bytes, crate::error::Error>> =
            vec![Ok(bytes::Bytes::from_static(b"a,b\n")), Ok(bytes::Bytes::from_static(b"1,2\n"))];
        let file = crate::storage::StoredFile::new(8, Box::pin(futures_util::stream::iter(chunks)));
        let response =
            DownloadStream::new(file, "text/csv; charset=utf-8", "x.csv").into_response();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "8");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/csv; charset=utf-8");
        let disposition =
            response.headers()[header::CONTENT_DISPOSITION].to_str().unwrap_or_default();
        assert!(disposition.starts_with("attachment;"), "{disposition}");
        assert_eq!(response.into_body().size_hint().lower(), 0);
    }
}
