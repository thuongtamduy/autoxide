//! Tải xuống từng đoạn (HTTP Range, RFC 9110 §14): một khoảng `bytes=…`. Nhiều khoảng trong một request không hỗ
//! trợ — trả cả file (RFC cho phép máy chủ bỏ qua `Range`). Header sai cú pháp hay đơn vị lạ cũng bị bỏ qua như RFC
//! yêu cầu; khoảng nằm ngoài file thì `416`.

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

/// Phần client xin nhận của một request tải xuống: header `Range` và `If-Range`, và request có phải `HEAD` không.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RangeRequest {
    pub range: Option<String>,
    pub if_range: Option<String>,
    /// Request `HEAD`: kiểm và chọn phần gửi như `GET` nhưng chỉ trả header, không mở nội dung ở nơi lưu.
    pub head: bool,
}

impl RangeRequest {
    /// Đọc hai header từ request; `head`: request là `HEAD`.
    pub(crate) fn from_headers(headers: &autoxide_kernel::http::Headers, head: bool) -> Self {
        let text = |name: &str| headers.get(name).map(str::to_owned);
        RangeRequest { range: text("range"), if_range: text("if-range"), head }
    }

    /// Phần cần gửi của một nội dung `size` byte có `ETag` là `etag`.
    pub(crate) fn resolve(&self, etag: &str, size: u64) -> Wanted {
        let Some(range) = self.range.as_deref() else {
            return Wanted::Whole;
        };
        // `If-Range`: chỉ gửi đoạn khi client đang giữ đúng bản này (so sánh mạnh: ETag yếu `W/…` hay ngày không bao
        // giờ khớp — máy chủ không gửi `Last-Modified`); không khớp thì gửi cả file mới.
        if let Some(validator) = self.if_range.as_deref()
            && (validator.trim() != etag || validator.trim_start().starts_with("W/"))
        {
            return Wanted::Whole;
        }
        parse(range, size)
    }
}

fn parse(header: &str, size: u64) -> Wanted {
    let header = header.trim();
    let Some((unit, specs)) = header.split_once('=') else {
        return Wanted::Whole;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") || specs.contains(',') {
        return Wanted::Whole;
    }
    let Some((first, last)) = specs.trim().split_once('-') else {
        return Wanted::Whole;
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
                return Wanted::Unsatisfiable;
            }
            Wanted::Part { start: size.saturating_sub(suffix), end: size }
        }
        // `bytes=a-` hay `bytes=a-b`.
        (false, Some(start), last) => {
            let end = match last {
                Some(last) if last < start => return Wanted::Whole,
                Some(last) => last.saturating_add(1).min(size),
                None if last_is_empty(specs) => size,
                None => return Wanted::Whole,
            };
            if start >= size {
                return Wanted::Unsatisfiable;
            }
            Wanted::Part { start, end }
        }
        _ => Wanted::Whole,
    }
}

/// Phần sau `-` rỗng (`bytes=a-`), khác với phần sau `-` sai cú pháp.
fn last_is_empty(specs: &str) -> bool {
    specs.split_once('-').is_some_and(|(_, last)| last.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(header: &str) -> RangeRequest {
        RangeRequest { range: Some(header.to_owned()), ..RangeRequest::default() }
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
        let stale = RangeRequest {
            range: Some("bytes=0-1".into()),
            if_range: Some("\"y\"".into()),
            head: false,
        };
        assert_eq!(stale.resolve(etag, 10), Wanted::Whole);
        let weak = RangeRequest {
            range: Some("bytes=0-1".into()),
            if_range: Some("W/\"x\"".into()),
            head: false,
        };
        assert_eq!(weak.resolve(etag, 10), Wanted::Whole);
        let same = RangeRequest {
            range: Some("bytes=0-1".into()),
            if_range: Some(etag.into()),
            head: false,
        };
        assert_eq!(same.resolve(etag, 10), Wanted::Part { start: 0, end: 2 });
    }
}
