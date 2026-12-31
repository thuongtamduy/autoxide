//! Loại thật của file tải lên, đọc từ nội dung lúc hoàn tất: client chỉ KHAI loại, nên một file khai `image/png` có
//! thể là chương trình (PE / ELF) hay trang HTML. Chữ ký đầu file (magic bytes) nhận bằng thư viện `infer`; file chữ
//! (không có chữ ký) thì kiểm cả nội dung là UTF-8, không có byte nhị phân.
//!
//! Luật (cách an toàn: không bao giờ lưu file mang một loại mà nội dung không phải):
//!
//! - Nhận ra loại thật R (theo chữ ký): R phải nằm trong `AUTOXIDE_FILES_ALLOWED_TYPES` (không thì
//!   `files.type_not_allowed`, nêu R). Loại khai D phải cùng nhóm đầu với R (`image/…` với `image/…`): khác nhóm —
//!   khai `image/png` mà là `application/x-executable` — thì `files.type_mismatch`. Cùng nhóm thì file mang R (khai
//!   `image/jpg` mà là `image/png`: lưu `image/png`), để client và trình duyệt không bao giờ nhận nhãn sai. D là
//!   `application/octet-stream` (không biết loại) thì nhận mọi R được phép.
//! - Chữ ký là đoán theo chữ (`text/html`, `text/xml`, `#!`) mà D là loại chữ (`text/*`, JSON, XML, SVG…): file chữ
//!   nào cũng có thể mở đầu như vậy — giữ D, chỉ kiểm nội dung là chữ.
//! - Không nhận ra chữ ký: D là loại chữ thì nội dung phải là UTF-8 (BOM được), không có byte điều khiển ngoài tab,
//!   xuống dòng, form feed, ESC — không thì `files.type_mismatch`. D là loại có chữ ký mà `infer` biết (PNG, PDF, ZIP…)
//!   thì nội dung không phải D: `files.type_mismatch`. Còn lại (định dạng không có chữ ký) giữ D.
//!
//! Từ chối thay vì đổi sang loại thật khi khác nhóm: người gửi khai sai nhóm thường là cố ý (đội lốt), còn khai lệch
//! trong cùng nhóm thường là nhầm đuôi — lưu loại thật là đủ an toàn.

use crate::config::Limits;

/// Số byte đầu file giữ lại để nhận chữ ký (đủ cho cả định dạng đặt chữ ký xa đầu file, vd ISO 9660 ở byte 32769).
pub(crate) const HEAD_BYTES: usize = 64 * 1024;

/// Loại khai không cho biết gì.
const UNKNOWN: &str = "application/octet-stream";

/// Vì sao không nhận nội dung.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Loại thật `real` không được phép.
    NotAllowed { real: String },
    /// Nội dung không phải loại đã khai; `real`: loại thật (`application/octet-stream`: dữ liệu nhị phân không rõ).
    Mismatch { declared: String, real: String },
}

/// Đọc dần nội dung: giữ [`HEAD_BYTES`] byte đầu và kiểm nội dung có phải chữ UTF-8 không.
#[derive(Debug, Default)]
pub(crate) struct Sniffer {
    head: Vec<u8>,
    /// Byte cuối của đoạn trước chưa đủ một ký tự UTF-8 (tối đa 3).
    carry: Vec<u8>,
    /// `false` khi đã gặp byte không phải chữ.
    text: bool,
    started: bool,
}

impl Sniffer {
    pub(crate) fn new() -> Self {
        Sniffer { head: Vec::new(), carry: Vec::new(), text: true, started: false }
    }

