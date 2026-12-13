//! [`Upload`]: the raw body of a request read as a stream (a file upload that must not sit in memory whole), and
//! [`StreamedDownload`]: a file sent back as a stream. Kernel types, so a module never names the HTTP library's
//! body or response.

use axum::extract::{FromRequest, Request};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{StreamExt as _, TryStreamExt as _};

use super::{Disposition, content_disposition};
use crate::error::{Error, ErrorKind};
use crate::storage::ByteStream;

/// Why reading an [`Upload`] stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UploadFailure {
    /// The body went past the route's body limit (`BodyLimit`, `Manifest::body_limits`).
    TooLarge,
    /// The client stopped sending before the whole body arrived.
    Interrupted,
}

/// The raw request body as a stream. Take it as the **last** input of a handler (it consumes the body):
/// `upload: Upload`, then `upload.into_stream(|failure| …)` turns each read failure into the module's own error.
pub struct Upload(axum::body::Body);

impl Upload {
    /// The body as a [`ByteStream`]; a read failure becomes `on_error(failure)`.
    pub fn into_stream(
        self,
        on_error: impl Fn(UploadFailure) -> Error + Send + Sync + 'static,
    ) -> ByteStream {
        self.0
            .into_data_stream()
            .map_err(move |error| {
                if super::is_too_large(&error) {
                    on_error(UploadFailure::TooLarge)
                } else {
                    on_error(UploadFailure::Interrupted)
                }
            })
            .boxed()
    }
}

impl std::fmt::Debug for Upload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Upload")
    }
}

// Lấy thân request (không lỗi): đọc dần khi module kéo stream, lớp giới hạn thân của kernel vẫn áp.
impl<S: Send + Sync> FromRequest<S> for Upload {
    type Rejection = std::convert::Infallible;

    async fn from_request(request: Request, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Upload(request.into_body()))
    }
}

/// Whether the request is a `HEAD` (the router answers `HEAD` with the `GET` handler and drops the body): a download
/// handler that counts or records each download takes it so a `HEAD` is not counted as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsHead(pub bool);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for IsHead {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(IsHead(parts.method == axum::http::Method::HEAD))
    }
}

/// A file to download, sent as a stream: its media type, size, name (`Content-Disposition: attachment`, or
/// [`inline`](Self::inline)), and optionally an `ETag` and `Cache-Control`; or [`not_modified`](Self::not_modified)
/// (304) when the client already has this version (`version::none_match`). For byte ranges (RFC 9110 §14):
/// [`accept_ranges`](Self::accept_ranges), [`range`](Self::range) (206) and
/// [`range_not_satisfiable`](Self::range_not_satisfiable) (416). For `HEAD`, [`headers_only`](Self::headers_only)
/// sends the same headers without reading the content. A response with the file (200, 206, `HEAD`) always carries
/// `X-Content-Type-Options: nosniff` and the API's sandboxing `Content-Security-Policy`
/// (`unstable::http::API_CSP`), whether or not the server's security headers are on.
pub struct StreamedDownload(Reply);

enum Reply {
    NotModified {
        etag: Option<String>,
        cache_control: Option<&'static str>,
    },
    Unsatisfiable {
        error: Error,
        size: u64,
    },
    File {
        content: Option<ByteStream>,
        content_type: String,
        file_name: String,
        disposition: Disposition,
        length: Option<u64>,
        range: Option<(u64, u64, u64)>,
        accept_ranges: bool,
        etag: Option<String>,
        cache_control: Option<&'static str>,
    },
}

impl StreamedDownload {
    /// The file `file_name` of type `content_type`, read from `content`.
    pub fn new(
        content: ByteStream,
        content_type: impl Into<String>,
        file_name: impl Into<String>,
    ) -> Self {
        Self::file(Some(content), content_type.into(), file_name.into())
    }

