//! [`Reply`]: an answer whose shape another standard fixes (OAuth 2.1 / RFC 6749 token and error bodies, SCIM
//! 2.0), sent as written: the kernel does not turn its error statuses into Problem Details.

use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::StandardErrorBody;

/// A response with a status, an optional JSON body and headers, all chosen by the handler. Its body is never
/// rewritten into Problem Details, error statuses included: use it only for a protocol that defines its own body
/// (`{"error": …, "error_description": …}` of RFC 6749 §5.2); every other endpoint answers with the envelopes and
/// `Error`. A status outside `100..=999` or a header that is not valid answers `500`.
///
/// ```
/// use autoxide_kernel::unstable::http::Reply;
///
/// let reply = Reply::json(400, &serde_json::json!({"error": "invalid_grant"}))
///     .header("Cache-Control", "no-store");
/// # let _ = reply;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    status: u16,
    body: Option<Vec<u8>>,
    content_type: &'static str,
    headers: Vec<(String, String)>,
}

impl Reply {
    /// Status `status` with `body` as JSON (`Content-Type: application/json`).
    pub fn json(status: u16, body: &impl serde::Serialize) -> Self {
        // `serde_json::to_vec` chỉ hỏng khi kiểu tự báo lỗi lúc tuần tự hoá; khi đó trả 500 thay vì thân sai.
        match serde_json::to_vec(body) {
            Ok(bytes) => Reply {
                status,
                body: Some(bytes),
                content_type: "application/json",
                headers: Vec::new(),
            },
            Err(_) => Reply { status: 500, body: None, content_type: "", headers: Vec::new() },
        }
    }

    /// Status `status` without a body.
    pub fn empty(status: u16) -> Self {
        Reply { status, body: None, content_type: "", headers: Vec::new() }
    }

    /// The media type of the JSON body, e.g. `application/scim+json`, instead of `application/json`.
    #[must_use]
    pub fn content_type(mut self, content_type: &'static str) -> Self {
        if self.body.is_some() {
            self.content_type = content_type;
        }
        self
    }

    /// Adds header `name: value` (replaces an earlier one of the same name). Both come from the handler's own code
    /// (`Cache-Control`, `WWW-Authenticate` of the protocol), never from what a caller sent: a header built from
    /// input could split the response or set one the caller chose.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// The status.
    pub fn status(&self) -> u16 {
        self.status
    }
}

// Cài trait của axum cho kiểu kernel: chi tiết bên trong, ngoài hợp đồng (D-20261128-library-layer-plan mục 1).
impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        let Ok(status) = StatusCode::from_u16(self.status) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let mut headers = Vec::with_capacity(self.headers.len());
        for (name, value) in &self.headers {
            match (HeaderName::try_from(name.as_str()), HeaderValue::from_str(value)) {
                (Ok(name), Ok(value)) => headers.push((name, value)),
                _ => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
        let mut response = match self.body {
            Some(body) => {
                let mut response = (status, body).into_response();
                response
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, HeaderValue::from_static(self.content_type));
                response
            }
            None => status.into_response(),
        };
        for (name, value) in headers {
            response.headers_mut().insert(name, value);
        }
        // Thân theo chuẩn của giao thức: lớp chuẩn hoá lỗi của kernel giữ nguyên.
        response.extensions_mut().insert(StandardErrorBody);
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tra_dung_ma_than_header_va_giu_than_loi() {
        let response = Reply::json(400, &serde_json::json!({"error": "invalid_grant"}))
            .header("Cache-Control", "no-store")
            .into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(response.extensions().get::<StandardErrorBody>().is_some());

        let scim = Reply::json(201, &serde_json::json!({})).content_type("application/scim+json");
        assert_eq!(scim.into_response().headers()[header::CONTENT_TYPE], "application/scim+json");

        let empty = Reply::empty(200).into_response();
        assert_eq!(empty.status(), StatusCode::OK);
        assert!(empty.headers().get(header::CONTENT_TYPE).is_none());

        assert_eq!(Reply::empty(1000).into_response().status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bad = Reply::empty(200).header("X-Ok", "a\r\nb").into_response();
        assert_eq!(bad.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
