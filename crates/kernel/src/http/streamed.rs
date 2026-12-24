//! [`StreamedDownload`]: a file sent back as a stream, whole or in part. A kernel type, so a module never names the HTTP
//! library's body or response. What part the client asks for: [`RangeRequest`].

use std::borrow::Cow;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::range::{RangeRequest, RequestedRange};
use super::{Disposition, content_disposition};
use crate::error::{Error, ErrorKind};
use crate::stream::{self, ByteStream};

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
/// (304) when the client already has this version ([`version::none_match`](crate::version::none_match)).
///
/// Let a client resume an interrupted download with [`resumable`](Self::resumable), which answers its `Range`:
///
/// ```
/// use autoxide_kernel::http::{RangeRequest, StreamedDownload};
/// use autoxide_kernel::stream::ByteStream;
///
/// // In a handler: `range: RangeRequest` is one of its inputs, `content` comes from `Attachments::open`.
/// fn send(content: ByteStream, size: u64, sha256: &str, range: RangeRequest) -> StreamedDownload {
///     StreamedDownload::new(content, "application/pdf", "contract.pdf")
///         .etag(format!("\"{sha256}\""))
///         .cache_control("private, no-cache")
///         .resumable(range, size)
/// }
/// ```
///
/// A module that can open its content at an offset does the same by hand and reads only the part:
/// [`RangeRequest::resolve`], then [`range`](Self::range) (206) or
/// [`range_not_satisfiable`](Self::range_not_satisfiable) (416), with [`accept_ranges`](Self::accept_ranges). For `HEAD`, [`headers_only`](Self::headers_only)
/// sends the same headers without reading the content. A response with the file (200, 206, `HEAD`) always carries
/// `X-Content-Type-Options: nosniff` and the API's sandboxing `Content-Security-Policy`, whether or not the server's security headers are on.
pub struct StreamedDownload(Reply);

