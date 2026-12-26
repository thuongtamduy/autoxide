//! Preventing overwrites when two people edit the same record (optimistic concurrency), using standard HTTP
//! (RFC 9110): `ETag` when reading, `If-Match` when editing.
//!
//! The version of a record is its `updated_at` column (truncated to microseconds so both databases store
//! the same value). The `ETag` is that microsecond number in double quotes.
//!
//! - Read / edit handlers return [`Tagged`] instead of `Data`: the body is like `Data`, with an `ETag`.
//! - An edit handler takes [`IfMatch`] and passes [`IfMatch::expected`] to the service. The service edits with
//!   one statement `UPDATE … WHERE updated_at = <expected version>`: 0 rows means the record was just edited by
//!   someone else → [`changed`] (412). The check is inside the `UPDATE` itself, so two concurrent requests
//!   cannot overwrite each other, on both databases.
//! - A command that creates the record the first time and replaces it afterwards takes
//!   [`Precondition`](crate::precondition::Precondition) instead: the caller who saw no record, so no `ETag`, sends
//!   `If-None-Match: *`.
//! - Where there is no header to carry the version (the `version` field of an answer, the `version` parameter of an MCP
//!   tool): [`text`] writes it, [`expected`] reads it like `If-Match`, [`require`] checks a locked row against it.
//! - Without `If-Match`, the edit works as before (overwrites), so old clients keep working, except endpoints
//!   that call [`IfMatch::required`]: omitting it is 428 `precondition_required` (RFC 6585).
//! - A compressed body is another representation (RFC 9110 §8.8.3): the HTTP layer appends `-gzip` / `-br` to its
//!   `ETag`; `If-Match` and `If-None-Match` read such an `ETag` as the same version. `If-Match` takes a list.
//! - Reading: the client sends the `ETag` back in `If-None-Match`; if it still matches, the kernel's HTTP layer
//!   returns `304 Not Modified` with no body (see `if_none_match`); every `GET` with an `ETag` qualifies,
//!   with nothing more to write.

use crate::time::Timestamp;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::error::{Error, ErrorKind};
use crate::response::Data;

pub use super::tool_version::{expected, require, text};

/// The `ETag` value of version `version`: `"<Unix microsecond number>"`.
pub fn etag(version: Timestamp) -> String {
    format!("\"{}\"", version.as_unix_micros())
}

/// A `{"data": …}` result with the record's `ETag` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tagged<T> {
    pub version: Timestamp,
    pub data: T,
}

impl<T: Serialize> IntoResponse for Tagged<T> {
    fn into_response(self) -> Response {
        let mut response = Data { data: self.data }.into_response();
        if let Ok(value) = HeaderValue::from_str(&etag(self.version)) {
            response.headers_mut().insert(header::ETAG, value);
        }
        response
    }
}

/// A `{"data": …}` result with an `ETag` header when the record has a version (`None`: no stored row yet, so
/// nothing to send in `If-Match` but `*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaybeTagged<T> {
    pub version: Option<Timestamp>,
    pub data: T,
}

impl<T: Serialize> IntoResponse for MaybeTagged<T> {
    fn into_response(self) -> Response {
        match self.version {
            Some(version) => Tagged { version, data: self.data }.into_response(),
            None => Data { data: self.data }.into_response(),
        }
    }
}

/// A result (usually [`Tagged`]) whose body the service may have masked for this reader (personal data without
/// `<module>.read_personal`). A masked body is another representation of the same version (RFC 9110 §8.8.3): when
/// `masked` is `true` its `ETag` gets the suffix `-masked` (`"123"` → `"123-masked"`), so `If-None-Match` never answers
/// `304` across the masked and the full body — a client that gains or loses the permission gets the right body, and a
/// cache never hands one reader's representation to the other. `If-Match` reads `"123-masked"` as version `123`, so a
/// masked reader still edits with the `ETag` they read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Masked<R> {
    /// The body was masked for this reader.
    pub masked: bool,
    /// The answer itself (usually `Tagged`).
    pub response: R,
}