    /// The headers [`new`](Self::new) would send, with no body: the answer to `HEAD`, without reading the
    /// content (set [`length`](Self::length) to its size).
    pub fn headers_only(content_type: impl Into<String>, file_name: impl Into<String>) -> Self {
        Self::file(None, content_type.into(), file_name.into())
    }

    fn file(content: Option<ByteStream>, content_type: String, file_name: String) -> Self {
        StreamedDownload(Reply::File {
            content,
            content_type,
            file_name,
            disposition: Disposition::Attachment,
            length: None,
            range: None,
            accept_ranges: false,
            etag: None,
            cache_control: None,
        })
    }

    /// `304 Not Modified`, no body ([`etag`](Self::etag) and [`cache_control`](Self::cache_control) still apply,
    /// as RFC 9110 §15.4.5 asks).
    pub fn not_modified() -> Self {
        StreamedDownload(Reply::NotModified { etag: None, cache_control: None })
    }

    /// `416 Range Not Satisfiable`: `error` as its usual Problem response, with `Content-Range: bytes */size`
    /// (the requested range is outside the `size` bytes of the content).
    pub fn range_not_satisfiable(error: Error, size: u64) -> Self {
        StreamedDownload(Reply::Unsatisfiable { error, size })
    }

    /// Also sends `Content-Length: length` (the exact size of `content`; for a [`range`](Self::range), the size of
    /// the part).
    #[must_use]
    pub fn length(mut self, length: u64) -> Self {
        if let Reply::File { length: slot, .. } = &mut self.0 {
            *slot = Some(length);
        }
        self
    }

    /// Shown in the browser (`Content-Disposition: inline`) instead of saved; for a type the browser shows
    /// safely, such as a raster image.
    #[must_use]
    pub fn inline(mut self) -> Self {
        if let Reply::File { disposition, .. } = &mut self.0 {
            *disposition = Disposition::Inline;
        }
        self
    }

    /// Also sends `Accept-Ranges: bytes`: the client may ask for a part of the content.
    #[must_use]
    pub fn accept_ranges(mut self) -> Self {
        if let Reply::File { accept_ranges, .. } = &mut self.0 {
            *accept_ranges = true;
        }
        self
    }

    /// `206 Partial Content`: `content` holds bytes `start..end` (end excluded) of the `size` bytes of the file,
    /// sent with `Content-Range`. A range that is not `start < end <= size` becomes
    /// [`range_not_satisfiable`](Self::range_not_satisfiable) (416, code `range_not_satisfiable`, `content` is not
    /// sent): never a `Content-Range` that describes bytes the file does not have.
    #[must_use]
    pub fn range(mut self, start: u64, end: u64, size: u64) -> Self {
        if !(start < end && end <= size) {
            // Khoảng rỗng hay vượt cỡ file: header `Content-Range` sẽ sai (vd `bytes 5-4/10`), client đọc
            // nhầm. Trả 416 như RFC 9110 §15.5.17 thay vì gửi 206 hỏng. Module tự phân tích `Range` thì không bao
            // giờ tới đây: tới là lỗi của module, ghi log để thấy.
            tracing::warn!(
                start,
                end,
                size,
                "StreamedDownload::range got a range outside the content"
            );
            let error = Error::new(
                ErrorKind::RangeNotSatisfiable,
                "range_not_satisfiable",
                "The requested range is outside the content, which is {size} bytes long.",
            )
            .with_param("size", size);
            return Self::range_not_satisfiable(error, size);
        }
        if let Reply::File { range, .. } = &mut self.0 {
            *range = Some((start, end, size));
        }
        self
    }

    /// Also sends `ETag: etag` (a full value, double quotes included).
    #[must_use]
    pub fn etag(mut self, etag: impl Into<String>) -> Self {
        match &mut self.0 {
            Reply::File { etag: slot, .. } | Reply::NotModified { etag: slot, .. } => {
                *slot = Some(etag.into());
            }
            Reply::Unsatisfiable { .. } => {}
        }
        self
    }

