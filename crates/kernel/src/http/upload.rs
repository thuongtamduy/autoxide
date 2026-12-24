//! [`Upload`]: the raw body of a request read as a stream (a file upload that must not sit in memory whole). A kernel
//! type, so a module never names the HTTP library's body. Sending a file back: [`super::StreamedDownload`].

use axum::extract::{FromRequest, Request};
use futures_util::{StreamExt as _, TryStreamExt as _};

use crate::error::Error;
use crate::stream::ByteStream;

/// Why reading an [`Upload`] stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UploadFailure {
    /// The body went past the route's body limit (`Routes::body_limit`).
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
