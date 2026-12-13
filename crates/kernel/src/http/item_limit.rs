//! Cap on the number of items in every JSON array of a request input.
//!
//! The contract (also on [`Validate::MAX_ITEMS`](super::Validate::MAX_ITEMS)):
//!
//! - Every JSON array anywhere in a body read by [`ValidJson<T>`](super::ValidJson), and in the arguments of an MCP
//!   tool whose input is `T`, holds at most `T::MAX_ITEMS` items. Nested arrays count one by one (an array of 10
//!   arrays of 900 items passes a cap of 1000), and arrays inside free-form JSON values (`serde_json::Value`
//!   fields) count too.
//! - The default is [`DEFAULT_MAX_ITEMS`]; an input type that needs more (or less) declares it with
//!   `#[validate(max_items = N)]` on the struct, and the endpoint's OpenAPI operation then carries
//!   `x-max-items: N`.
//! - The check runs before the body is turned into `T`, on the raw bytes, without building a tree of values: a
//!   body over the cap costs one pass over its bytes and no allocation per item.
//! - Over the cap: `422`, code `too_many_items`, one entry in `errors` naming the array (`items`,
//!   `orders[2].lines`; `body` for a top-level array) with code `max_items` and the cap in `max`. Only the first
//!   array over the cap is reported.
//! - Malformed JSON is not judged here: the scan stops and the JSON reader reports the syntax error.

use serde_json::Value;

use crate::error::{Error, ErrorKind, FieldError};

/// The default cap on the items of each JSON array in a request input; see
/// [`Validate::MAX_ITEMS`](super::Validate::MAX_ITEMS).
pub const DEFAULT_MAX_ITEMS: usize = 1000;

// Giới hạn đệ quy của serde_json (128; crate không bật `unbounded_depth`): thân lồng từ 128 tầng trở lên bị serde
// từ chối, nên bộ quét dừng ở tầng thứ 129, không nuôi ngăn xếp cả triệu tầng (`[[[[…` dài 1 MiB); mọi thân serde
// nhận đều được quét hết. Test `serde_tu_choi_than_sau_hon_muc_quet` giữ giả định này.
const MAX_DEPTH: usize = 128;

// Dấu `"` viết bằng mã: công cụ đọc mã nguồn của xtask (danh mục mã lỗi, luật i18n) ghép dấu nháy kép theo cặp, một
// `b'"'` trần làm lệch mọi chuỗi phía sau trong file.
const QUOTE: u8 = b'\x22';

/// One open container while scanning: the items of an array seen so far, or the byte range (in the body) of the
/// key whose value is being read in an object.
enum Frame {
    Array { count: usize },
    Object { key: Option<(usize, usize)> },
}

/// Checks every array of the JSON body `bytes` against `max`; see the module doc.
pub(crate) fn check_bytes(bytes: &[u8], max: usize) -> Result<(), Error> {
    // Quét một lượt trên byte, chỉ giữ ngăn xếp các mảng / object đang mở (khoá giữ bằng vị trí trong thân, không
    // chép chuỗi). Không dựng `serde_json::Value`: thân 1 MiB đầy phần tử không tốn gấp đôi bộ nhớ.
    let mut stack: Vec<Frame> = Vec::new();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            QUOTE => {
                let start = index + 1;
                let Some(end) = string_end(bytes, start) else { return Ok(()) };
                index = end + 1;
                // Trong object, chuỗi có dấu `:` theo sau là khoá; còn lại là một giá trị.
                if let Some(Frame::Object { key }) = stack.last_mut()
                    && next_byte(bytes, index) == Some(b':')
                {
                    *key = Some((start, end));
                    continue;
                }
                count_item(&mut stack, bytes, max)?;
            }
            b'[' | b'{' => {
                count_item(&mut stack, bytes, max)?;
                if stack.len() >= MAX_DEPTH {
                    return Ok(());
                }
                stack.push(if byte == b'[' {
                    Frame::Array { count: 0 }
                } else {
                    Frame::Object { key: None }
                });
                index += 1;
            }
            b']' | b'}' => {
                if stack.pop().is_none() {
                    return Ok(());
                }
                index += 1;
            }
            b',' | b':' | b' ' | b'\t' | b'\n' | b'\r' => index += 1,
            _ => {
                // Số, `true`, `false`, `null` (hay rác: serde sẽ báo): một giá trị tới dấu phân cách kế.
                count_item(&mut stack, bytes, max)?;
                index += 1;
                while bytes.get(index).is_some_and(|&byte| {
                    !matches!(
                        byte,
                        b',' | b']' | b'}' | b':' | QUOTE | b' ' | b'\t' | b'\n' | b'\r'
                    )
                }) {
                    index += 1;
                }
            }
        }
    }
    Ok(())
}