    /// Also sends `Cache-Control: value`, e.g. `private, no-cache`.
    #[must_use]
    pub fn cache_control(mut self, value: &'static str) -> Self {
        match &mut self.0 {
            Reply::File { cache_control: slot, .. }
            | Reply::NotModified { cache_control: slot, .. } => *slot = Some(value),
            Reply::Unsatisfiable { .. } => {}
        }
        self
    }
}

impl std::fmt::Debug for StreamedDownload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Reply::NotModified { .. } => f.write_str("StreamedDownload::NotModified"),
            Reply::Unsatisfiable { size, .. } => {
                f.debug_struct("StreamedDownload::Unsatisfiable").field("size", size).finish()
            }
            Reply::File { file_name, .. } => f
                .debug_struct("StreamedDownload")
                .field("file_name", file_name)
                .finish_non_exhaustive(),
        }
    }
}

impl IntoResponse for StreamedDownload {
    fn into_response(self) -> Response {
        // Giá trị do module đưa (loại, tên, ETag, Cache-Control) sai cú pháp header thì trả lỗi nội bộ (500), không
        // gửi file thiếu header hay đoán loại khác.
        let value = |text: &str| HeaderValue::from_str(text).map_err(Error::internal);
        let (mut response, headers) = match self.0 {
            Reply::NotModified { etag, cache_control } => {
                let mut headers = Vec::new();
                if let Some(etag) = etag {
                    headers.push((header::ETAG, value(&etag)));
                }
                if let Some(cache_control) = cache_control {
                    headers.push((header::CACHE_CONTROL, value(cache_control)));
                }
                (StatusCode::NOT_MODIFIED.into_response(), headers)
            }
            Reply::Unsatisfiable { error, size } => {
                let range =
                    HeaderValue::try_from(format!("bytes */{size}")).map_err(Error::internal);
                (error.into_response(), vec![(header::CONTENT_RANGE, range)])
            }
            Reply::File {
                content,
                content_type,
                file_name,
                disposition,
                length,
                range,
                accept_ranges,
                etag,
                cache_control,
            } => {
                // `nosniff` và CSP `sandbox` gắn tại đây, không dựa vào lớp header bảo mật chung (người vận hành tắt
                // được bằng `AUTOXIDE_HTTP_SECURITY_HEADERS=false`): file người dùng tải lên mở trong trình duyệt
                // không bị đoán thành HTML / script và không chạy script nào.
                let mut headers = vec![
                    (header::X_CONTENT_TYPE_OPTIONS, Ok(HeaderValue::from_static("nosniff"))),
                    (header::CONTENT_SECURITY_POLICY, Ok(HeaderValue::from_static(super::API_CSP))),
                    (header::CONTENT_TYPE, value(&content_type)),
                    (
                        header::CONTENT_DISPOSITION,
                        value(&content_disposition(disposition, &file_name)),
                    ),
                ];
                if let Some(length) = length {
                    headers.push((header::CONTENT_LENGTH, Ok(HeaderValue::from(length))));
                }
                let status = match range {
                    Some((start, end, size)) => {
                        let text = format!("bytes {start}-{}/{size}", end.saturating_sub(1));
                        headers.push((header::CONTENT_RANGE, value(&text)));
                        StatusCode::PARTIAL_CONTENT
                    }
                    None => StatusCode::OK,
                };
                if accept_ranges {
                    headers.push((header::ACCEPT_RANGES, Ok(HeaderValue::from_static("bytes"))));
                }
                if let Some(etag) = etag {
                    headers.push((header::ETAG, value(&etag)));
                }
                if let Some(cache_control) = cache_control {
                    headers.push((header::CACHE_CONTROL, value(cache_control)));
                }
                let response = match content {
                    Some(content) => {
                        (status, axum::body::Body::from_stream(content)).into_response()
                    }
                    None => status.into_response(),
                };
                (response, headers)
            }
        };
        for (name, value) in headers {
            match value {
                Ok(value) => {
                    response.headers_mut().insert(name, value);
                }
                Err(error) => return error.into_response(),
            }
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tai_ve_dang_stream_va_304() {
        let chunks =
            futures_util::stream::iter([Ok(bytes::Bytes::from("ab")), Ok("c".into())]).boxed();
        let response = StreamedDownload::new(chunks, "text/plain", "báo cáo.txt")
            .length(3)
            .etag("\"v1\"")
            .cache_control("private, no-cache")
            .into_response();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers().clone();
        assert_eq!(headers[header::CONTENT_TYPE], "text/plain");
        assert_eq!(headers[header::CONTENT_LENGTH], "3");
        assert_eq!(headers[header::ETAG], "\"v1\"");
        assert_eq!(headers[header::CACHE_CONTROL], "private, no-cache");
        // Tự gắn, không cần lớp header bảo mật chung.
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::CONTENT_SECURITY_POLICY], super::super::API_CSP);
        assert!(
            headers[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap_or_default()
                .starts_with("attachment;")
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap_or_default();
        assert_eq!(body.as_ref(), b"abc");
        let response = StreamedDownload::not_modified().into_response();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        // Loại do module đưa sai cú pháp header: lỗi nội bộ, không gửi file.
        let empty = futures_util::stream::iter(Vec::<Result<bytes::Bytes, Error>>::new()).boxed();
        let response = StreamedDownload::new(empty, "text/plain\n", "a.txt").into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn khoang_byte_inline_304_co_header_va_head() {
        let part = futures_util::stream::iter([Ok(bytes::Bytes::from("bcd"))]).boxed();
        let response = StreamedDownload::new(part, "image/png", "a.png")
            .inline()
            .accept_ranges()
            .range(1, 4, 10)
            .length(3)
            .etag("\"v1\"")
            .into_response();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        let headers = response.headers().clone();
        assert_eq!(headers[header::CONTENT_RANGE], "bytes 1-3/10");
        assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
        assert_eq!(headers[header::CONTENT_LENGTH], "3");
        assert!(
            headers[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap_or_default()
                .starts_with("inline;")
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap_or_default();
        assert_eq!(body.as_ref(), b"bcd");

        let response = StreamedDownload::not_modified()
            .etag("\"v1\"")
            .cache_control("no-cache")
            .into_response();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(response.headers()[header::ETAG], "\"v1\"");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");

        let error = Error::new(crate::error::ErrorKind::RangeNotSatisfiable, "test.range", "Out.");
        let response = StreamedDownload::range_not_satisfiable(error, 10).into_response();
        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes */10");

        // Khoảng không thoả `start < end <= size`: 416 kèm `Content-Range: bytes */size`, không gửi nội dung.
        for (start, end) in [(4, 4), (5, 4), (0, 11), (10, 11)] {
            let part = futures_util::stream::iter([Ok(bytes::Bytes::from("x"))]).boxed();
            let response = StreamedDownload::new(part, "image/png", "a.png")
                .range(start, end, 10)
                .length(1)
                .etag("\"v1\"")
                .into_response();
            assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE, "{start}..{end}");
            assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes */10");
            let body =
                axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap_or_default();
            let problem: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            assert_eq!(problem["code"], "range_not_satisfiable");
        }
        // Biên: phần cuối cùng đúng tới hết file vẫn là 206.
        let part = futures_util::stream::iter([Ok(bytes::Bytes::from("j"))]).boxed();
        let response =
            StreamedDownload::new(part, "image/png", "a.png").range(9, 10, 10).into_response();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 9-9/10");

        let response =
            StreamedDownload::headers_only("application/pdf", "a.pdf").length(10).into_response();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "10");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap_or_default();
        assert!(body.is_empty());
    }
}