impl<R> Masked<R> {
    /// `response`, whose body is masked for this reader when `masked` is `true`.
    pub fn new(masked: bool, response: R) -> Self {
        Masked { masked, response }
    }
}

impl<R: IntoResponse> IntoResponse for Masked<R> {
    fn into_response(self) -> Response {
        let mut response = self.response.into_response();
        if !self.masked {
            return response;
        }
        let tagged = response
            .headers()
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .and_then(|etag| etag.strip_prefix('"')?.strip_suffix('"').map(str::to_owned));
        if let Some(inner) = tagged
            && let Ok(value) = HeaderValue::from_str(&format!("\"{inner}{MASKED_SUFFIX}\""))
        {
            response.headers_mut().insert(header::ETAG, value);
        }
        response
    }
}

/// The suffix [`Masked`] appends to the `ETag` of a masked body.
const MASKED_SUFFIX: &str = "-masked";

/// The `If-Match` header of the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IfMatch {
    /// The header was not sent.
    Missing,
    /// `*` was sent: edit without a version check.
    Any,
    /// Edit only if the record is still at exactly this version.
    Version(Timestamp),
    /// A value that is not an `ETag` this server issued (malformed, or only weak `ETag`s `W/…`): never matches.
    Never,
}

impl IfMatch {
    /// The version the service must match (`None`: no check); a 412 error if it cannot match.
    pub fn expected(self) -> Result<Option<Timestamp>, Error> {
        match self {
            IfMatch::Missing | IfMatch::Any => Ok(None),
            IfMatch::Version(version) => Ok(Some(version)),
            IfMatch::Never => Err(changed()),
        }
    }

    /// Like [`expected`](Self::expected), but the header is required: missing gives 428.
    /// `*` is still accepted; the caller states explicitly that they want to overwrite.
    pub fn required(self) -> Result<Option<Timestamp>, Error> {
        match self {
            IfMatch::Missing => Err(Error::new(
                ErrorKind::PreconditionRequired,
                "precondition_required",
                "Send the `ETag` you read in an `If-Match` header, so that the change is not \
                 made over someone else's (`If-Match: *` to change it whatever its version).",
            )),
            other => other.expected(),
        }
    }

    /// The `If-Match` of a request with `headers`.
    pub(crate) fn of(headers: &axum::http::HeaderMap) -> IfMatch {
        // Nhiều dòng `If-Match` là một danh sách (RFC 9110 §5.3): nối lại bằng dấu phẩy. Byte không phải ASCII in được:
        // không ETag nào có, coi như không khớp gì.
        let lines: Vec<&str> = headers
            .get_all(header::IF_MATCH)
            .iter()
            .map(|line| line.to_str().unwrap_or("?"))
            .collect();
        if lines.is_empty() {
            return IfMatch::Missing;
        }
        IfMatch::parse(Some(&lines.join(",")))
    }

    /// Reads an `ETag` value (or `*`) received through a channel other than a header (e.g. the `version`
    /// parameter of an MCP tool), exactly like the `If-Match` header.
    ///
    /// The value may be sent with its quotes, exactly as read (`"\"1795\""`), or without (`"1795"`): an agent
    /// that strips the quotes of a JSON string still names the same version. The `updated_at` of the record as JSON
    /// shows it (RFC 3339) names the same version too: a tool's answer has no `ETag` header.
    pub fn from_value(value: &str) -> IfMatch {
        let value = value.trim();
        if let Ok(updated_at) = value.parse::<Timestamp>() {
            return IfMatch::Version(updated_at);
        }
        let bare = !value.is_empty()
            && value != "*"
            && !value.starts_with(['"', 'W'])
            && !value.contains(['"', ',']);
        if bare {
            return IfMatch::parse(Some(&format!("\"{value}\"")));
        }
        IfMatch::parse(Some(value))
    }

