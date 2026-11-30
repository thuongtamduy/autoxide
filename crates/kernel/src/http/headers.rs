//! [`Headers`]: the headers of a request as plain text, for a connector that verifies a signed webhook. A kernel
//! type, so a module never names the HTTP library's header map.

/// The headers of a request: names compared case-insensitively, values as text. A value that is not visible
/// ASCII reads as absent (a signature header never is one); [`get`](Self::get) looks only at the first header of a
/// name, like the HTTP library does. Build one in a test with [`Headers::from_pairs`]. Its `Debug` output names
/// the headers but never shows their values, so logging it does not leak a token or a signature.
///
/// ```
/// use autoxide_kernel::http::Headers;
///
/// let headers = Headers::from_pairs([("Authorization", "Apikey secret")]);
/// assert_eq!(headers.get("authorization"), Some("Apikey secret"));
/// assert_eq!(headers.get("x-missing"), None);
/// ```
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Headers(Vec<(String, Option<String>)>);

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

    /// Whether there is a header named `name` (compared case-insensitively), even one whose value is not visible
    /// ASCII and so reads as absent through [`get`](Self::get): a handler can then reject an unreadable value
    /// instead of acting as if the header were missing.
    pub fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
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

    // Ngược lại của `from_map` (chỉ trong kernel): cầu nối cho bên gọi còn phải đi qua hàm cũ nhận header map
    // (`verify_payment_webhook`, D-20261129-webhook-headers). Giá trị không đọc được vẫn giữ chỗ bằng một byte không
    // phải ASCII, để `HeaderMap::get` thấy đúng header đầu tiên như trước; tên không hợp lệ bị bỏ (không đến từ request).
    pub(crate) fn to_map(&self) -> axum::http::HeaderMap {
        use axum::http::{HeaderName, HeaderValue};
        let mut map = axum::http::HeaderMap::new();
        for (name, value) in &self.0 {
            let Ok(name) = HeaderName::from_bytes(name.as_bytes()) else { continue };
            let value = match value {
                Some(text) => HeaderValue::from_str(text),
                None => HeaderValue::from_bytes(&[0xff]),
            };
            if let Ok(value) = value {
                map.append(name, value);
            }
        }
        map
    }
}

// Chỉ in tên header, không in giá trị: `Authorization`, chữ ký webhook, cookie… không được lọt vào log khi ai đó
// ghi `{headers:?}`.
impl std::fmt::Debug for Headers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Headers")
            .field(&self.0.iter().map(|(name, _)| name).collect::<Vec<_>>())
            .finish()
    }
}

// Handler nhận `headers: Headers` như mọi extractor của kernel (không lỗi: header nào cũng đọc được).
impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Headers {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(Headers::from_map(&parts.headers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn doi_nguoc_sang_header_map_giu_thu_tu_va_gia_tri_khong_doc_duoc() {
        let mut map = HeaderMap::new();
        map.append("x-sig", HeaderValue::from_bytes(&[0xe9]).unwrap());
        map.append("x-sig", HeaderValue::from_static("second"));
        map.insert("X-Key", HeaderValue::from_static("good"));
        let back = Headers::from_map(&map).to_map();
        assert_eq!(back.get("x-key").and_then(|v| v.to_str().ok()), Some("good"));
        assert!(
            back.get("x-sig").is_some_and(|v| v.to_str().is_err()),
            "header đầu vẫn là giá trị không đọc được"
        );
        assert_eq!(back.get_all("x-sig").iter().count(), 2);
    }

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
    fn debug_chi_in_ten_header() {
        let headers =
            Headers::from_pairs([("Authorization", "Bearer secret"), ("X-Signature", "abc")]);
        let printed = format!("{headers:?}");
        assert_eq!(printed, r#"Headers(["Authorization", "X-Signature"])"#);
    }

    #[test]
    fn contains_thay_ca_gia_tri_khong_doc_duoc() {
        let mut map = axum::http::HeaderMap::new();
        map.insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_bytes(b"text/plain; name=\xff").unwrap(),
        );
        let headers = Headers::from_map(&map);
        assert!(headers.contains("Content-Type"));
        assert_eq!(headers.get("content-type"), None);
        assert!(!headers.contains("x-missing"));
    }
}
