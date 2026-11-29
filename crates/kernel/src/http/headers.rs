//! [`Headers`]: the headers of a request as plain text, for a connector that verifies a signed webhook. A kernel
//! type, so a module never names the HTTP library's header map.

/// The headers of a request: names compared case-insensitively, values as text (a value that is not visible
/// ASCII is left out, as a signature header never is). Build one in a test with [`Headers::from_pairs`].
///
/// ```
/// use autoxide_kernel::http::Headers;
///
/// let headers = Headers::from_pairs([("Authorization", "Apikey secret")]);
/// assert_eq!(headers.get("authorization"), Some("Apikey secret"));
/// assert_eq!(headers.get("x-missing"), None);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Headers(Vec<(String, String)>);

impl Headers {
    /// No header.
    pub fn new() -> Self {
        Headers::default()
    }

    /// Headers from `(name, value)` pairs, in order.
    pub fn from_pairs<N: Into<String>, V: Into<String>>(
        pairs: impl IntoIterator<Item = (N, V)>,
    ) -> Self {
        Headers(pairs.into_iter().map(|(name, value)| (name.into(), value.into())).collect())
    }

    /// Adds header `name: value` (an earlier header of the same name stays first for [`get`](Self::get)).
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.0.push((name.into(), value.into()));
    }

    /// The first value of header `name`, compared case-insensitively.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Every `(name, value)` pair, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value.as_str()))
    }

    // Từ header map của thư viện HTTP (chỉ trong kernel): giá trị không phải ASCII nhìn thấy được thì bỏ.
    pub(crate) fn from_map(map: &axum::http::HeaderMap) -> Self {
        Headers(
            map.iter()
                .filter_map(|(name, value)| {
                    value.to_str().ok().map(|value| (name.as_str().to_owned(), value.to_owned()))
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tra_khong_phan_biet_hoa_thuong_va_doi_tu_header_map() {
        let mut map = axum::http::HeaderMap::new();
        map.insert("X-Signature", axum::http::HeaderValue::from_static("abc"));
        map.append("x-signature", axum::http::HeaderValue::from_static("second"));
        map.insert(
            "x-bytes",
            axum::http::HeaderValue::from_bytes(b"\xff")
                .unwrap_or(axum::http::HeaderValue::from_static("ascii")),
        );
        let headers = Headers::from_map(&map);
        assert_eq!(headers.get("x-SIGNATURE"), Some("abc"));
        assert_eq!(headers.iter().filter(|(name, _)| *name == "x-signature").count(), 2);
        let mut built = Headers::new();
        built.insert("A", "1");
        built.insert("a", "2");
        assert_eq!(built.get("a"), Some("1"));
    }
}