    /// Reads `If-Match`: `*` alone, or a list of `ETag`s (RFC 9110 §13.1.1). The comparison is strong: a weak `ETag`
    /// (`W/…`) never matches. The encoding suffix the compression layer adds (`"…-gzip"`, `"…-br"`) names the same
    /// version. A list naming several versions is checked against the newest of them: the record has one version,
    /// so this matches whenever that version is the newest listed, and otherwise answers 412 - never a change over
    /// a version the client did not list.
    pub(crate) fn parse(value: Option<&str>) -> IfMatch {
        let Some(value) = value.map(str::trim) else {
            return IfMatch::Missing;
        };
        if value == "*" {
            return IfMatch::Any;
        }
        let mut newest: Option<Timestamp> = None;
        for tag in list(value) {
            // `*` chỉ hợp lệ khi đứng một mình (RFC 9110 §13.1.1): lẫn trong danh sách thì không khớp gì.
            if tag == "*" {
                return IfMatch::Never;
            }
            let version = strip_encoding(tag)
                .strip_prefix('"')
                .and_then(|rest| rest.strip_suffix('"'))
                // Bản bị che (`Masked`) là cùng phiên bản: sửa bằng ETag đã đọc vẫn được.
                .map(|micros| micros.strip_suffix(MASKED_SUFFIX).unwrap_or(micros))
                .and_then(|micros| micros.parse::<i64>().ok())
                .and_then(Timestamp::from_unix_micros);
            if let Some(version) = version {
                newest = Some(newest.map_or(version, |known| known.max(version)));
            }
        }
        newest.map_or(IfMatch::Never, IfMatch::Version)
    }
}

/// The members of an `ETag` list header (`"a", W/"b"`). An `ETag` cannot contain a comma or a space (RFC 9110
/// §8.8.3), so splitting on commas is exact.
fn list(value: &str) -> impl Iterator<Item = &str> {
    value.split(',').map(str::trim).filter(|tag| !tag.is_empty())
}

/// The suffixes the compression layer appends to a strong `ETag` (RFC 9110 §8.8.3: a strong `ETag` differs
/// between representations, and a compressed body is another representation).
const ENCODING_SUFFIXES: [&str; 2] = ["-gzip", "-br"];

/// `ETag` `etag` (a strong one, quotes included) of the body compressed with `encoding` (`gzip`, `br`):
/// `"123"` → `"123-gzip"`. `None` for a weak `ETag`, an unknown encoding or an `ETag` that already has a suffix.
pub(crate) fn encoded_etag(etag: &str, encoding: &str) -> Option<String> {
    let suffix =
        ENCODING_SUFFIXES.iter().find(|suffix| suffix[1..].eq_ignore_ascii_case(encoding))?;
    let inner = etag.strip_prefix('"')?.strip_suffix('"')?;
    if ENCODING_SUFFIXES.iter().any(|known| inner.ends_with(known)) {
        return None;
    }
    Some(format!("\"{inner}{suffix}\""))
}

/// `"123-gzip"` → `"123"`: the version an `ETag` of a compressed body names. Other values are returned as they are.
fn strip_encoding(etag: &str) -> std::borrow::Cow<'_, str> {
    let Some(inner) = etag.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) else {
        return etag.into();
    };
    match ENCODING_SUFFIXES.iter().find_map(|suffix| inner.strip_suffix(suffix)) {
        Some(base) => format!("\"{base}\"").into(),
        None => etag.into(),
    }
}

// Extractor của axum: handler khai `if_match: IfMatch` là nhận được header đã đọc.
impl<S: Send + Sync> FromRequestParts<S> for IfMatch {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Error> {
        // `If-None-Match: *` ở lệnh ghi nghĩa là "chỉ khi chưa có bản ghi". Handler nhận `IfMatch` là sửa bản ghi đã có, nên
        // điều kiện đó coi như không đúng (RFC 9110 §13.1.2): 412, không lặng lẽ bỏ qua rồi ghi đè. Lệnh tạo lần đầu hay
        // thay thì nhận `Precondition`.
        let absent = parts.headers.get_all(header::IF_NONE_MATCH).iter();
        if !parts.method.is_safe()
            && absent.into_iter().any(|line| line.as_bytes().trim_ascii() == b"*")
        {
            return Ok(IfMatch::Never);
        }
        Ok(IfMatch::of(&parts.headers))
    }
}