enum Reply {
    NotModified {
        etag: Option<String>,
        cache_control: Option<Cow<'static, str>>,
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
        // `resumable`: `content` là cả file, chọn phần gửi lúc dựng câu trả lời (khi đã biết `ETag`).
        resume: Option<(RangeRequest, u64)>,
        accept_ranges: bool,
        etag: Option<String>,
        cache_control: Option<Cow<'static, str>>,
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
            resume: None,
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
    /// the part, which is also the default there).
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

    /// Answers the client's `Range` (`range`) from `content`, which holds the **whole** file of `size` bytes: 200 with
    /// all of it, 206 with the part asked for (`Content-Range`), or 416 (code `range_not_satisfiable`) when the part is
    /// outside the file. Sets `Content-Length` and `Accept-Ranges` too. Set an [`etag`](Self::etag) as well: a client
    /// that resumes sends it back in `If-Range`, and gets the whole file when it changed meanwhile.
    ///
    /// `HEAD` gets the headers of the whole file; use [`headers_only`](Self::headers_only) there to not open the content. A
    /// text file sent compressed cannot be resumed: the client gets the whole file again.
    ///
    /// The bytes before the part are read from `content` and dropped. When the source can open at an offset, open the
    /// part and use [`range`](Self::range) instead.
    #[must_use]
    pub fn resumable(mut self, range: RangeRequest, size: u64) -> Self {
        if let Reply::File { resume, .. } = &mut self.0 {
            *resume = Some((range, size));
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
            return Self::range_not_satisfiable(outside(size), size);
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
    pub fn cache_control(mut self, value: impl Into<Cow<'static, str>>) -> Self {
        match &mut self.0 {
            Reply::File { cache_control: slot, .. }
            | Reply::NotModified { cache_control: slot, .. } => {
                *slot = Some(value.into());
            }
            Reply::Unsatisfiable { .. } => {}
        }
        self
    }
}

/// The 416 error of a part outside content of `size` bytes.
fn outside(size: u64) -> Error {
    Error::new(
        ErrorKind::RangeNotSatisfiable,
        "range_not_satisfiable",
        "The requested range is outside the content, which is {size} bytes long.",
    )
    .with_param("size", size)
}

impl Reply {
    // Chọn phần gửi của `resumable`: cả file, một đoạn cắt từ luồng của cả file, hay 416.
    fn settle(self) -> Reply {
        let Reply::File {
            content,
            content_type,
            file_name,
            disposition,
            length,
            range,
            resume,
            accept_ranges,
            etag,
            cache_control,
        } = self
        else {
            return self;
        };
        let (mut content, mut length, mut range, mut accept_ranges) =
            (content, length, range, accept_ranges);
        // `range` đặt tay nghĩa là `content` đã là một đoạn: không cắt lần nữa.
        if let (Some((request, size)), None) = (resume, range) {
            accept_ranges = true;
            match request.resolve(etag.as_deref(), size) {
                RequestedRange::Whole => length = Some(size),
                RequestedRange::Unsatisfiable => {
                    return Reply::Unsatisfiable { error: outside(size), size };
                }
                RequestedRange::Part { start, end } => {
                    content = content.map(|whole| stream::part(whole, start, end));
                    length = Some(end - start);
                    range = Some((start, end, size));
                }
            }
        }
        // Đoạn không khai độ dài: tính từ chính đoạn.
        let length = length.or(range.map(|(start, end, _)| end - start));
        Reply::File {
            content,
            content_type,
            file_name,
            disposition,
            length,
            range,
            resume: None,
            accept_ranges,
            etag,
            cache_control,
        }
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
        let (mut response, headers) = match self.0.settle() {
            Reply::NotModified { etag, cache_control } => {
                let mut headers = Vec::new();
                if let Some(etag) = etag {
                    headers.push((header::ETAG, value(&etag)));
                }
                if let Some(cache_control) = cache_control {
                    headers.push((header::CACHE_CONTROL, value(&cache_control)));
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
                resume: _,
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
                    headers.push((header::CACHE_CONTROL, value(&cache_control)));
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
    use futures_util::StreamExt as _;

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

        // Không khai độ dài: tính từ đoạn.
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "1");

        let response =
            StreamedDownload::headers_only("application/pdf", "a.pdf").length(10).into_response();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "10");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap_or_default();
        assert!(body.is_empty());
    }

    // `content` là cả file 10 byte, chia khúc 3 byte.
    fn whole() -> ByteStream {
        let chunks = ["abc", "def", "ghi", "j"].map(|text| Ok(bytes::Bytes::from(text)));
        futures_util::stream::iter(chunks).boxed()
    }

    async fn resumed(pairs: &[(&str, &str)]) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let range = RangeRequest::from_headers(&crate::http::Headers::from_pairs(
            pairs.iter().map(|(name, value)| (*name, *value)),
        ));
        // `etag` đặt sau `resumable` vẫn tính: phần gửi chỉ chọn lúc dựng câu trả lời.
        let response = StreamedDownload::new(whole(), "text/plain", "a.txt")
            .resumable(range, 10)
            .etag("\"v2\"")
            .cache_control(String::from("no-store"))
            .into_response();
        let (parts, body) = response.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap_or_default();
        (parts.status, parts.headers, body.to_vec())
    }

    #[tokio::test]
    async fn tai_tiep_cat_dung_doan_tu_luong_ca_file() {
        let (status, headers, body) = resumed(&[]).await;
        assert_eq!((status, body.as_slice()), (StatusCode::OK, b"abcdefghij".as_slice()));
        assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
        assert_eq!(headers[header::CONTENT_LENGTH], "10");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");

        // Đầu, giữa một khúc, vắt qua khúc, đúng biên khúc, tới hết.
        for (asked, sent, content) in [
            ("bytes=0-0", "bytes 0-0/10", "a"),
            ("bytes=1-1", "bytes 1-1/10", "b"),
            ("bytes=2-6", "bytes 2-6/10", "cdefg"),
            ("bytes=3-5", "bytes 3-5/10", "def"),
            ("bytes=7-", "bytes 7-9/10", "hij"),
            ("bytes=-1", "bytes 9-9/10", "j"),
        ] {
            let (status, headers, body) = resumed(&[("Range", asked)]).await;
            assert_eq!(status, StatusCode::PARTIAL_CONTENT, "{asked}");
            assert_eq!(headers[header::CONTENT_RANGE], sent, "{asked}");
            assert_eq!(headers[header::CONTENT_LENGTH], content.len().to_string().as_str());
            assert_eq!(body, content.as_bytes(), "{asked}");
        }

        // Đang giữ đúng bản này: tiếp. Bản khác: cả file mới.
        let same = resumed(&[("Range", "bytes=7-"), ("If-Range", "\"v2\"")]).await;
        assert_eq!((same.0, same.2.as_slice()), (StatusCode::PARTIAL_CONTENT, b"hij".as_slice()));
        let old = resumed(&[("Range", "bytes=7-"), ("If-Range", "\"v1\"")]).await;
        assert_eq!((old.0, old.2.len()), (StatusCode::OK, 10));

        let (status, headers, body) = resumed(&[("Range", "bytes=10-")]).await;
        assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(headers[header::CONTENT_RANGE], "bytes */10");
        let problem: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        assert_eq!(problem["code"], "range_not_satisfiable");
    }

    #[tokio::test]
    async fn luong_ngan_hon_doan_thi_dut_chu_khong_gui_thieu() {
        let range = RangeRequest::from_headers(&crate::http::Headers::from_pairs([(
            "Range",
            "bytes=8-11",
        )]));
        // Khai 12 byte mà luồng chỉ có 10.
        let response = StreamedDownload::new(whole(), "text/plain", "a.txt")
            .resumable(range, 12)
            .into_response();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert!(axum::body::to_bytes(response.into_body(), usize::MAX).await.is_err());
    }
}
