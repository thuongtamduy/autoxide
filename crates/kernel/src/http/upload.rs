//! [`Upload`]: the raw body of a request read as a stream (a file upload that must not sit in memory whole). A kernel
//! type, so a module never names the HTTP library's body. Sending a file back: [`super::StreamedDownload`].

use axum::extract::{FromRequest, Request};
use axum::http::request::Parts;
use futures_util::{StreamExt as _, TryStreamExt as _, stream};

use crate::error::Error;
use crate::stream::ByteStream;
use crate::tenancy::TenantContext;
use crate::tenancy::request::{admit_to, after_body};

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
///
/// The stream ends with an error when the tenant of the request was suspended, made read-only or deleted while the body
/// arrived: store nothing then, as after any other error of the stream. A handler that takes the tenant from a token
/// ([`TenantDirectory::resolve_link_token`](crate::tenancy::TenantDirectory::resolve_link_token)) names it with
/// [`for_tenant`](Self::for_tenant).
pub struct Upload {
    body: axum::body::Body,
    parts: Parts,
}

impl Upload {
    /// The upload is stored for `tenant`, which came from a token and not from the request: the stream checks that tenant
    /// after the last byte.
    #[must_use]
    pub fn for_tenant(mut self, tenant: &TenantContext) -> Self {
        admit_to(&mut self.parts.extensions, tenant);
        self
    }

    /// The body as a [`ByteStream`]; a read failure becomes `on_error(failure)`.
    pub fn into_stream(
        self,
        on_error: impl Fn(UploadFailure) -> Error + Send + Sync + 'static,
    ) -> ByteStream {
        let Upload { body, parts } = self;
        // Sau mảnh cuối: khách của request còn nhận ghi không. `filter_map`: còn thì không thêm mảnh nào.
        let after =
            stream::once(
                async move { after_body(&parts.method, &parts.extensions).await.map(|_| ()) },
            )
            .filter_map(async |still| still.err().map(Err));
        body.into_data_stream()
            .map_err(move |error| {
                if super::is_too_large(&error) {
                    on_error(UploadFailure::TooLarge)
                } else {
                    on_error(UploadFailure::Interrupted)
                }
            })
            .chain(after)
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
        let (parts, body) = request.into_parts();
        Ok(Upload { body, parts })
    }
}
