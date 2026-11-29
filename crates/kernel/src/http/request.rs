//! Raw parts of the request a handler may need beyond its typed inputs: the request [`Headers`] and the
//! [`RequestBody`] read as a stream (an upload sent as the raw body, not as JSON).

// Hai extractor bọc phần tương ứng của axum (D-20261128-library-layer-plan mục 1): module không khai `axum`. Thân
// request đọc dần (stream), không gom vào bộ nhớ — file tải lên có thể lớn hơn RAM của máy chủ.

use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use futures_util::{StreamExt as _, TryStreamExt as _};

use crate::storage::ByteStream;

/// The request headers, read-only: `headers: Headers` among the handler's arguments.
#[derive(Debug, Clone, Default)]
pub struct Headers(HeaderMap);

/// A header value that is not visible ASCII text (RFC 9110 field values a server reads as text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotText;

impl Headers {
    /// The first value of header `name` (any case): `None` when absent, `Some(Err(NotText))` when it is not
    /// text.
    pub fn get(&self, name: &str) -> Option<Result<&str, NotText>> {
        self.0.get(name).map(|value| value.to_str().map_err(|_| NotText))
    }

    /// Whether `If-None-Match` names `etag` (or `*`), comparing weakly as RFC 9110 says for `GET`: the
    /// client already has this version, answer `304`.
    pub fn if_none_match(&self, etag: &str) -> bool {
        crate::version::if_none_match(&self.0, etag)
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Headers {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Headers(parts.headers.clone()))
    }
}

/// Why reading the request body stopped before its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyFailure {
    /// The body is larger than the route's limit ([`BodyLimit`](super::BodyLimit) or the server's).
    TooLarge,
    /// The client stopped sending (connection closed, broken chunk).
    Interrupted,
}

/// The request body, read as a stream of bytes: the last argument of a handler that takes a raw upload. Turn
/// it into a [`ByteStream`] with [`into_stream`](Self::into_stream).
pub struct RequestBody(axum::body::Body);

impl std::fmt::Debug for RequestBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestBody").finish_non_exhaustive()
    }
}

impl RequestBody {
    /// The body as a stream; a read that fails becomes the error `failed` returns for the reason (a module's
    /// own `too_large` / `upload_interrupted` error, for example).
    pub fn into_stream(
        self,
        failed: impl Fn(BodyFailure) -> crate::error::Error + Send + Sync + 'static,
    ) -> ByteStream {
        self.0
            .into_data_stream()
            .map_err(move |error| {
                failed(if super::is_too_large(&error) {
                    BodyFailure::TooLarge
                } else {
                    BodyFailure::Interrupted
                })
            })
            .boxed()
    }
}

impl<S: Send + Sync> FromRequest<S> for RequestBody {
    type Rejection = std::convert::Infallible;

    async fn from_request(request: Request, _: &S) -> Result<Self, Self::Rejection> {
        Ok(RequestBody(request.into_body()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use axum::http::HeaderValue;

    #[test]
    fn doc_header_phan_biet_vang_va_khong_phai_chu() {
        let mut map = HeaderMap::new();
        map.insert("content-type", HeaderValue::from_static("image/png"));
        map.insert("x-raw", HeaderValue::from_bytes(&[0xFF, 0x41]).unwrap());
        map.insert("if-none-match", HeaderValue::from_static("W/\"abc\""));
        let headers = Headers(map);
        assert_eq!(headers.get("Content-Type"), Some(Ok("image/png")));
        assert_eq!(headers.get("x-raw"), Some(Err(NotText)));
        assert_eq!(headers.get("range"), None);
        assert!(headers.if_none_match("\"abc\""));
        assert!(!headers.if_none_match("\"other\""));
    }

    #[tokio::test]
    async fn than_request_doc_dan_va_bao_ly_do_khi_qua_lon() {
        use http_body_util::BodyExt as _;
        let body = RequestBody(axum::body::Body::from("hello"));
        let fail = |failure| match failure {
            BodyFailure::TooLarge => Error::bad_request("test.too_large", "Too large."),
            BodyFailure::Interrupted => Error::bad_request("test.interrupted", "Cut off."),
        };
        let chunks: Vec<_> = body.into_stream(fail).try_collect().await.unwrap();
        assert_eq!(chunks.concat(), b"hello");

        let limited = http_body_util::Limited::new(axum::body::Body::from("too long"), 3);
        let body = RequestBody(axum::body::Body::new(limited.map_err(axum::Error::new)));
        let error = body.into_stream(fail).try_collect::<Vec<_>>().await.unwrap_err();
        assert_eq!(error.code(), "test.too_large");
    }
}
