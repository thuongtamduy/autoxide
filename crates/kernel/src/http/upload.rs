//! [`Upload`]: the raw body of a request read as a stream (a file upload that must not sit in memory whole), and
//! [`StreamedDownload`]: a file sent back as a stream. Kernel types, so a module never names the HTTP library's
//! body or response.

use axum::extract::{FromRequest, Request};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{StreamExt as _, TryStreamExt as _};

use super::{Disposition, content_disposition};
use crate::error::Error;
use crate::storage::ByteStream;

/// Why reading an [`Upload`] stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UploadFailure {
    /// The body went past the route's body limit (`BodyLimit`, `Module::body_limits`).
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

/// A file to download, sent as a stream: its media type, size, name (`Content-Disposition: attachment`), and
/// optionally an `ETag` and `Cache-Control`; or [`not_modified`](Self::not_modified) (304) when the client already
/// has this version (`version::none_match`).
pub struct StreamedDownload(Reply);

enum Reply {
    NotModified,
    File {
        content: ByteStream,
        content_type: String,
        file_name: String,
        length: Option<u64>,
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
        StreamedDownload(Reply::File {
            content,
            content_type: content_type.into(),
            file_name: file_name.into(),
            length: None,
            etag: None,
            cache_control: None,
        })
    }

    /// `304 Not Modified`, no body.
    pub fn not_modified() -> Self {
        StreamedDownload(Reply::NotModified)
    }

    /// Also sends `Content-Length: length` (the exact size of `content`).
    #[must_use]
    pub fn length(mut self, length: u64) -> Self {
        if let Reply::File { length: slot, .. } = &mut self.0 {
            *slot = Some(length);
        }
        self
    }

    /// Also sends `ETag: etag` (a full value, double quotes included).
    #[must_use]
    pub fn etag(mut self, etag: impl Into<String>) -> Self {
        if let Reply::File { etag: slot, .. } = &mut self.0 {
            *slot = Some(etag.into());
        }
        self
    }

    /// Also sends `Cache-Control: value`, e.g. `private, no-cache`.
    #[must_use]
    pub fn cache_control(mut self, value: &'static str) -> Self {
        if let Reply::File { cache_control: slot, .. } = &mut self.0 {
            *slot = Some(value);
        }
        self
    }
}

impl std::fmt::Debug for StreamedDownload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Reply::NotModified => f.write_str("StreamedDownload::NotModified"),
            Reply::File { file_name, .. } => f
                .debug_struct("StreamedDownload")
                .field("file_name", file_name)
                .finish_non_exhaustive(),
        }
    }
}

impl IntoResponse for StreamedDownload {
    fn into_response(self) -> Response {
        let Reply::File { content, content_type, file_name, length, etag, cache_control } = self.0
        else {
            return StatusCode::NOT_MODIFIED.into_response();
        };
        // Giá trị do module đưa (loại, tên, ETag, Cache-Control) sai cú pháp header thì trả lỗi nội bộ (500), không
        // gửi file thiếu header hay đoán loại khác.
        let value = |text: &str| HeaderValue::from_str(text).map_err(Error::internal);
        let mut headers = vec![
            (header::CONTENT_TYPE, value(&content_type)),
            (
                header::CONTENT_DISPOSITION,
                value(&content_disposition(Disposition::Attachment, &file_name)),
            ),
        ];
        if let Some(length) = length {
            headers.push((header::CONTENT_LENGTH, Ok(HeaderValue::from(length))));
        }
        if let Some(etag) = etag {
            headers.push((header::ETAG, value(&etag)));
        }
        if let Some(cache_control) = cache_control {
            headers.push((header::CACHE_CONTROL, value(cache_control)));
        }
        let mut response = axum::body::Body::from_stream(content).into_response();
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
}
