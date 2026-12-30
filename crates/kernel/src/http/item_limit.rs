//! Cap on the number of items in every JSON array and object of a request input.
//!
//! The contract (also on [`Validate::MAX_ITEMS`](super::Validate::MAX_ITEMS)):
//!
//! - Every JSON array anywhere in a body read by [`ValidJson<T>`](super::ValidJson), and in the arguments of an MCP
//!   tool whose input is `T`, holds at most `T::MAX_ITEMS` items, and every object at most `T::MAX_ITEMS` keys.
//!   Nested containers count one by one (an array of 10 arrays of 900 items passes a cap of 1000), and those inside
//!   free-form JSON values (`serde_json::Value` fields, maps) count too.
//! - The default is [`DEFAULT_MAX_ITEMS`]; an input type that needs more (or less) declares it with
//!   `#[validate(max_items = N)]` on the struct, and the endpoint's OpenAPI operation then carries
//!   `x-max-items: N`.
//! - The cap is set by the outermost input type only: `#[validate(max_items)]` on a nested struct has no effect.
//! - For a `ValidJson` body the check runs before the body is turned into `T`, on the raw bytes, without building
//!   a tree of values: a body over the cap costs one pass over its bytes and no allocation per item. Values serde
//!   would skip (unknown fields of an open struct) are scanned too, down to 128 levels (the parser's own depth
//!   limit); deeper containers can only sit inside skipped values, which serde skips without allocating per item.
//! - Over the cap: `422`, code `too_many_items`, one entry in `errors` naming the array or object (`items`,
//!   `orders[2].lines`; `body` for the top level) with code `max_items` and the cap in `max`. Only the first
//!   container over the cap is reported.
//! - An MCP tool's `inputSchema` carries the cap: `maxItems` and `maxProperties` on every schema that may be an
//!   array or object (typed so, or untyped such as a free-form value).
//! - Order: a `ValidJson` body without a JSON `content-type` is not scanned (`415` as before). Malformed JSON is
//!   not judged here, but an over-cap array that comes before the syntax error is reported as `too_many_items`.
//! - MCP tool arguments are checked the same way after the JSON-RPC message is parsed (the tree already exists).
//! - Bodies read as raw bytes (`Body`, `RawBody`) and the MCP envelope are outside this check; they
//!   have their own caps.

use serde_json::Value;

use super::extract::shown_name;
use crate::error::{Error, ErrorKind, FieldError};

/// The default cap on the items of each JSON array, and the keys of each object, in a request input; see
/// [`Validate::MAX_ITEMS`](super::Validate::MAX_ITEMS).
pub const DEFAULT_MAX_ITEMS: usize = 1000;

// Giới hạn đệ quy của serde_json (128; crate không bật `unbounded_depth`): giá trị được đọc thành kiểu không thể lồng
// từ 128 tầng trở lên. Nhưng giá trị serde BỎ QUA (trường lạ của struct không `deny_unknown_fields`) thì không có giới
// hạn độ sâu, nên bộ quét không dừng ở đây: quá `MAX_DEPTH` tầng thì chỉ đếm độ sâu (`deep`), không nuôi ngăn xếp cả
// triệu tầng (`[[[[…` dài 1 MiB), rồi đếm tiếp phần tử khi trở lại tầng nông. Mảng sâu hơn `MAX_DEPTH` chỉ có thể nằm
// trong giá trị bị bỏ qua, mà serde bỏ qua không cấp phát theo phần tử, nên không cần đếm.
const MAX_DEPTH: usize = 128;

// Đường dẫn trong lỗi cắt ở chừng này byte: khoá do client gửi có thể dài gần bằng cả thân.
const MAX_PATH_BYTES: usize = 256;

// Dấu `"` viết bằng mã: công cụ đọc mã nguồn của xtask (danh mục mã lỗi, luật i18n) ghép dấu nháy kép theo cặp, một
// `b'"'` trần làm lệch mọi chuỗi phía sau trong file.
const QUOTE: u8 = b'\x22';

/// One open container while scanning: the items of an array seen so far; for an object, the keys seen so far and
/// the byte range (in the body) of the key whose value is being read.
enum Frame {
    Array { count: usize },
    Object { count: usize, key: Option<(usize, usize)> },
}

