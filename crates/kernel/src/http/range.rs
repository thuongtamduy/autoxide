//! Which part of a file the client asks for (`Range`, `If-Range`; RFC 9110 §14): [`RangeRequest`].

use super::Headers;

/// The part of a file a download sends, from [`RangeRequest::resolve`]. In a `match`, treat
/// anything you do not know as [`Whole`](Self::Whole): sending all of it is always a correct answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestedRange {
    /// All of it (200).
    Whole,
    /// Bytes `start..end` (`end` excluded), always `start < end <= size` (206).
    Part { start: u64, end: u64 },
    /// The part asked for is outside the content (416).
    Unsatisfiable,
}

/// The `Range` and `If-Range` headers of a request, to resume an interrupted download. An input of a handler
/// (`range: RangeRequest`); pass it to [`StreamedDownload::resumable`](super::StreamedDownload::resumable), or
/// [`resolve`](Self::resolve) it when the content can be opened at an offset. `RangeRequest::default()` asks for the
/// whole file.
///
/// One range per request: a request for several, a malformed one, or one in another unit than bytes gets the whole
/// file, as RFC 9110 allows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RangeRequest {
    range: Option<String>,
    // Header có mặt mà không đọc được thành chữ: giữ chuỗi rỗng, không khớp `ETag` nào — gửi cả file, không ghép hai bản.
    if_range: Option<String>,
}

impl RangeRequest {
    /// From the headers of a `GET` request. (As an input of a handler, a request of another method, `HEAD` included, asks
    /// for the whole file: `Range` has a meaning for `GET` only.)
    pub fn from_headers(headers: &Headers) -> Self {
        RangeRequest {
            range: headers.get("range").map(str::to_owned),
            if_range: headers
                .contains("if-range")
                .then(|| headers.get("if-range").unwrap_or_default().to_owned()),
        }
    }

    /// The part to send of content of `size` bytes whose `ETag` is `etag` (a full value, double quotes included;
    /// `None`: it has none). With `If-Range`, a part only when the client holds exactly this version (a strong
    /// comparison: a weak `ETag` or a date never matches), the whole file otherwise.
    pub fn resolve(&self, etag: Option<&str>, size: u64) -> RequestedRange {
        let Some(range) = self.range.as_deref() else {
            return RequestedRange::Whole;
        };
        if let Some(validator) = self.if_range.as_deref().map(str::trim)
            && (validator.starts_with("W/") || Some(validator) != etag)
        {
            return RequestedRange::Whole;
        }
        parse(range, size)
    }
}

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for RangeRequest {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        if parts.method != axum::http::Method::GET {
            return Ok(RangeRequest::default());
        }
        Ok(RangeRequest::from_headers(&Headers::from_map(&parts.headers)))
    }
}

fn parse(header: &str, size: u64) -> RequestedRange {
    let header = header.trim();
    let Some((unit, specs)) = header.split_once('=') else {
        return RequestedRange::Whole;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") || specs.contains(',') {
        return RequestedRange::Whole;
    }
    let Some((first, last)) = specs.trim().split_once('-') else {
        return RequestedRange::Whole;
    };
    let (first, last) = (first.trim(), last.trim());
    let number = |text: &str| {
        // `parse::<u64>` nhận cả dấu `+` đứng đầu: chỉ cho chữ số.
        (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| text.parse::<u64>().ok())
            .flatten()
    };
    match (first.is_empty(), number(first), number(last)) {
        // `bytes=-n`: n byte cuối.
        (true, _, Some(suffix)) => {
            if suffix == 0 || size == 0 {
                return RequestedRange::Unsatisfiable;
            }
            RequestedRange::Part { start: size.saturating_sub(suffix), end: size }
        }
        // `bytes=a-` hay `bytes=a-b`.
        (false, Some(start), last) => {
            let end = match last {
                Some(last) if last < start => return RequestedRange::Whole,
                Some(last) => last.saturating_add(1).min(size),
                None if last_is_empty(specs) => size,
                None => return RequestedRange::Whole,
            };
            if start >= size {
                return RequestedRange::Unsatisfiable;
            }
            RequestedRange::Part { start, end }
        }
        _ => RequestedRange::Whole,
    }
}