    /// Thêm một đoạn nội dung (theo thứ tự).
    pub(crate) fn feed(&mut self, chunk: &[u8]) {
        let room = HEAD_BYTES.saturating_sub(self.head.len());
        self.head.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if !self.text {
            return;
        }
        // Byte điều khiển ASCII chỉ đứng một mình trong UTF-8 (byte của ký tự nhiều byte đều >= 0x80): xét từng byte.
        if chunk
            .iter()
            .any(|&byte| byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r' | 0x0c | 0x1b))
        {
            self.text = false;
            return;
        }
        let mut bytes = std::mem::take(&mut self.carry);
        bytes.extend_from_slice(chunk);
        let mut rest: &[u8] = &bytes;
        if !self.started && !rest.is_empty() {
            self.started = true;
            rest = rest.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(rest);
        }
        match std::str::from_utf8(rest) {
            Ok(_) => {}
            // Ký tự bị cắt ở cuối đoạn: nối với đoạn sau.
            Err(error) if error.error_len().is_none() => {
                self.carry = rest[error.valid_up_to()..].to_vec();
            }
            Err(_) => self.text = false,
        }
    }

    /// Loại file mang khi đã đọc hết nội dung, với loại khai `declared` (đã chuẩn hoá) — xem đầu file.
    pub(crate) fn judge(&self, declared: &str, limits: &Limits) -> Result<String, Refusal> {
        let text = self.text && self.carry.is_empty();
        let real = infer::get(&self.head).map(|kind| kind.mime_type().to_owned());
        if let Some(real) = real {
            let guessed_text = real.starts_with("text/");
            if guessed_text && is_text(declared) {
                return if text { Ok(declared.to_owned()) } else { Err(binary(declared)) };
            }
            if !limits.allows(&real) {
                return Err(Refusal::NotAllowed { real });
            }
            if declared != UNKNOWN && group(declared) != group(&real) {
                return Err(Refusal::Mismatch { declared: declared.to_owned(), real });
            }
            return Ok(real);
        }
        if is_text(declared) {
            return if text { Ok(declared.to_owned()) } else { Err(binary(declared)) };
        }
        // Khai loại không phải chữ mà nội dung là markup (`<img onerror=…>`, `<svg>` — `infer` chỉ nhận vài thẻ HTML):
        // không lưu trang web dưới nhãn ảnh / tài liệu.
        if declared != UNKNOWN && self.markup() {
            return Err(Refusal::Mismatch {
                declared: declared.to_owned(),
                real: "text/html".to_owned(),
            });
        }
        if declared != UNKNOWN && infer::is_mime_supported(declared) {
            return Err(binary(declared));
        }
        Ok(declared.to_owned())
    }
}

impl Sniffer {
    /// Nội dung mở đầu bằng `<` (sau BOM UTF-8 / UTF-16 và khoảng trắng): markup (HTML, XML, SVG) — kể cả khi phía
    /// sau có byte nhị phân, vì trình duyệt vẫn hiện trang như vậy.
    fn markup(&self) -> bool {
        let utf16 = self.head.starts_with(b"\xFF\xFE") || self.head.starts_with(b"\xFE\xFF");
        let head = match self.head.strip_prefix(b"\xEF\xBB\xBF") {
            Some(rest) => rest,
            None if utf16 => &self.head[2..],
            None => &self.head,
        };
        // UTF-16: byte 0 là nửa cao của ký tự ASCII, bỏ qua.
        head.iter().filter(|byte| !(utf16 && **byte == 0)).find(|byte| !byte.is_ascii_whitespace())
            == Some(&b'<')
    }
}

fn binary(declared: &str) -> Refusal {
    Refusal::Mismatch { declared: declared.to_owned(), real: UNKNOWN.to_owned() }
}

/// Nhóm đầu của loại (`image` của `image/png`).
fn group(kind: &str) -> &str {
    kind.split('/').next().unwrap_or(kind)
}

/// Loại là chữ: `text/*`, `…+json`, `…+xml` (cả `image/svg+xml`), và vài loại chữ đứng dưới `application/`.
pub(crate) fn is_text(kind: &str) -> bool {
    const TEXT_APPLICATIONS: [&str; 12] = [
        "application/json",
        "application/xml",
        "application/javascript",
        "application/ecmascript",
        "application/yaml",
        "application/x-yaml",
        "application/toml",
        "application/sql",
        "application/csv",
        "application/x-ndjson",
        "application/graphql",
        "application/x-sh",
    ];
    kind.starts_with("text/")
        || kind.ends_with("+json")
        || kind.ends_with("+xml")
        || TEXT_APPLICATIONS.contains(&kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn judge(declared: &str, content: &[u8], allowed: Option<&[&str]>) -> Result<String, Refusal> {
        let limits = Limits {
            max_bytes: u64::MAX,
            allowed_types: allowed
                .map(|types| types.iter().map(|kind| (*kind).to_owned()).collect()),
        };
        // Cắt thành đoạn 3 byte: ký tự UTF-8 nhiều byte bị chia giữa hai đoạn.
        let mut sniffer = Sniffer::new();
        for chunk in content.chunks(3) {
            sniffer.feed(chunk);
        }
        sniffer.judge(declared, &limits)
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
    const ELF: &[u8] = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x3e\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    const PE: &[u8] = b"MZ\x90\0\x03\0\0\0\x04\0\0\0\xff\xff\0\0";

    #[test]
    fn khai_png_ma_la_chuong_trinh_bi_tu_choi() {
        for program in [ELF, PE] {
            let refused = judge("image/png", program, None).unwrap_err();
            assert!(
                matches!(&refused, Refusal::Mismatch { declared, real } if declared == "image/png" && real.starts_with("application/")),
                "{refused:?}"
            );
        }
        // Cho phép mọi ảnh: chương trình khai là ảnh vẫn không lọt.
        assert!(judge("image/png", ELF, Some(&["image/*"])).is_err());
        assert_eq!(judge("image/png", PNG, None).unwrap(), "image/png");
    }

    #[test]
    fn loai_that_phai_duoc_phep_va_cung_nhom_thi_luu_loai_that() {
        // Khai nhầm đuôi trong cùng nhóm: lưu loại thật.
        assert_eq!(judge("image/jpeg", PNG, None).unwrap(), "image/png");
        // Loại thật không nằm trong danh sách cho phép: nêu loại thật.
        assert_eq!(
            judge("image/jpeg", PNG, Some(&["image/jpeg"])).unwrap_err(),
            Refusal::NotAllowed { real: "image/png".to_owned() }
        );
        // Không biết loại thì nhận loại thật (nếu được phép).
        assert_eq!(judge("application/octet-stream", PNG, None).unwrap(), "image/png");
        assert!(
            judge("application/octet-stream", ELF, Some(&["application/octet-stream"])).is_err()
        );
    }

    #[test]
    fn file_chu_phai_la_utf8_khong_byte_nhi_phan() {
        let vietnamese = "Xin chào, thế giới\n".repeat(20);
        assert_eq!(judge("text/plain", vietnamese.as_bytes(), None).unwrap(), "text/plain");
        assert_eq!(judge("text/csv", b"\xEF\xBB\xBFa,b\r\n1,2\r\n", None).unwrap(), "text/csv");
        assert!(judge("text/plain", b"abc\0def", None).is_err());
        assert!(judge("text/plain", b"caf\xe9", None).is_err(), "Latin-1 is not UTF-8");
        // Ký tự bị cắt ở cuối file.
        assert!(judge("text/plain", b"ab\xe1\xba", None).is_err());
        // HTML / XML / SVG là chữ: giữ loại khai.
        assert_eq!(judge("text/plain", b"<!DOCTYPE html><p>hi</p>", None).unwrap(), "text/plain");
        assert_eq!(
            judge("image/svg+xml", b"<?xml version=\"1.0\"?><svg/>", None).unwrap(),
            "image/svg+xml"
        );
        // Trang HTML khai là ảnh: không lọt, kể cả thẻ `infer` không nhận (`<img>`, `<svg>`) và loại ảnh `infer` không
        // biết.
        assert!(judge("image/png", b"<!DOCTYPE html><script>x</script>", None).is_err());
        for markup in [
            &b"<img src=x onerror=alert(1)>"[..],
            b"\n  <svg onload=alert(1)/>",
            b"<img src=x onerror=alert(1)>\0",
            b"\xFF\xFE<\0i\0m\0g\0>\0",
        ] {
            for declared in ["image/jpg", "image/x-icon", "application/vnd.custom"] {
                let refused = judge(declared, markup, None).unwrap_err();
                assert!(
                    matches!(&refused, Refusal::Mismatch { real, .. } if real == "text/html"),
                    "{declared}"
                );
            }
        }
    }

    #[test]
    fn dinh_dang_khong_chu_ky_giu_loai_khai() {
        assert_eq!(
            judge("application/vnd.custom", b"\x01\x02anything", None).unwrap(),
            "application/vnd.custom"
        );
        // PDF có chữ ký: nội dung không có chữ ký PDF thì không phải PDF.
        assert!(judge("application/pdf", b"just some bytes", None).is_err());
        assert_eq!(judge("application/pdf", b"%PDF-1.7\n...", None).unwrap(), "application/pdf");
    }
}
