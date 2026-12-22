//! Responses besides the envelopes of [`response`](crate::response): [`NoContent`], [`Redirect`], [`Download`],
//! [`PublicCache`] and the [`NoStore`] wrapper. A file sent as a stream is [`StreamedDownload`](super::upload::StreamedDownload).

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

/// `302 Found` to `location` (`Location` header): send a browser on, e.g. from an OAuth authorization endpoint to a
/// consent page or back to the client. The handler builds `location` itself, only from an address it has checked (a
/// registered redirect URI, its own page): `Redirect` does not refuse `javascript:` or `//other.host`, so a location
/// taken from the request would be an open redirect. A value that is not a valid header (a line break) answers `500`
/// instead of sending it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    location: String,
}

impl Redirect {
    /// `302 Found` to `location`.
    pub fn found(location: impl Into<String>) -> Self {
        Redirect { location: location.into() }
    }

    /// Where it sends the client.
    pub fn location(&self) -> &str {
        &self.location
    }
}

impl IntoResponse for Redirect {
    fn into_response(self) -> Response {
        match HeaderValue::from_str(&self.location) {
            Ok(location) => {
                let mut response = StatusCode::FOUND.into_response();
                response.headers_mut().insert(header::LOCATION, location);
                response
            }
            Err(_) => {
                crate::error::Error::internal("redirect location is not a valid header value")
                    .into_response()
            }
        }
    }
}

/// `202 Accepted` with no body: the server took the request on and finishes it later, and there is nothing to
/// describe yet (a test mail handed to the mail queue, for example). With something to report, use
/// [`Accepted`](crate::response::Accepted).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Queued;

impl IntoResponse for Queued {
    fn into_response(self) -> Response {
        StatusCode::ACCEPTED.into_response()
    }
}

/// The response `body`, marked `Idempotent-Replayed: true` when `replayed`: for an endpoint that makes a write safe
/// to retry itself (a public endpoint the kernel's idempotency layer does not cover, a sale keyed by its own
/// `reference`), so its caller sees a retry exactly as the kernel marks one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Replayed<T> {
    /// The answer.
    pub body: T,
    /// The earlier result of the same request was found (a retry), not created now.
    pub replayed: bool,
}

impl<T> Replayed<T> {
    /// `body`, marked when `replayed`.
    pub fn new(body: T, replayed: bool) -> Self {
        Replayed { body, replayed }
    }
}

impl<T: IntoResponse> IntoResponse for Replayed<T> {
    fn into_response(self) -> Response {
        let mut response = self.body.into_response();
        if self.replayed {
            response
                .headers_mut()
                .insert(super::idempotency::IDEMPOTENT_REPLAYED, HeaderValue::from_static("true"));
        }
        response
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
    /// `attachment` (saved; the default) or `inline` (shown in the browser, see [`inline`](Self::inline)).
    pub disposition: Disposition,
    // Tự gắn CSP `sandbox` (hàm `sandboxed`), không dựa vào lớp header bảo mật chung mà người vận hành tắt được.
    sandboxed: bool,
}

impl Download {
    /// A file named `file_name` of type `content_type`.
    pub fn new(
        bytes: Vec<u8>,
        content_type: impl Into<String>,
        file_name: impl Into<String>,
    ) -> Self {
        Download {
            bytes,
            content_type: content_type.into(),
            file_name: file_name.into(),
            disposition: Disposition::Attachment,
            sandboxed: false,
        }
    }

    /// Also sends the API's `Content-Security-Policy` (`unstable::http::API_CSP`, with `sandbox`) whether or not
    /// the server's security headers are on: for HTML holding text the tenant wrote (a print template), so a browser
    /// opening it runs no script.
    #[must_use]
    pub fn sandboxed(mut self) -> Self {
        self.sandboxed = true;
        self
    }

    /// Shown in the browser (`Content-Disposition: inline`) instead of saved: a document the browser shows safely,
    /// such as a PDF to print.
    #[must_use]
    pub fn inline(mut self) -> Self {
        self.disposition = Disposition::Inline;
        self
    }
}

impl IntoResponse for Download {
    fn into_response(self) -> Response {
        let content_type = HeaderValue::from_str(&self.content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream"));
        let disposition = content_disposition(self.disposition, &self.file_name);
        let mut response = (StatusCode::OK, self.bytes).into_response();
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, content_type);
        if let Ok(value) = HeaderValue::from_str(&disposition) {
            headers.insert(header::CONTENT_DISPOSITION, value);
        }
        if self.sandboxed {
            headers
                .insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(super::API_CSP));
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
/// kept that long. Content that can change at any time uses [`PublicCache::revalidate`] instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicCache<T> {
    body: T,
    etag: Option<String>,
    // `None`: `public, no-cache` (hàm `revalidate`) — lớp cache của kernel đổi thành chính sách CDN đã cấu hình.
    max_age: Option<u32>,
    // `Some`: nội dung chắc chắn đổi sau ngần này giây (hàm `revalidate_for`).
    fresh_for: Option<u32>,
}

impl<T> PublicCache<T> {
    /// `body`, cacheable for `max_age` seconds.
    pub fn new(body: T, max_age: u32) -> Self {
        PublicCache { body, etag: None, max_age: Some(max_age), fresh_for: None }
    }