/// Whether the request's `If-None-Match` header matches `etag` (a full `ETag` value, double quotes included):
/// the "weak" comparison of RFC 9110 (ignores the `W/` prefix), accepting a list of several values and `*`.
/// The `ETag` of a compressed body (`"…-gzip"`, `"…-br"`) matches its uncompressed version too: both are the same
/// content. A match means the client already has exactly this version: return 304.
pub(crate) fn if_none_match(headers: &axum::http::HeaderMap, etag: &str) -> bool {
    // Đường nóng (lớp 304 chạy trên mọi GET): đọc thẳng header map, không chép sang `Headers`.
    matches_any(
        headers.get_all(header::IF_NONE_MATCH).iter().filter_map(|value| value.to_str().ok()),
        etag,
    )
}

/// `if_none_match` on the kernel's [`Headers`](crate::http::Headers) (a handler takes `headers: Headers`): whether
/// `If-None-Match` matches `etag`, every `If-None-Match` header counted. A match means the client already has this
/// version: answer 304 (`StreamedDownload::not_modified`).
pub fn none_match(headers: &crate::http::Headers, etag: &str) -> bool {
    let values = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case(header::IF_NONE_MATCH.as_str()))
        .map(|(_, value)| value);
    matches_any(values, etag)
}

// Một trong các giá trị `If-None-Match` khớp `etag` (so "yếu", bỏ `W/` và đuôi nén, nhận `*`).
fn matches_any<'a>(mut values: impl Iterator<Item = &'a str>, etag: &str) -> bool {
    let wanted = strip_encoding(etag.trim_start_matches("W/")).into_owned();
    values.any(|value| {
        list(value).any(|candidate| {
            candidate == "*" || strip_encoding(candidate.trim_start_matches("W/")) == wanted
        })
    })
}

/// 412 error: the record was edited since the caller read it.
pub fn changed() -> Error {
    Error::new(
        ErrorKind::PreconditionFailed,
        "precondition_failed",
        "The record changed since you read it (its `ETag` is different). Get it again, reapply \
         your change, and send the new `ETag` in `If-Match`.",
    )
}

