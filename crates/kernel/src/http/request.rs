//! The raw [`RequestBody`] read as a stream, for a handler that takes an upload sent as the raw body (not as
//! JSON). The request headers are [`Headers`](super::Headers).

// Extractor bọc phần tương ứng của axum (D-20261128-library-layer-plan mục 1): module không khai `axum`. Thân
// request đọc dần (stream), không gom vào bộ nhớ — file tải lên có thể lớn hơn RAM của máy chủ.

use axum::extract::{FromRequest, Request};
use futures_util::{StreamExt as _, TryStreamExt as _};

use crate::storage::ByteStream;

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