/// Checks every array and object of the JSON body `bytes` against `max`; see the module doc.
pub(crate) fn check_bytes(bytes: &[u8], max: usize) -> Result<(), Error> {
    // Quét một lượt trên byte, chỉ giữ ngăn xếp các mảng / object đang mở (khoá giữ bằng vị trí trong thân, không
    // chép chuỗi). Không dựng `serde_json::Value`: thân 1 MiB đầy phần tử không tốn gấp đôi bộ nhớ.
    let mut stack: Vec<Frame> = Vec::new();
    // Số tầng đang mở vượt quá `MAX_DEPTH` (không có khung trong `stack`).
    let mut deep = 0usize;
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if deep > 0 {
            // Bên trong phần quá sâu: chỉ theo dõi đóng / mở (bỏ qua chuỗi để `[` trong chuỗi không bị tính).
            match byte {
                QUOTE => {
                    let Some(end) = string_end(bytes, index + 1) else { return Ok(()) };
                    index = end;
                }
                b'[' | b'{' => deep += 1,
                b']' | b'}' => deep -= 1,
                _ => {}
            }
            index += 1;
            continue;
        }
        match byte {
            QUOTE => {
                let start = index + 1;
                let Some(end) = string_end(bytes, start) else { return Ok(()) };
                index = end + 1;
                // Trong object, chuỗi có dấu `:` theo sau là khoá; còn lại là một giá trị.
                if let Some(Frame::Object { count, key }) = stack.last_mut()
                    && next_byte(bytes, index) == Some(b':')
                {
                    *key = Some((start, end));
                    *count += 1;
                    if *count > max {
                        return Err(too_many(&path_of(&stack, bytes), max));
                    }
                    continue;
                }
                count_item(&mut stack, bytes, max)?;
            }
            b'[' | b'{' => {
                count_item(&mut stack, bytes, max)?;
                if stack.len() >= MAX_DEPTH {
                    deep = 1;
                    index += 1;
                    continue;
                }
                stack.push(if byte == b'[' {
                    Frame::Array { count: 0 }
                } else {
                    Frame::Object { count: 0, key: None }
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

/// The path of the innermost container (the last frame), written like the other field errors (`a.b[2].c`).
fn path_of(stack: &[Frame], bytes: &[u8]) -> String {
    let mut path = String::new();
    // Bỏ khung cuối: đó là chính mảng / object vượt trần; các khung trước cho đường tới nó.
    for frame in stack.iter().take(stack.len().saturating_sub(1)) {
        match frame {
            Frame::Array { count } => path.push_str(&format!("[{}]", count.saturating_sub(1))),
            Frame::Object { key: Some((start, end)), .. } => {
                let key = String::from_utf8_lossy(bytes.get(*start..*end).unwrap_or_default());
                push_key(&mut path, &key);
            }
            Frame::Object { key: None, .. } => {}
        }
        if path.len() > MAX_PATH_BYTES {
            break;
        }
    }
    truncate(path)
}

/// `path` cut to [`MAX_PATH_BYTES`] (at a character boundary), with `…` when cut.
fn truncate(mut path: String) -> String {
    if path.len() > MAX_PATH_BYTES {
        let mut end = MAX_PATH_BYTES;
        while !path.is_char_boundary(end) {
            end -= 1;
        }
        path.truncate(end);
        path.push('…');
    }
    path
}

pub(super) fn push_key(path: &mut String, key: &str) {
    if !path.is_empty() {
        path.push('.');
    }
    // Khoá do client đặt (có thể là dữ liệu cá nhân): cùng luật với lỗi hình dạng.
    path.push_str(shown_name(key));
}

/// Checks every array of the already parsed JSON `value` (MCP tool arguments) against `max`.
pub(crate) fn check_value(value: &Value, max: usize) -> Result<(), Error> {
    // Đã là cây giá trị (serde đã giới hạn độ sâu): đệ quy thẳng. Đường dẫn giữ bằng tham chiếu tới khoá và chỉ số,
    // chỉ ghép thành chuỗi khi có lỗi.
    enum Segment<'a> {
        Key(&'a str),
        Index(usize),
    }
    fn joined(path: &[Segment<'_>]) -> String {
        let mut text = String::new();
        for segment in path {
            match segment {
                Segment::Key(key) => push_key(&mut text, key),
                Segment::Index(index) => text.push_str(&format!("[{index}]")),
            }
        }
        truncate(text)
    }
    fn walk<'a>(value: &'a Value, max: usize, path: &mut Vec<Segment<'a>>) -> Result<(), Error> {
        match value {
            Value::Array(items) => {
                // Báo phần tử thứ `max + 1` khi tới nó, sau khi đã duyệt các phần tử trước: cùng chỗ bộ quét byte
                // của REST báo (mảng con vượt trần nằm trước thì báo mảng con).
                for (index, item) in items.iter().enumerate() {
                    if index >= max {
                        return Err(too_many(&joined(path), max));
                    }
                    path.push(Segment::Index(index));
                    walk(item, max, path)?;
                    path.pop();
                }
            }
            Value::Object(map) => {
                if map.len() > max {
                    return Err(too_many(&joined(path), max));
                }
                for (key, item) in map {
                    path.push(Segment::Key(key));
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

/// Adds the cap to an MCP tool's `inputSchema` (inline, no `$ref`): `maxItems` on every array and `maxProperties`
/// on every object (and both on an untyped, free-form schema), keeping a lower bound already there, so a client
/// sees the cap before calling.
pub(crate) fn cap_schema(schema: &mut Value, max: usize) {
    // Schema đầu vào của tool là cây inline (kernel từ chối `$ref`), không dùng chung với ai: sửa tại chỗ an toàn.
    fn lower(object: &mut serde_json::Map<String, Value>, keyword: &str, max: usize) {
        let current =
            object.get(keyword).and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok());
        if current.is_none_or(|current| current > max) {
            object.insert(keyword.to_owned(), max.into());
        }
    }
    match schema {
        Value::Object(object) => {
            let types: Vec<String> = match object.get("type") {
                Some(Value::String(name)) => vec![name.clone()],
                Some(Value::Array(names)) => {
                    names.iter().filter_map(Value::as_str).map(str::to_owned).collect()
                }
                _ => Vec::new(),
            };
            // Schema không ghi `type` (giá trị JSON tự do) nhận cả mảng lẫn object: ghi cả hai từ khoá; JSON Schema chỉ
            // áp `maxItems` cho mảng, `maxProperties` cho object, nên không đổi nghĩa với kiểu khác.
            let untyped = types.is_empty();
            if untyped || types.iter().any(|name| name == "array") {
                lower(object, "maxItems", max);
            }
            if untyped || types.iter().any(|name| name == "object") {
                lower(object, "maxProperties", max);
            }
            for (keyword, value) in object.iter_mut() {
                match keyword.as_str() {
                    // Map tên → schema: mỗi giá trị là một schema (tên trường do module đặt, có thể trùng từ khoá
                    // như `default`, nên không lọc theo tên ở tầng này).
                    "properties" | "patternProperties" | "$defs" | "definitions"
                    | "dependentSchemas" => {
                        if let Value::Object(schemas) = value {
                            schemas.values_mut().for_each(|schema| cap_schema(schema, max));
                        }
                    }
                    // Giá trị mẫu là dữ liệu, không phải schema: không sửa. `not` / `if` đảo nghĩa (thêm trần trong
                    // đó là nới chứ không siết): không đụng.
                    "example" | "examples" | "enum" | "const" | "default" | "not" | "if" => {}
                    _ => cap_schema(value, max),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| cap_schema(item, max)),
        _ => {}
    }
}

/// `too_many_items` for the array or object at `path` (empty: the body itself).
fn too_many(path: &str, max: usize) -> Error {
    let field = if path.is_empty() { "body" } else { path };
    Error::new(
        ErrorKind::Validation,
        "too_many_items",
        "`{field}` has more than {max} items (array elements or object keys), the most this endpoint accepts in \
         one request. Send fewer items (split the work over several requests).",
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
        assert!(check_bytes(b"{\"a\": [ ]}", 1).is_ok());
        assert!(check_bytes(b"[[ ], { }]", 2).is_ok());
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
        // Không hoảng; JSON hỏng không vượt trần thì để trình đọc JSON báo lỗi cú pháp.
        for body in [&b"{\"a\": [1, 2"[..], b"]]]", b"{\"a\": \"no end", b"{\"a\" [1,2,3]}"] {
            assert!(check_bytes(body, 3).is_ok());
        }
        // Mảng vượt trần nằm trước chỗ hỏng: báo vượt trần.
        assert_eq!(field_of(check_bytes(b"{\"a\": [1,2,3,4] ", 3)), "a");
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

    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct Item {
        name: String,
    }

    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct Open {
        items: Vec<Item>,
    }

    #[test]
    fn truong_la_long_qua_sau_khong_lam_bo_quet_bo_sot_mang_phia_sau() {
        // serde bỏ qua trường lạ `junk` ở mọi độ sâu, rồi đọc tiếp `items`: bộ quét phải đếm `items` dù đã qua tầng sâu.
        let junk = format!("{}{}", "[".repeat(MAX_DEPTH + 72), "]".repeat(MAX_DEPTH + 72));
        let first = format!(r#"{{"name":"a","junk":{junk}}}"#);
        let mut items = vec![first];
        items.extend(std::iter::repeat_n(r#"{"name":"a"}"#.to_owned(), 4));
        let body = format!(r#"{{"items":[{}]}}"#, items.join(","));
        assert_eq!(serde_json::from_str::<Open>(&body).map(|open| open.items.len()).ok(), Some(5));
        assert_eq!(field_of(check_bytes(body.as_bytes(), 4)), "items");
        assert!(check_bytes(body.as_bytes(), 5).is_ok());
        // `]` trong chuỗi ở phần quá sâu không làm lệch đếm tầng.
        let tricky = format!(
            r#"{{"items":[{{"name":"a","junk":{}"]]]]"{}}},{{"name":"b"}},{{"name":"c"}}]}}"#,
            "[".repeat(MAX_DEPTH + 2),
            "]".repeat(MAX_DEPTH + 2)
        );
        assert_eq!(
            serde_json::from_str::<Open>(&tricky).map(|open| open.items.len()).ok(),
            Some(3)
        );
        assert_eq!(field_of(check_bytes(tricky.as_bytes(), 2)), "items");
    }

    #[test]
    fn rest_va_mcp_bao_cung_cho_vuot() {
        // Mảng con vượt trần nằm trước phần tử thứ `max + 1` của mảng ngoài: cả hai cách kiểm báo mảng con.
        let body = b"[[1,1,1,1],2,3,4]";
        assert_eq!(field_of(check_bytes(body, 3)), "[0]");
        let value: Value = serde_json::from_slice(body).unwrap();
        assert_eq!(field_of(check_value(&value, 3)), "[0]");
        let body = b"[1,2,3,[1,1,1,1]]";
        assert_eq!(field_of(check_bytes(body, 3)), "body");
        let value: Value = serde_json::from_slice(body).unwrap();
        assert_eq!(field_of(check_value(&value, 3)), "body");
    }

    #[test]
    fn object_qua_nhieu_khoa_bi_tu_choi() {
        assert!(check_bytes(br#"{"m": {"a": 1, "b": [1, 2], "c": {}}}"#, 3).is_ok());
        let body = br#"{"m": {"a": 1, "b": 2, "c": 3, "d": 4}}"#;
        assert_eq!(field_of(check_bytes(body, 3)), "m");
        let value: Value = serde_json::from_slice(body).unwrap();
        assert_eq!(field_of(check_value(&value, 3)), "m");
        // Gốc quá nhiều khoá; khoá trong mảng đếm theo từng object.
        assert_eq!(field_of(check_bytes(br#"{"a":1,"b":2,"c":3,"d":4}"#, 3)), "body");
        assert!(check_bytes(br#"[{"a":1,"b":2,"c":3},{"a":1,"b":2,"c":3}]"#, 3).is_ok());
        // Chuỗi giá trị có dấu `:` không bị tính là khoá.
        assert!(check_bytes(br#"{"a": "x:y", "b": ["c", "d"], "e": "f"}"#, 3).is_ok());
    }

    #[test]
    fn schema_tool_mang_tran() {
        let mut schema = serde_json::json!({
            "type": "object",
            "properties": {
                "tags": {"type": "array", "items": {"type": "string"}},
                "few": {"type": ["array", "null"], "maxItems": 5, "items": {"type": "integer"}},
                "map": {"type": "object", "additionalProperties": {"type": "array"}},
                "kind": {"type": "string", "example": {"type": "array"}, "enum": ["array"]},
                "default": {"type": "array", "items": {"type": "string"}},
                "free": {"description": "Any JSON value."},
                "odd": {"type": "array", "not": {"type": "array", "maxItems": 2}}
            }
        });
        cap_schema(&mut schema, 100);
        assert_eq!(schema["maxProperties"], 100);
        assert_eq!(schema["properties"]["tags"]["maxItems"], 100);
        assert_eq!(schema["properties"]["few"]["maxItems"], 5, "giữ trần thấp hơn sẵn có");
        assert_eq!(schema["properties"]["map"]["maxProperties"], 100);
        assert_eq!(schema["properties"]["map"]["additionalProperties"]["maxItems"], 100);
        // Giá trị mẫu không bị sửa.
        assert_eq!(schema["properties"]["kind"]["example"], serde_json::json!({"type": "array"}));
        assert!(schema["properties"]["kind"].get("maxItems").is_none());
        // Trường tên trùng từ khoá (`default`) vẫn là schema, vẫn mang trần.
        assert_eq!(schema["properties"]["default"]["maxItems"], 100);
        // Giá trị tự do (không `type`) mang cả hai trần; `not` không bị đụng.
        assert_eq!(schema["properties"]["free"]["maxItems"], 100);
        assert_eq!(schema["properties"]["free"]["maxProperties"], 100);
        assert_eq!(
            schema["properties"]["odd"]["not"],
            serde_json::json!({"type": "array", "maxItems": 2})
        );
    }

    #[test]
    fn duong_dan_dai_bi_cat() {
        // Khoá quá dài thành `*`, nên đường dẫn dài phải do nhiều tầng.
        let key = "k".repeat(60);
        let body =
            format!(r#"{{"{key}":{{"{key}":{{"{key}":{{"{key}":{{"{key}": [1, 2]}}}}}}}}}}"#);
        let field = field_of(check_bytes(body.as_bytes(), 1));
        assert!(field.len() <= MAX_PATH_BYTES + '…'.len_utf8() && field.ends_with('…'), "{field}");
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(field_of(check_value(&value, 1)), field);
    }
}