/// A 412 error like [`changed`], with the current record `current` (in the form it is read) and its version
/// `version`: an offline app merges its own changes into the server version itself and resends
/// with the new `ETag`, without re-reading. If `current` cannot be turned into JSON, it still returns 412,
/// without the record.
pub fn changed_with<T: Serialize>(current: &T, version: Timestamp) -> Error {
    match serde_json::to_value(current) {
        Ok(record) => changed().with_current(record, version),
        Err(_) => changed(),
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn version_nhan_ca_co_va_khong_co_dau_ngoac() {
        let version = Timestamp::now();
        let quoted = etag(version);
        let bare = quoted.trim_matches('"');
        assert_eq!(IfMatch::from_value(&quoted).expected().unwrap(), Some(version));
        assert_eq!(IfMatch::from_value(bare).expected().unwrap(), Some(version));
        assert_eq!(IfMatch::from_value("*").expected().unwrap(), None);
        assert!(IfMatch::from_value("12abc").expected().is_err());
    }

    #[test]
    fn co_phien_ban_moi_kem_etag() {
        let version = Timestamp::now();
        let tagged = MaybeTagged { version: Some(version), data: 1 }.into_response();
        assert_eq!(tagged.headers()[header::ETAG], etag(version).as_str());
        let plain = MaybeTagged { version: None, data: 1 }.into_response();
        assert!(plain.headers().get(header::ETAG).is_none());
    }

    #[test]
    fn etag_doc_lai_dung_phien_ban() {
        let version = Timestamp::now();
        assert_eq!(IfMatch::parse(Some(&etag(version))), IfMatch::Version(version));
        assert_eq!(IfMatch::parse(None), IfMatch::Missing);
        assert_eq!(IfMatch::Missing.expected().unwrap(), None);
        let required = IfMatch::Missing.required().unwrap_err();
        assert_eq!(
            (required.kind(), required.code()),
            (ErrorKind::PreconditionRequired, "precondition_required")
        );
        assert_eq!(IfMatch::Any.required().unwrap(), None);
        assert_eq!(IfMatch::parse(Some("*")), IfMatch::Any);
        for wrong in ["W/\"1\"", "\"abc\"", "1", "", "W/\"1\", \"abc\""] {
            assert_eq!(IfMatch::parse(Some(wrong)), IfMatch::Never, "{wrong}");
        }
        assert_eq!(IfMatch::Never.expected().unwrap_err().kind(), ErrorKind::PreconditionFailed);
    }

    #[test]
    fn if_match_nhan_danh_sach_va_hau_to_nen() {
        let old = Timestamp::from_unix_micros(1_000).unwrap();
        let new = Timestamp::from_unix_micros(2_000).unwrap();
        // Danh sách: so với bản mới nhất được nêu; `W/…` bị bỏ (so mạnh).
        assert_eq!(IfMatch::parse(Some("\"1000\", \"2000\"")), IfMatch::Version(new));
        assert_eq!(IfMatch::parse(Some("W/\"3000\", \"1000\"")), IfMatch::Version(old));
        assert_eq!(IfMatch::parse(Some("\"1000\", *")), IfMatch::Never);
        // Hậu tố của bản nén là cùng phiên bản.
        assert_eq!(IfMatch::parse(Some("\"1000-gzip\"")), IfMatch::Version(old));
        assert_eq!(IfMatch::parse(Some("\"1000-br\", \"1000\"")), IfMatch::Version(old));
        assert_eq!(encoded_etag("\"1000\"", "gzip").as_deref(), Some("\"1000-gzip\""));
        assert_eq!(encoded_etag("\"1000\"", "BR").as_deref(), Some("\"1000-br\""));
        for unchanged in [("W/\"1000\"", "gzip"), ("\"1000\"", "zstd"), ("\"1000-gzip\"", "br")] {
            assert_eq!(encoded_etag(unchanged.0, unchanged.1), None, "{unchanged:?}");
        }
    }

    #[tokio::test]
    async fn if_match_nhieu_dong_la_mot_danh_sach() {
        let request = axum::http::Request::builder()
            .header(header::IF_MATCH, "\"1000\"")
            .header(header::IF_MATCH, "\"2000-gzip\"")
            .body(())
            .unwrap();
        let (mut parts, ()) = request.into_parts();
        let parsed = IfMatch::from_request_parts(&mut parts, &()).await.unwrap();
        assert_eq!(parsed, IfMatch::Version(Timestamp::from_unix_micros(2_000).unwrap()));
    }

    // Lệnh sửa nhận `IfMatch`: `If-None-Match: *` không bị bỏ qua. Ở lệnh đọc nó chỉ phục vụ cache.
    #[tokio::test]
    async fn if_none_match_sao_o_lenh_sua_khong_bao_gio_khop() {
        for (method, expected) in [("PUT", IfMatch::Never), ("GET", IfMatch::Missing)] {
            let request = axum::http::Request::builder()
                .method(method)
                .header(header::IF_NONE_MATCH, "*")
                .body(())
                .unwrap();
            let (mut parts, ()) = request.into_parts();
            assert_eq!(IfMatch::from_request_parts(&mut parts, &()).await.unwrap(), expected);
        }
    }

    #[test]
    fn if_none_match_so_yeu_va_danh_sach() {
        let mut headers = axum::http::HeaderMap::new();
        assert!(!if_none_match(&headers, "\"a\""));
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"x\", W/\"a\""));
        assert!(if_none_match(&headers, "\"a\""));
        assert!(!if_none_match(&headers, "\"b\""));
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(if_none_match(&headers, "\"b\""));
        // Bản nén và bản không nén cùng phiên bản.
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"a-gzip\""));
        assert!(if_none_match(&headers, "\"a\""));
        assert!(if_none_match(&headers, "\"a-br\""));
        assert!(!if_none_match(&headers, "\"b\""));
    }

    // `none_match` trên `Headers` của kernel cho cùng kết quả với `if_none_match`, kể cả khi có nhiều header.
    #[test]
    fn none_match_tren_headers_cua_kernel() {
        use crate::http::Headers;
        assert!(!none_match(&Headers::new(), "\"a\""));
        let headers =
            Headers::from_pairs([("If-None-Match", "\"x\""), ("if-none-match", "W/\"a-gzip\"")]);
        assert!(none_match(&headers, "\"a\""));
        assert!(!none_match(&headers, "\"b\""));
        assert!(none_match(&Headers::from_pairs([("if-none-match", "*")]), "\"b\""));
    }

    // Bản bị che là biểu diễn khác: ETag khác, `If-None-Match` không coi là một; `If-Match` vẫn ra cùng phiên bản.
    #[test]
    fn ban_bi_che_co_etag_rieng_cung_phien_ban() {
        let version = Timestamp::from_unix_micros(1_700_000_000_123_456).unwrap();
        let full = Masked { masked: false, response: Tagged { version, data: 1 } }.into_response();
        let masked = Masked { masked: true, response: Tagged { version, data: 1 } }.into_response();
        assert_eq!(full.headers()[header::ETAG], "\"1700000000123456\"");
        let masked_etag = masked.headers()[header::ETAG].to_str().unwrap().to_owned();
        assert_eq!(masked_etag, "\"1700000000123456-masked\"");
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"1700000000123456\""));
        assert!(
            !if_none_match(&headers, &masked_etag),
            "a full copy must not validate a masked one"
        );
        assert_eq!(IfMatch::parse(Some(&masked_etag)), IfMatch::Version(version));
        let compressed = encoded_etag(&masked_etag, "gzip").unwrap();
        assert_eq!(IfMatch::parse(Some(&compressed)), IfMatch::Version(version));
        let plain = Masked { masked: true, response: Data { data: 1 } }.into_response();
        assert!(plain.headers().get(header::ETAG).is_none());
    }

    #[tokio::test]
    async fn ket_qua_kem_etag() {
        let version = Timestamp::from_unix_micros(1_700_000_000_123_456).unwrap();
        let response = Tagged { version, data: 1 }.into_response();
        assert_eq!(response.headers()[header::ETAG], "\"1700000000123456\"");
    }
}

// Thử phá header `If-None-Match`.
#[cfg(test)]
mod properties {
    use super::*;
    use axum::http::HeaderMap;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn header_bat_ky_khong_panic_va_etag_cua_minh_luon_khop(
            raw in "\\PC{0,80}|(W/)?\"[a-z0-9]{0,8}\"(, ?(W/)?\"[a-z0-9]{0,8}\"){0,4}",
            tag in "[a-z0-9]{1,8}",
            weak in any::<bool>(),
        ) {
            let etag = format!("\"{tag}\"");
            let mut headers = HeaderMap::new();
            if let Ok(value) = HeaderValue::from_str(&raw) {
                headers.insert(header::IF_NONE_MATCH, value);
                let _ = if_none_match(&headers, &etag);
            }
            // Client gửi lại đúng ETag (yếu hay mạnh) trong một danh sách thì luôn khớp.
            let sent = format!("{raw_list}, {prefix}{etag}", raw_list = "\"other\"", prefix = if weak { "W/" } else { "" });
            headers.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&sent).unwrap());
            prop_assert!(if_none_match(&headers, &etag));
            // ETag khác hẳn thì không khớp.
            headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"zzzzzzzzzz\""));
            prop_assert!(!if_none_match(&headers, &etag));
        }
    }
}