// Phần sau `-` rỗng (`bytes=a-`), khác với phần sau `-` sai cú pháp.
fn last_is_empty(specs: &str) -> bool {
    specs.split_once('-').is_some_and(|(_, last)| last.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ETAG: Option<&str> = Some("\"x\"");

    fn asked(range: &str, if_range: Option<&str>) -> RequestedRange {
        let mut headers = Headers::from_pairs([("Range", range)]);
        if let Some(validator) = if_range {
            headers.insert("If-Range", validator);
        }
        RangeRequest::from_headers(&headers).resolve(ETAG, 10)
    }

    #[test]
    fn mot_khoang_dung_rfc() {
        for (range, start, end) in [
            ("bytes=0-0", 0, 1),
            ("bytes=2-4", 2, 5),
            ("bytes=2-", 2, 10),
            ("bytes=2-99", 2, 10),
            ("bytes=2-18446744073709551615", 2, 10),
            ("bytes=-3", 7, 10),
            ("bytes=-30", 0, 10),
            (" Bytes = 1-1 ", 1, 2),
        ] {
            assert_eq!(asked(range, None), RequestedRange::Part { start, end }, "{range}");
        }
    }

    #[test]
    fn ngoai_file_la_416() {
        for range in ["bytes=10-", "bytes=10-20", "bytes=-0"] {
            assert_eq!(asked(range, None), RequestedRange::Unsatisfiable, "{range}");
        }
        let empty = RangeRequest::from_headers(&Headers::from_pairs([("Range", "bytes=0-")]));
        assert_eq!(empty.resolve(ETAG, 0), RequestedRange::Unsatisfiable);
    }

    #[test]
    fn sai_cu_phap_nhieu_khoang_hay_if_range_lech_thi_ca_file() {
        for range in [
            "bytes=5-2",
            "items=0-1",
            "bytes=0-1,3-4",
            "bytes=a-b",
            "bytes=+1-2",
            "bytes=1-x",
            "bytes=-",
            "bytes",
            "",
        ] {
            assert_eq!(asked(range, None), RequestedRange::Whole, "{range:?}");
        }
        assert_eq!(RangeRequest::default().resolve(ETAG, 10), RequestedRange::Whole);
        for stale in ["\"y\"", "W/\"x\"", "Thu, 24 Dec 2026 00:00:00 GMT"] {
            assert_eq!(asked("bytes=0-1", Some(stale)), RequestedRange::Whole, "{stale}");
        }
        let part = RequestedRange::Part { start: 0, end: 2 };
        assert_eq!(asked("bytes=0-1", Some("\"x\"")), part);
        // Nội dung không có `ETag`: `If-Range` không bao giờ khớp, `Range` trần vẫn dùng được.
        let headers = Headers::from_pairs([("Range", "bytes=0-1"), ("If-Range", "\"x\"")]);
        assert_eq!(RangeRequest::from_headers(&headers).resolve(None, 10), RequestedRange::Whole);
        let bare = RangeRequest::from_headers(&Headers::from_pairs([("Range", "bytes=0-1")]));
        assert_eq!(bare.resolve(None, 10), part);
        // `ETag` yếu của chính nội dung: so sánh mạnh không bao giờ khớp.
        let weak = Headers::from_pairs([("Range", "bytes=0-1"), ("If-Range", "W/\"x\"")]);
        let weak = RangeRequest::from_headers(&weak);
        assert_eq!(weak.resolve(Some("W/\"x\""), 10), RequestedRange::Whole);
    }

    async fn extracted(method: &str, if_range: &[u8]) -> RequestedRange {
        use axum::extract::FromRequestParts as _;
        let request = axum::http::Request::builder()
            .method(method)
            .header("Range", "bytes=0-1")
            .header("If-Range", if_range)
            .body(())
            .unwrap();
        let mut parts = request.into_parts().0;
        RangeRequest::from_request_parts(&mut parts, &()).await.unwrap().resolve(ETAG, 10)
    }

    #[tokio::test]
    async fn chi_get_va_if_range_khong_doc_duoc_thi_ca_file() {
        let part = RequestedRange::Part { start: 0, end: 2 };
        assert_eq!(extracted("GET", b"\"x\"").await, part);
        assert_eq!(extracted("HEAD", b"\"x\"").await, RequestedRange::Whole);
        // Byte ngoài ASCII: không biết client giữ bản nào.
        assert_eq!(extracted("GET", b"\"\xc3\xa9\"").await, RequestedRange::Whole);
    }
}
