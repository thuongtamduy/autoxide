//! [`RawBody`]: the request body as raw bytes, for a handler that must see exactly what was sent — a signed
//! webhook whose signature covers the bytes, not their JSON reading. A kernel type, so a module never names the
//! HTTP library's byte buffer.

use axum::extract::{FromRequest, Request};

use crate::error::{Error, ErrorKind};
use crate::tenancy::request::after_body;

/// The whole request body as bytes, read up to the route's body limit (`Routes::body_limit`).
/// Take it as the **last** input of a handler (it consumes the body): `body: RawBody`, then `&body` or
/// [`as_bytes`](Self::as_bytes) where `&[u8]` is wanted. Over the limit: 413 `payload_too_large`; a body the
/// client stopped sending: 400 `bad_request` — both as the standard problem body.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RawBody(axum::body::Bytes);

impl RawBody {
    /// The bytes of the body.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    // Lấy bộ đệm ra, không chép (webhook nhận vào giữ nó trong `InboundRequest`).
    pub(crate) fn into_bytes(self) -> bytes::Bytes {
        self.0
    }

    /// A body made of `bytes` (tests, or a module that builds one to pass on).
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        RawBody(axum::body::Bytes::from(bytes.into()))
    }
}

impl std::ops::Deref for RawBody {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl AsRef<[u8]> for RawBody {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

// Chỉ in số byte, không in nội dung: thân webhook có thể mang dữ liệu thanh toán hay chữ ký.
impl std::fmt::Debug for RawBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RawBody({} bytes)", self.0.len())
    }
}

// Đọc cả thân (lớp giới hạn thân của kernel vẫn áp); lỗi đọc thành lỗi chung của kernel như `ValidJson`.
impl<S: Send + Sync> FromRequest<S> for RawBody {
    type Rejection = Error;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let (parts, body) = request.into_parts();
        let applied = parts.extensions.get::<super::body_limit::AppliedLimit>().copied();
        let request = Request::from_parts(parts.clone(), body);
        let bytes = axum::body::Bytes::from_request(request, state).await.map_err(|rejection| {
            if rejection.status().as_u16() == 413 {
                super::body_limit::too_large_while_reading(applied, rejection.body_text())
            } else {
                Error::new(ErrorKind::BadRequest, "bad_request", "{detail}")
                    .with_param("detail", rejection.body_text())
            }
        })?;
        // Khách có thể bị tạm khoá, đặt chỉ đọc hay xoá trong lúc chờ thân.
        Box::pin(after_body(&parts.method, &parts.extensions)).await?;
        Ok(RawBody(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::Limited;

    #[tokio::test]
    async fn doc_nguyen_than_va_bao_413_khi_qua_gioi_han() {
        let request = Request::new(Body::from("{\"a\": 1}"));
        let body = RawBody::from_request(request, &()).await.unwrap();
        assert_eq!(body.as_bytes(), b"{\"a\": 1}");
        assert_eq!(&*body, RawBody::from_bytes(b"{\"a\": 1}".to_vec()).as_bytes());
        assert_eq!(format!("{body:?}"), "RawBody(8 bytes)");

        let request = Request::new(Body::new(Limited::new(Body::from("0123456789"), 4)));
        let error = RawBody::from_request(request, &()).await.unwrap_err();
        assert_eq!(error.code(), "payload_too_large");

        // Lớp giới hạn thân ghi con số: lỗi điền `{limit}` (bản dịch dùng nó).
        let mut request = Request::new(Body::new(Limited::new(Body::from("0123456789"), 4)));
        request.extensions_mut().insert(super::super::body_limit::AppliedLimit(4));
        let error = RawBody::from_request(request, &()).await.unwrap_err();
        assert_eq!(error.code(), "payload_too_large");
        assert!(error.to_string().contains('4'), "{error}");
    }
}
