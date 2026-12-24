//! Tải xuống từng đoạn (HTTP Range, RFC 9110 §14): phân tích `Range` / `If-Range` là của kernel
//! (`autoxide_kernel::http::RangeRequest`); ở đây chỉ thêm "request là `HEAD`" mà service cần biết.

use autoxide_kernel::http::{self, Headers, RequestedRange};

/// Phần nội dung client muốn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// Cả file (`200`).
    Whole,
    /// Byte `start..end` (`end` không lấy), `start < end <= size` (`206`).
    Part { start: u64, end: u64 },
    /// Khoảng nằm ngoài file (`416`).
    Unsatisfiable,
}

/// Phần client xin nhận của một request tải xuống, và request có phải `HEAD` không.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RangeRequest {
    pub range: http::RangeRequest,
    /// Request `HEAD`: kiểm và chọn phần gửi như `GET` nhưng chỉ trả header, không mở nội dung ở nơi lưu.
    pub head: bool,
}

impl RangeRequest {
    /// Đọc hai header từ request; `head`: request là `HEAD`.
    pub(crate) fn from_headers(headers: &Headers, head: bool) -> Self {
        RangeRequest { range: http::RangeRequest::from_headers(headers), head }
    }

    /// Phần cần gửi của một nội dung `size` byte có `ETag` là `etag`.
    pub(crate) fn resolve(&self, etag: &str, size: u64) -> Wanted {
        match self.range.resolve(Some(etag), size) {
            RequestedRange::Part { start, end } => Wanted::Part { start, end },
            RequestedRange::Unsatisfiable => Wanted::Unsatisfiable,
            // Kết quả kernel thêm sau này: gửi cả file luôn đúng.
            _ => Wanted::Whole,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(header: &str) -> RangeRequest {
        RangeRequest::from_headers(&Headers::from_pairs([("Range", header)]), false)
    }

    fn range_if(header: &str, validator: &str) -> RangeRequest {
        let headers = Headers::from_pairs([("Range", header), ("If-Range", validator)]);
        RangeRequest::from_headers(&headers, false)
    }

    #[test]
    fn mot_khoang_dung_rfc() {
        let etag = "\"x\"";
        assert_eq!(range("bytes=0-0").resolve(etag, 10), Wanted::Part { start: 0, end: 1 });
        assert_eq!(range("bytes=2-4").resolve(etag, 10), Wanted::Part { start: 2, end: 5 });
        assert_eq!(range("bytes=2-").resolve(etag, 10), Wanted::Part { start: 2, end: 10 });
        assert_eq!(range("bytes=2-99").resolve(etag, 10), Wanted::Part { start: 2, end: 10 });
        assert_eq!(range("bytes=-3").resolve(etag, 10), Wanted::Part { start: 7, end: 10 });
        assert_eq!(range("bytes=-30").resolve(etag, 10), Wanted::Part { start: 0, end: 10 });
        assert_eq!(range(" Bytes = 1-1 ").resolve(etag, 10), Wanted::Part { start: 1, end: 2 });
    }

    #[test]
    fn ngoai_file_la_416() {
        let etag = "\"x\"";
        assert_eq!(range("bytes=10-").resolve(etag, 10), Wanted::Unsatisfiable);
        assert_eq!(range("bytes=10-20").resolve(etag, 10), Wanted::Unsatisfiable);
        assert_eq!(range("bytes=-0").resolve(etag, 10), Wanted::Unsatisfiable);
        assert_eq!(range("bytes=0-").resolve(etag, 0), Wanted::Unsatisfiable);
    }

    #[test]
    fn sai_cu_phap_nhieu_khoang_hay_if_range_lech_thi_ca_file() {
        let etag = "\"x\"";
        for header in [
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
            assert_eq!(range(header).resolve(etag, 10), Wanted::Whole, "{header:?}");
        }
        assert_eq!(RangeRequest::default().resolve(etag, 10), Wanted::Whole);
        assert_eq!(range_if("bytes=0-1", "\"y\"").resolve(etag, 10), Wanted::Whole);
        assert_eq!(range_if("bytes=0-1", "W/\"x\"").resolve(etag, 10), Wanted::Whole);
        assert_eq!(
            range_if("bytes=0-1", etag).resolve(etag, 10),
            Wanted::Part { start: 0, end: 2 }
        );
    }
}