    /// `body` for a public read whose content can change at any time: `Cache-Control: public, no-cache`. For an
    /// anonymous request the kernel's cache layer turns it into its configured public policy
    /// (`AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS` for a CDN, browsers always revalidate) and adds
    /// `Vary: Accept-Language, Accept-Encoding`; give an `ETag` with [`with_etag`](Self::with_etag) so a client
    /// that has the same body gets `304`.
    pub fn revalidate(body: T) -> Self {
        PublicCache { body, etag: None, max_age: None, fresh_for: None }
    }

    /// Like [`revalidate`](Self::revalidate), for content that is known to change in `seconds` seconds (a banner
    /// with a start or end time, a promotion with an expiry). A shared cache keeps the answer for
    /// `min(AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS, seconds)`, and `stale-while-revalidate` never extends it past
    /// `seconds`; browsers still revalidate. `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS=0` keeps the cache off. `Vary`,
    /// `ETag` and `304` work as for `revalidate`.
    pub fn revalidate_for(body: T, seconds: u32) -> Self {
        PublicCache { body, etag: None, max_age: None, fresh_for: Some(seconds) }
    }

    /// With the `ETag` header `etag` (a quoted string such as `"abc123"`); `None` sends none. A value that is not
    /// a valid header is left out.
    #[must_use]
    pub fn with_etag(mut self, etag: Option<String>) -> Self {
        self.etag = etag;
        self
    }
}

// Cài trait của axum cho kiểu kernel: chi tiết bên trong, ngoài hợp đồng.
impl<T: IntoResponse> IntoResponse for PublicCache<T> {
    fn into_response(self) -> Response {
        let mut response = self.body.into_response();
        if let Some(seconds) = self.fresh_for {
            response.extensions_mut().insert(super::cache::FreshFor(seconds));
        }
        let headers = response.headers_mut();
        if let Some(value) = self.etag.and_then(|etag| HeaderValue::from_str(&etag).ok()) {
            headers.insert(header::ETAG, value);
        }
        let cache_control = match self.max_age {
            Some(seconds) => format!("public, max-age={seconds}"),
            None => "public, no-cache".to_owned(),
        };
        if let Ok(value) = HeaderValue::from_str(&cache_control) {
            headers.insert(header::CACHE_CONTROL, value);
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chuyen_huong_302_va_location_hong_thanh_500() {
        let response = Redirect::found("https://example.com/consent?t=1").into_response();
        assert_eq!(response.status(), StatusCode::FOUND);
        assert_eq!(response.headers()[header::LOCATION], "https://example.com/consent?t=1");
        let response = Redirect::found("https://example.com/\r\nSet-Cookie: x").into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(response.headers().get(header::LOCATION).is_none());
    }

    #[test]
    fn tra_204_va_tep_tai_ve() {
        assert_eq!(NoContent.into_response().status(), StatusCode::NO_CONTENT);
        assert_eq!(Queued.into_response().status(), StatusCode::ACCEPTED);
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
        let response = PublicCache::revalidate(NoContent)
            .with_etag(Some("\"abc\"".to_owned()))
            .into_response();
        assert_eq!(response.headers()[header::ETAG], "\"abc\"");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "public, no-cache");
    }
}

#[cfg(test)]
mod replayed_tests {
    use super::*;
    use crate::response::Data;

    #[test]
    fn phat_lai_moi_gan_header() {
        let first = Replayed::new(Data { data: 1 }, false).into_response();
        assert!(first.headers().get("idempotent-replayed").is_none());
        let again = Replayed::new(Data { data: 1 }, true).into_response();
        assert_eq!(again.status(), StatusCode::OK);
        assert_eq!(again.headers().get("idempotent-replayed").unwrap(), "true");
        let empty = Replayed::new(NoContent, true).into_response();
        assert_eq!(empty.status(), StatusCode::NO_CONTENT);
        assert_eq!(empty.headers().get("idempotent-replayed").unwrap(), "true");
    }

    #[test]
    fn tai_ve_inline_de_xem_trong_trinh_duyet() {
        let shown =
            Download::new(b"%PDF".to_vec(), "application/pdf", "HD-1.pdf").inline().into_response();
        let disposition = shown.headers().get("content-disposition").unwrap().to_str().unwrap();
        assert!(disposition.starts_with("inline; filename=\"HD-1.pdf\""), "{disposition}");
        assert_eq!(shown.headers().get("content-type").unwrap(), "application/pdf");
        assert!(shown.headers().get("content-security-policy").is_none());
    }

    #[test]
    fn tai_ve_sandboxed_tu_gan_csp() {
        let page = Download::new(b"<p>x</p>".to_vec(), "text/html; charset=utf-8", "HD-1.html")
            .inline()
            .sandboxed()
            .into_response();
        assert_eq!(page.headers().get("content-security-policy").unwrap(), super::super::API_CSP);
    }
}
