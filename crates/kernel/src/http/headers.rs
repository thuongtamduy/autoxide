//! [`Headers`]: the headers of a request as plain text — a handler argument (`headers: Headers`), and what a
//! connector that verifies a signed webhook reads. A kernel type, so a module never names the HTTP library's header
//! map.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

/// The headers of a request: names compared case-insensitively, values as text. A value that is not visible
/// ASCII reads as absent (a signature header never is one); [`get`](Self::get) looks only at the first header of a
/// name, like the HTTP library does. Build one in a test with [`Headers::from_pairs`].
///
/// ```
/// use autoxide_kernel::http::Headers;
///
/// let headers = Headers::from_pairs([("Authorization", "Apikey secret")]);
/// assert_eq!(headers.get("authorization"), Some("Apikey secret"));
/// assert_eq!(headers.get("x-missing"), None);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Headers(Vec<(String, Option<String>)>);

/// A header value that is not visible ASCII text (RFC 9110 field values a server reads as text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotText;

impl Headers {
    /// No header.
    pub fn new() -> Self {
        Headers::default()
    }

    /// Headers from `(name, value)` pairs, in order.
    pub fn from_pairs<N: Into<String>, V: Into<String>>(
        pairs: impl IntoIterator<Item = (N, V)>,
    ) -> Self {
        Headers(pairs.into_iter().map(|(name, value)| (name.into(), Some(value.into()))).collect())
    }

    /// Adds header `name: value` (an earlier header of the same name stays first for [`get`](Self::get)).
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.0.push((name.into(), Some(value.into())));
    }

    /// The value of the first header named `name` (compared case-insensitively); `None` when there is none or its
    /// value is not visible ASCII.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .and_then(|(_, value)| value.as_deref())
    }

    /// Like [`get`](Self::get), but tells an absent header (`None`) from one whose value is not text
    /// (`Some(Err(NotText))`): for a header the client must send well-formed, such as `Content-Type`.
    pub fn value(&self, name: &str) -> Option<Result<&str, NotText>> {
        self.0
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_deref().ok_or(NotText))
    }

    /// Whether `If-None-Match` names `etag` (or `*`), comparing weakly as RFC 9110 says for `GET`: the client
    /// already has this version, answer `304`. Same comparison as
    /// [`version::if_none_match`](crate::version::if_none_match).
    pub fn if_none_match(&self, etag: &str) -> bool {
        let values = self
            .0
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("if-none-match"))
            .filter_map(|(_, value)| value.as_deref());
        crate::version::if_none_match_values(values, etag)
    }

    /// Every `(name, value)` pair whose value is text, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().filter_map(|(name, value)| Some((name.as_str(), value.as_deref()?)))
    }

    // Từ header map của thư viện HTTP (chỉ trong kernel). Giá trị không phải ASCII nhìn thấy được vẫn giữ chỗ (đọc ra
    // là "không có"), để `get` thấy đúng header đầu tiên như `HeaderMap::get`, không nhảy sang bản trùng phía sau.
    pub(crate) fn from_map(map: &axum::http::HeaderMap) -> Self {
        Headers(
            map.iter()
                .map(|(name, value)| {
                    (name.as_str().to_owned(), value.to_str().ok().map(str::to_owned))
                })
                .collect(),
        )
    }
}

// Bọc extractor của axum (D-20261128-library-layer-plan mục 1): module nhận `headers: Headers` mà không khai `axum`.
impl<S: Send + Sync> FromRequestParts<S> for Headers {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Headers::from_map(&parts.headers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn tra_khong_phan_biet_hoa_thuong_va_doi_tu_header_map() {
        let mut map = HeaderMap::new();
        map.insert("X-Signature", HeaderValue::from_static("abc"));
        map.append("x-signature", HeaderValue::from_static("second"));
        let headers = Headers::from_map(&map);
        assert_eq!(
            headers.get("x-SIGNATURE"),
            map.get("x-signature").and_then(|v| v.to_str().ok())
        );
        assert_eq!(headers.get("x-SIGNATURE"), Some("abc"));
        assert_eq!(headers.iter().filter(|(name, _)| *name == "x-signature").count(), 2);
        let mut built = Headers::new();
        built.insert("A", "1");
        built.insert("a", "2");
        assert_eq!(built.get("a"), Some("1"));
    }

    // Header đầu không phải ASCII rồi một bản trùng hợp lệ: như `HeaderMap::get` — đọc ra "không có", không lấy bản sau.
    #[test]
    fn gia_tri_dau_khong_ascii_doc_ra_khong_co() {
        let mut map = HeaderMap::new();
        map.insert("x-signature", HeaderValue::from_bytes(b"\xff").unwrap());
        map.append("x-signature", HeaderValue::from_static("sha256=valid"));
        let headers = Headers::from_map(&map);
        assert_eq!(map.get("x-signature").and_then(|v| v.to_str().ok()), None);
        assert_eq!(headers.get("x-signature"), None);
        assert_eq!(headers.iter().count(), 1);
    }

    #[test]
    fn value_phan_biet_vang_va_khong_phai_chu_va_so_if_none_match() {
        let mut map = HeaderMap::new();
        map.insert("content-type", HeaderValue::from_static("image/png"));
        map.insert("x-raw", HeaderValue::from_bytes(&[0xFF, 0x41]).unwrap());
        map.insert("if-none-match", HeaderValue::from_static("W/\"abc\""));
        let headers = Headers::from_map(&map);
        assert_eq!(headers.value("Content-Type"), Some(Ok("image/png")));
        assert_eq!(headers.value("x-raw"), Some(Err(NotText)));
        assert_eq!(headers.value("range"), None);
        assert!(headers.if_none_match("\"abc\""));
        assert!(!headers.if_none_match("\"other\""));
        assert_eq!(
            headers.if_none_match("\"abc\""),
            crate::version::if_none_match(&map, "\"abc\"")
        );
    }
}