/// A value starts: one more item if the innermost container is an array.
fn count_item(stack: &mut [Frame], bytes: &[u8], max: usize) -> Result<(), Error> {
    if let Some(Frame::Array { count }) = stack.last_mut() {
        *count += 1;
        if *count > max {
            return Err(too_many(&path_of(stack, bytes), max));
        }
    }
    Ok(())
}

/// The index of the `"` closing the string whose content starts at `start`; `None` if it never closes.
fn string_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start;
    loop {
        match *bytes.get(index)? {
            b'\\' => index += 2,
            QUOTE => return Some(index),
            _ => index += 1,
        }
    }
}

/// The first byte at or after `index` that is not JSON whitespace.
fn next_byte(bytes: &[u8], index: usize) -> Option<u8> {
    bytes.get(index..)?.iter().copied().find(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
}

/// The path of the innermost array (the last frame), written like the other field errors (`a.b[2].c`).
fn path_of(stack: &[Frame], bytes: &[u8]) -> String {
    let mut path = String::new();
    // Bỏ khung cuối: đó là chính mảng vượt trần; các khung trước cho đường tới nó.
    for frame in stack.iter().take(stack.len().saturating_sub(1)) {
        match frame {
            Frame::Array { count } => path.push_str(&format!("[{}]", count.saturating_sub(1))),
            Frame::Object { key: Some((start, end)) } => {
                let key = String::from_utf8_lossy(bytes.get(*start..*end).unwrap_or_default());
                push_key(&mut path, &key);
            }
            Frame::Object { key: None } => {}
        }
    }
    path
}

fn push_key(path: &mut String, key: &str) {
    if !path.is_empty() {
        path.push('.');
    }
    path.push_str(key);
}

/// Checks every array of the already parsed JSON `value` (MCP tool arguments) against `max`.
pub(crate) fn check_value(value: &Value, max: usize) -> Result<(), Error> {
    // Đã là cây giá trị (serde đã giới hạn độ sâu): đệ quy thẳng, đường dẫn chỉ dựng khi có lỗi.
    fn walk(value: &Value, max: usize, path: &mut Vec<String>) -> Result<(), Error> {
        match value {
            Value::Array(items) => {
                if items.len() > max {
                    return Err(too_many(&path.concat(), max));
                }
                for (index, item) in items.iter().enumerate() {
                    path.push(format!("[{index}]"));
                    walk(item, max, path)?;
                    path.pop();
                }
            }
            Value::Object(map) => {
                for (key, item) in map {
                    path.push(if path.is_empty() { key.clone() } else { format!(".{key}") });
                    walk(item, max, path)?;
                    path.pop();
                }
            }
            _ => {}
        }
        Ok(())
    }
    walk(value, max, &mut Vec::new())
}

/// `too_many_items` for the array at `path` (empty: the body itself).
fn too_many(path: &str, max: usize) -> Error {
    let field = if path.is_empty() { "body" } else { path };
    Error::new(
        ErrorKind::Validation,
        "too_many_items",
        "The array `{field}` has more than {max} items, the most this endpoint accepts in one request. Send \
         fewer items (split the work over several requests).",
    )
    .with_param("field", field)
    .with_param("max", max)
    .with_field(
        FieldError::new(field, "max_items", "has more than {max} items").with_param("max", max),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field_of(result: Result<(), Error>) -> String {
        let error = result.expect_err("vượt trần");
        assert_eq!(error.code(), "too_many_items");
        assert_eq!(error.kind(), ErrorKind::Validation);
        let field = error.fields().first().expect("một mục errors");
        assert_eq!(field.code, "max_items");
        field.field.clone()
    }

    fn array(items: usize) -> String {
        format!("[{}]", vec!["1"; items].join(","))
    }

    #[test]
    fn dung_tran_thi_qua_tran_cong_mot_bi_tu_choi() {
        assert!(check_bytes(format!(r#"{{"ids":{}}}"#, array(3)).as_bytes(), 3).is_ok());
        let over = format!(r#"{{"ids":{}}}"#, array(4));
        assert_eq!(field_of(check_bytes(over.as_bytes(), 3)), "ids");
        let value: Value = serde_json::from_str(&over).unwrap();
        assert_eq!(field_of(check_value(&value, 3)), "ids");
        assert!(check_bytes(b"[]", 0).is_ok());
        assert!(check_bytes(b"{\"a\": [ ]}", 0).is_ok());
    }

    #[test]
    fn mang_long_nhau_dem_rieng_tung_mang_va_neu_dung_duong() {
        // 3 mảng con, mỗi mảng 3 phần tử: trần 3 qua.
        let body = r#"{"orders": [{"lines": [1,2,3]}, {"lines": ["a","b","c"]}, {"x": {"lines": [[1],[2],[3]]}}]}"#;
        assert!(check_bytes(body.as_bytes(), 3).is_ok());
        let body = r#"{"orders": [{"lines": [1]}, {"note": "a,b,c,d", "lines": [{"k":1},{"k":2},{"k":[1,2]},{}]}]}"#;
        assert_eq!(field_of(check_bytes(body.as_bytes(), 3)), "orders[1].lines");
        let value: Value = serde_json::from_str(body).unwrap();
        assert_eq!(field_of(check_value(&value, 3)), "orders[1].lines");
        // Mảng gốc, và mảng trong mảng gốc.
        assert_eq!(field_of(check_bytes(b"[1, 2, 3, 4]", 3)), "body");
        assert_eq!(field_of(check_bytes(b"[[1], [1,2,3,4]]", 3)), "[1]");
    }

    #[test]
    fn chuoi_chua_dau_ngoac_va_dau_phay_khong_bi_dem() {
        let body = r#"{"t": "[1,2,3,4,5]", "e": "a\"b,[c", "k\"[": [1, "x,y,z", true, null]}"#;
        assert!(check_bytes(body.as_bytes(), 4).is_ok());
        assert!(check_bytes(br#"{"a": [-1.5e3, 2, 3]}"#, 3).is_ok());
        assert!(check_bytes(br#"{"a": [-1.5e3, 2, 3, false]}"#, 3).is_err());
    }

    #[test]
    fn json_hong_de_trinh_doc_json_bao() {
        for body in [&b"{\"a\": [1, 2"[..], b"]]]", b"{\"a\": \"no end", b"{\"a\" [1,2,3,4]}"] {
            // Không hoảng, không báo sai chỗ khác: hoặc qua (serde báo lỗi cú pháp), hoặc nêu đúng mảng.
            let _ = check_bytes(body, 3);
        }
        assert!(check_bytes(b"\"[1,2,3,4]\"", 3).is_ok());
    }

    #[test]
    fn serde_tu_choi_than_sau_hon_muc_quet() {
        // Bộ quét đi đủ `MAX_DEPTH` tầng rồi mới dừng; an toàn vì serde_json đã từ chối thân có từ `MAX_DEPTH` tầng.
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(serde_json::from_str::<Value>(&deep).is_err());
        let ok = format!("{}{}", "[".repeat(MAX_DEPTH - 1), "]".repeat(MAX_DEPTH - 1));
        assert!(serde_json::from_str::<Value>(&ok).is_ok());
        // Mảng quá trần ở tầng sâu nhất serde nhận vẫn bị đếm.
        let inner =
            format!("{}{}{}", "[".repeat(MAX_DEPTH - 2), array(4), "]".repeat(MAX_DEPTH - 2));
        assert!(serde_json::from_str::<Value>(&inner).is_ok());
        assert!(check_bytes(inner.as_bytes(), 3).is_err());
    }
}
