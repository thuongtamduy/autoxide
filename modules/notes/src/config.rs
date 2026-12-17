//! Cấu hình của module `notes`: mỗi biến khai một lần bằng `Setting`, đọc trong `Module::configure`.

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};

/// Trần cứng của độ dài nội dung (ký tự): ghi trong schema OpenAPI, cột nhập CSV và tài liệu. Biến cấu hình chỉ hạ
/// được xuống dưới mức này, nên những chỗ tĩnh đó luôn đúng.
pub(crate) const BODY_CEILING: usize = 10_000;

pub(crate) const BODY_MAX_CHARS: Setting = Setting::new(
    "AUTOXIDE_NOTES_BODY_MAX_CHARS",
    "Longest text of a note, in characters (1 to 10000). Lower it to keep notes short; the ceiling is fixed by the API \
     schema.",
)
.with_default("10000");

/// Đọc `AUTOXIDE_NOTES_BODY_MAX_CHARS`: số nguyên từ 1 tới [`BODY_CEILING`].
pub(crate) fn read_body_max(reader: &mut ConfigReader<'_>) -> Result<usize, Invalid> {
    reader.get_with(&BODY_MAX_CHARS, parse_body_max)
}

fn parse_body_max(raw: &str) -> Result<usize, String> {
    match raw.trim().parse::<usize>() {
        Ok(chars) if (1..=BODY_CEILING).contains(&chars) => Ok(chars),
        _ => Err(format!("must be a whole number of characters between 1 and {BODY_CEILING}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;

    #[test]
    fn doc_gioi_han_noi_dung() {
        assert_eq!(parse_body_max("1"), Ok(1));
        assert_eq!(parse_body_max(" 500 "), Ok(500));
        assert_eq!(parse_body_max("10000"), Ok(BODY_CEILING));
        for wrong in ["0", "-1", "abc", "10001", ""] {
            assert!(parse_body_max(wrong).is_err(), "{wrong}");
        }
        // Không đặt: mặc định bằng trần.
        let empty = ConfigSource::from_pairs(Vec::<(&str, &str)>::new());
        let mut reader = ConfigReader::new(&empty);
        let value = read_body_max(&mut reader);
        assert_eq!(reader.finish(value).unwrap().0, BODY_CEILING);
        // Đặt sai: khởi động báo lỗi nêu đúng tên biến.
        let wrong = ConfigSource::from_pairs([("AUTOXIDE_NOTES_BODY_MAX_CHARS", "20000")]);
        let mut reader = ConfigReader::new(&wrong);
        let value = read_body_max(&mut reader);
        let errors = reader.finish(value).unwrap_err().to_string();
        assert!(errors.contains("AUTOXIDE_NOTES_BODY_MAX_CHARS"), "{errors}");
    }
}
