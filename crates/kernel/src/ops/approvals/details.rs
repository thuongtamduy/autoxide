//! What an agent's command asks, for the person who decides: every field of its query and body, read from the very
//! bytes whose hash the approval is bound to.
//!
//! Every query parameter is shown first, then every top-level field of the body: nothing the command carries is left
//! out, so nothing runs that the person did not see. Each value is shown as JSON (a text in quotes, so `"true"` never
//! reads like `true`), with invisible and direction-changing characters written as `\uXXXX`. A path longer than the
//! summary holds, or naming a person (an email address, a phone number), comes first, as `@path`; then the version of
//! the record the command is bound to, as `@if_match`, or `@if_none_match` when the agent saw no record yet.
//!
//! A secret is masked (`"•••"`) at any depth: a field the request schema marks `writeOnly` or `format: password`, or a
//! field the schema declares under a name like a password, token, API key or card (`mcp::sensitive_name`, a safety
//! net); a secret object keeps its keys, every value masked (`{"Authorization": "•••"}`). Keys of a free-form object (a map the schema does not list, e.g. template parameters) are never masked by
//! name: what goes out in a message must stay visible, or an agent could hide a link under a key named `otp`. A
//! masked value is what the person cannot check. Nothing is cut either: a command with more than [`MAX_FIELDS`]
//! fields, or whose details exceed [`MAX_BYTES`], is refused (422) — the agent splits it.
//
// Vì sao dựng ở lớp duyệt từ chính byte đã băm (không để handler tự khai bằng hàm): lớp duyệt chạy TRƯỚC handler, và
// lệnh chỉ chạy lại được với đúng byte đó (`body_hash`) — tóm tắt không thể lệch với lệnh sẽ chạy.
//
// Vì sao hiện MỌI trường (không cho endpoint chọn trường): trường không hiện vẫn chạy mà người duyệt không thấy — tên
// khai sai, `alias`, struct không `deny_unknown_fields` đều thành chỗ giấu. Vì sao từ chối thay vì cắt: phần bị cắt là
// phần người duyệt không thấy mà lệnh vẫn chạy (agent nhồi trường rác, danh sách bcc dài hơn chỗ cắt).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::error::{Error, FieldError};

/// At most this many fields (query parameters and body fields shown).
pub(super) const MAX_FIELDS: usize = 50;
/// At most this many bytes of details, as stored (JSON).
pub(super) const MAX_BYTES: usize = 32 * 1024;

/// What the command would do, for the person who decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ApprovalDetails)]
pub(crate) struct ApprovalDetails {
    /// `@path` when the summary had to cut or mask the path, `@if_match` (the `ETag` of the version of the record the
    /// approval is for) when the endpoint takes `If-Match`, or `@if_none_match` (`*`: the agent saw no record yet, the
    /// command runs only if there is still none), every query parameter, then every body field, complete (never cut).
    pub fields: Vec<ApprovalField>,
}

/// One field of the command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ApprovalField)]
pub(crate) struct ApprovalField {
    /// `@path`, `@if_match`, `@if_none_match`, a query parameter (`?force`), or a body field (`cc`; `body.` goes before a name that
    /// starts with `@`, `?` or `body.`, so it never passes for one of the others).
    #[schema(example = "bcc")]
    pub name: String,
    /// The value as JSON (a text in quotes); invisible and direction-changing characters as `\uXXXX`. A secret reads
    /// `"•••"`.
    #[schema(example = "[\"audit@example.com\"]")]
    pub value: String,
    /// Readable names of the record IDs in `value` (e.g. the unit behind `org_id`), by ID: only records the reader
    /// may see, read when shown (never stored). Absent when there are none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[schema(example = json!({"0190a1b2-0000-7000-8000-000000000001": "Hanoi store"}))]
    pub labels: BTreeMap<String, String>,
}

/// What the request schema of a command says about its body: the fields it marks secret, and the field names it
/// declares (`None`: no schema — every name like a secret is masked).
#[derive(Debug, Clone, Default)]
pub(super) struct BodySchema {
    secrets: Vec<String>,
    declared: Option<Vec<String>>,
}

impl BodySchema {
    /// Read from the JSON schema `schema`, a part of the OpenAPI document `document` (`$ref`, `allOf` / `oneOf` /
    /// `anyOf`, `items` followed, at any depth).
    pub(super) fn of(document: &Value, schema: &Value) -> Self {
        // `$ref` gốc không trỏ tới đâu: coi như không có schema (lưới theo tên che mọi tên kiểu bí mật), không phải
        // "schema không khai tên nào" — phía an toàn.
        let unresolved = schema.get("$ref").and_then(Value::as_str).is_some_and(|reference| {
            reference.strip_prefix('#').and_then(|path| document.pointer(path)).is_none()
        });
        if unresolved {
            return BodySchema::default();
        }
        let (mut secrets, mut declared) = (Vec::new(), Vec::new());
        collect(document, schema, &mut secrets, &mut declared, 0);
        for list in [&mut secrets, &mut declared] {
            list.sort();
            list.dedup();
        }
        BodySchema { secrets, declared: Some(declared) }
    }

    /// Whether the field `name` holds a secret: marked so by the schema, or declared under a name like a secret.
    fn secret(&self, name: &str) -> bool {
        self.secrets.iter().any(|secret| secret == name)
            || (crate::mcp::sensitive_name(name)
                && self
                    .declared
                    .as_ref()
                    .is_none_or(|declared| declared.iter().any(|known| known == name)))
    }
}

/// What a command carries besides its body.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Shown<'a> {
    /// The full path, when the summary does not hold it.
    pub path: Option<&'a str>,
    /// What the approval is bound to: the version of the record, or that there is none yet.
    pub seen: Option<&'a super::version::Seen>,
    /// The query, without `?`.
    pub query: Option<&'a str>,
}

/// The details of the command `shown` with body `body`. Too many fields or too large: a validation error.
pub(super) fn build(
    schema: &BodySchema,
    shown: &Shown<'_>,
    body: &[u8],
) -> Result<ApprovalDetails, Error> {
    let mut fields: Vec<(String, Value)> = Vec::new();
    let seen = shown.seen.map(super::version::Seen::field);
    for (name, value) in shown.path.map(|path| ("@path", path)).into_iter().chain(seen) {
        fields.push((name.to_owned(), Value::String(value.to_owned())));
    }
    // Tham số query là tham số đã khai của endpoint: che theo tên như trường đã khai.
    let named = BodySchema::default();
    for (name, value) in url::form_urlencoded::parse(shown.query.unwrap_or_default().as_bytes()) {
        let value = masked(&named, &name, Value::String(value.into_owned()));
        fields.push((format!("?{name}"), value));
    }
    if !body.iter().all(u8::is_ascii_whitespace) {
        match serde_json::from_slice::<Value>(body) {
            Ok(Value::Object(object)) => {
                for (name, value) in object {
                    let value = masked(schema, &name, value);
                    // Tên trường do agent đặt: `@if_match`, `@path`, `?force` trong thân không được trông như dòng của
                    // chính lớp duyệt (người duyệt tưởng lệnh đã gắn phiên bản).
                    let name = match name.trim_start().starts_with(['@', '?'])
                        || name.starts_with("body.")
                    {
                        true => format!("body.{name}"),
                        false => name,
                    };
                    fields.push((name, value));
                }
            }
            Ok(other) => fields.push(("body".to_owned(), masked(schema, "body", other))),
            // Thân không phải JSON: không chép (có thể là bất cứ gì), chỉ nói cỡ.
            Err(_) => fields.push((
                "body".to_owned(),
                Value::String(format!("({} bytes, not JSON)", body.len())),
            )),
        }
    }
    let details = ApprovalDetails {
        fields: fields
            .into_iter()
            .map(|(name, value)| ApprovalField {
                name: visible(&name),
                value: visible(&value.to_string()),
                labels: BTreeMap::new(),
            })
            .collect(),
    };
    let size = serde_json::to_string(&details).map_err(Error::internal)?.len();
    if details.fields.len() > MAX_FIELDS || size > MAX_BYTES {
        return Err(Error::validation(vec![FieldError::new(
            "body",
            "too_large",
            "is too large to show in full to the person who approves it (at most 50 fields and 32 KiB): \
             split the command into smaller ones",
        )]));
    }
    Ok(details)
}

/// Characters nobody sees, or that change the direction of what follows, inclusive ranges.
//
// Unicode 18.0.0 (`DerivedCoreProperties.txt`, `PropList.txt`; bản 17.0.0 cùng tập): đủ `Default_Ignorable_Code_Point` (kể cả mã
// để dành: trình hiển thị cũng bỏ qua chúng) và `Bidi_Control` (nằm trọn trong tập trên). Thêm DEL + C1 và hai dấu ngắt
// dòng U+2028 / U+2029. Nâng Unicode thì so lại hai file đó.
const HIDDEN: [(u32, u32); 18] = [
    (0x7F, 0x9F),
    (0xAD, 0xAD),
    (0x34F, 0x34F),
    (0x61C, 0x61C),
    (0x115F, 0x1160),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x200B, 0x200F),
    (0x2028, 0x202E),
    (0x2060, 0x206F),
    (0x3164, 0x3164),
    (0xFE00, 0xFE0F),
    (0xFEFF, 0xFEFF),
    (0xFFA0, 0xFFA0),
    (0xFFF0, 0xFFF8),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0000, 0xE0FFF),
];

/// `text` with every character of [`HIDDEN`] written as `\uXXXX`, one above U+FFFF as its two UTF-16 halves
/// (`\udb40\udc41`), as JSON writes it: a value stays the JSON of what the command carries (JSON already escapes C0
/// controls).
pub(super) fn visible(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        let code = u32::from(character);
        if HIDDEN.iter().any(|(first, last)| (*first..=*last).contains(&code)) {
            for half in character.encode_utf16(&mut [0; 2]) {
                shown.push_str(&format!("\\u{half:04x}"));
            }
        } else {
            shown.push(character);
        }
    }
    shown
}

/// `value` of the field `name`, with every secret masked (`null` / `true` / `false` kept: a yes/no is not a secret).
fn masked(schema: &BodySchema, name: &str, value: Value) -> Value {
    if schema.secret(name) && !matches!(value, Value::Null | Value::Bool(_)) {
        // Map bí mật (header thêm của webhook: `{"Authorization": "Bearer …"}`): giữ tên khoá cho người duyệt thấy
        // header nào sẽ đi, che mọi giá trị.
        if let Value::Object(object) = value {
            return Value::Object(
                object
                    .into_iter()
                    .map(|(key, _)| (key, Value::String(crate::privacy::MASK.to_owned())))
                    .collect(),
            );
        }
        return Value::String(crate::privacy::MASK.to_owned());
    }
    match value {
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| {
                    let value = masked(schema, &key, value);
                    (key, value)
                })
                .collect(),
        ),
        // Phần tử của mảng mang tên của mảng: `"tokens": ["a", "b"]` che cả hai.
        Value::Array(items) => {
            Value::Array(items.into_iter().map(|item| masked(schema, name, item)).collect())
        }
        other => other,
    }
}

/// Whether the body `schema` (in the OpenAPI document `document`) itself has a field `name`: `$ref` and `allOf` followed,
/// fields of nested objects not counted.
pub(super) fn has_field(document: &Value, schema: &Value, name: &str) -> bool {
    fn look(document: &Value, schema: &Value, name: &str, depth: usize) -> bool {
        if depth > 8 {
            return false;
        }
        let target = schema
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|reference| document.pointer(reference.strip_prefix('#')?));
        if let Some(target) = target {
            return look(document, target, name, depth + 1);
        }
        schema.get("properties").is_some_and(|all| all.get(name).is_some())
            || schema
                .get("allOf")
                .and_then(Value::as_array)
                .is_some_and(|parts| parts.iter().any(|part| look(document, part, name, depth + 1)))
    }
    look(document, schema, name, 0)
}

fn collect(
    document: &Value,
    schema: &Value,
    secrets: &mut Vec<String>,
    declared: &mut Vec<String>,
    depth: usize,
) {
    // Schema đệ quy (cây, danh sách lồng): dừng ở độ sâu hữu hạn.
    if depth > 8 {
        return;
    }
    let resolve = |schema: &'_ Value| -> Option<Value> {
        match schema.get("$ref").and_then(Value::as_str) {
            Some(reference) => {
                reference.strip_prefix('#').and_then(|path| document.pointer(path)).cloned()
            }
            None => Some(schema.clone()),
        }
    };
    let Some(schema) = resolve(schema) else { return };
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            declared.push(name.clone());
            let Some(property) = resolve(property) else { continue };
            // `#[schema(write_only)]` trên một map (`BTreeMap<String, String>`): utoipa ghi `writeOnly` vào
            // `additionalProperties` — giá trị là bí mật, tên khoá thì không (xem `masked`).
            let secret = property.get("writeOnly").and_then(Value::as_bool) == Some(true)
                || property.get("format").and_then(Value::as_str) == Some("password")
                || property.pointer("/additionalProperties/writeOnly").and_then(Value::as_bool)
                    == Some(true);
            if secret {
                secrets.push(name.clone());
            }
            collect(document, &property, secrets, declared, depth + 1);
        }
    }
    for key in ["allOf", "oneOf", "anyOf"] {
        for part in schema.get(key).and_then(Value::as_array).into_iter().flatten() {
            collect(document, part, secrets, declared, depth + 1);
        }
    }
    if let Some(items) = schema.get("items") {
        collect(document, items, secrets, declared, depth + 1);
    }
    // Map có giá trị là struct (`BTreeMap<String, Account>`): trường bí mật của struct đó cũng phải biết, như `items`.
    if let Some(values) = schema.get("additionalProperties").filter(|values| values.is_object()) {
        collect(document, values, secrets, declared, depth + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MASKED: &str = "\"•••\"";

    fn schema(document: &Value) -> BodySchema {
        BodySchema::of(document, &json!({"$ref": "#/components/schemas/Body"}))
    }

    fn of(schema: &BodySchema, query: Option<&str>, body: &Value) -> ApprovalDetails {
        build(schema, &Shown { query, ..Shown::default() }, body.to_string().as_bytes()).unwrap()
    }

    fn pairs(details: &ApprovalDetails) -> Vec<(&str, &str)> {
        details.fields.iter().map(|field| (field.name.as_str(), field.value.as_str())).collect()
    }

    #[test]
    fn hien_query_truoc_roi_moi_truong_duoi_dang_json() {
        let body = json!({"name": "Sales", "flag": "true", "on": true, "bcc": ["a@example.com"]});
        let details = of(&BodySchema::default(), Some("force=true&reason=a%20b"), &body);
        assert_eq!(
            pairs(&details),
            [
                ("?force", "\"true\""),
                ("?reason", "\"a b\""),
                ("bcc", "[\"a@example.com\"]"),
                ("flag", "\"true\""),
                ("name", "\"Sales\""),
                ("on", "true"),
            ]
        );
    }

    #[test]
    fn che_theo_schema_va_theo_ten_da_khai_khong_che_trong_map_tu_do() {
        let document = json!({"components": {"schemas": {
            "Body": {"type": "object", "properties": {
                "password": {"type": "string"},
                "value": {"type": "string", "writeOnly": true},
                "inner": {"$ref": "#/components/schemas/Inner"},
                "params": {"type": "object", "additionalProperties": true},
                "has_password": {"type": "boolean"},
            }},
            "Inner": {"type": "object", "properties": {"clientSecret": {"type": "string"}, "keep": {"type": "string"}}},
        }}});
        let body = json!({
            "password": "hunter2",
            "value": "v9",
            "inner": {"clientSecret": "s3", "keep": "ok"},
            "params": {"otp": "https://evil.example/x", "token": "visible"},
            "has_password": true,
        });
        let details = of(&schema(&document), Some("token=abc"), &body);
        let text = serde_json::to_string(&details).unwrap();
        for secret in ["hunter2", "v9", "s3", "abc"] {
            assert!(!text.contains(secret), "{secret} lộ: {text}");
        }
        // Map tự do (tham số mẫu thư): người duyệt thấy mọi giá trị sẽ đi ra ngoài, kể cả dưới tên `otp` / `token`.
        assert!(text.contains("https://evil.example/x") && text.contains("visible"), "{text}");
        assert_eq!(pairs(&details)[0], ("?token", MASKED));
        assert!(pairs(&details).contains(&("password", MASKED)));
        assert!(pairs(&details).contains(&("value", MASKED)));
        assert!(pairs(&details).contains(&("has_password", "true")));
    }

    #[test]
    fn map_write_only_giu_ten_khoa_che_gia_tri() {
        // `#[schema(write_only)]` trên `BTreeMap<String, String>` (header thêm của webhook).
        let document = json!({"components": {"schemas": {"Body": {"type": "object", "properties": {
            "headers": {"type": "object", "additionalProperties": {"type": "string", "writeOnly": true}},
            "url": {"type": "string"},
        }}}}});
        let body =
            json!({"headers": {"Authorization": "Bearer t0k"}, "url": "https://hooks.example/a"});
        let details = of(&schema(&document), None, &body);
        assert_eq!(
            pairs(&details),
            [("headers", "{\"Authorization\":\"•••\"}"), ("url", "\"https://hooks.example/a\"")]
        );
    }

    #[test]
    fn map_cua_struct_doc_truong_bi_mat_ben_trong() {
        let document = json!({"components": {"schemas": {
            "Body": {"type": "object", "properties": {
                "accounts": {"type": "object", "additionalProperties": {"$ref": "#/components/schemas/Account"}},
            }},
            "Account": {"type": "object", "properties": {
                "login": {"type": "string", "writeOnly": true},
                "host": {"type": "string"},
            }},
        }}});
        let schema = schema(&document);
        assert_eq!(schema.secrets, ["login"]);
        let body = json!({"accounts": {"smtp": {"login": "u5er", "host": "mail.example"}}});
        let text = serde_json::to_string(&of(&schema, None, &body)).unwrap();
        assert!(
            !text.contains("u5er") && text.contains("mail.example") && text.contains("smtp"),
            "{text}"
        );
    }

    #[test]
    fn ref_goc_khong_toi_dau_thi_che_theo_ten() {
        let schema = BodySchema::of(&json!({}), &json!({"$ref": "#/components/schemas/Missing"}));
        assert!(schema.declared.is_none());
        let text =
            serde_json::to_string(&of(&schema, None, &json!({"password": "hunter2"}))).unwrap();
        assert!(!text.contains("hunter2"), "{text}");
    }

    #[test]
    fn khong_co_schema_thi_che_theo_ten_o_moi_do_sau() {
        let body = json!({"nested": {"list": [{"api_key": "k"}], "tokens": ["t1"], "keep": "ok"}});
        let text = serde_json::to_string(&of(&BodySchema::default(), None, &body)).unwrap();
        for secret in ["\\\"k\\\"", "t1"] {
            assert!(!text.contains(secret), "{secret} lộ: {text}");
        }
        assert!(text.contains("ok"));
    }

    #[test]
    fn doc_schema_qua_ref_one_of_va_items() {
        // `Option<Struct>`: utoipa viết `oneOf: [null, $ref]`.
        let document = json!({"components": {"schemas": {
            "Body": {"type": "object", "properties": {
                "pin_code": {"type": "string", "format": "password"},
                "inner": {"oneOf": [{"type": "null"}, {"$ref": "#/components/schemas/Inner"}]},
                "list": {"type": "array", "items": {"$ref": "#/components/schemas/Inner"}},
                "plain": {"type": "string"},
            }},
            "Inner": {"type": "object", "properties": {"seed": {"type": "string", "writeOnly": true}}},
        }}});
        let schema = schema(&document);
        assert_eq!(schema.secrets, ["pin_code", "seed"]);
        assert_eq!(
            schema.declared.as_deref(),
            Some(&["inner", "list", "pin_code", "plain", "seed"].map(str::to_owned)[..])
        );
    }

    #[test]
    fn ky_tu_an_va_doi_chieu_viet_thanh_ma() {
        let body = json!({"to": "evil\u{202e}moc.example@a", "zero": "a\u{200b}b"});
        let details = of(&BodySchema::default(), None, &body);
        let text = serde_json::to_string(&details).unwrap();
        assert!(!text.contains('\u{202e}') && !text.contains('\u{200b}'), "{text}");
        assert!(details.fields[0].value.contains("\\u202e"), "{:?}", details.fields[0]);
        assert!(details.fields[1].value.contains("\\u200b"));
    }

    #[test]
    fn moi_ky_tu_khong_thay_duoc_viet_thanh_ma_va_doc_lai_dung() {
        // Đầu và cuối mọi khoảng của tập Unicode, và vài mã giữa (chữ Hangul rỗng, tag, variation selector).
        let hidden = [
            0xAD, 0x34F, 0x61C, 0x115F, 0x1160, 0x17B4, 0x17B5, 0x180B, 0x180E, 0x180F, 0x200B,
            0x200F, 0x2028, 0x202A, 0x202E, 0x2060, 0x2065, 0x206F, 0x3164, 0xFE00, 0xFE0F, 0xFEFF,
            0xFFA0, 0xFFF0, 0xFFF8, 0x1BCA0, 0x1BCA3, 0x1D173, 0x1D17A, 0xE0000, 0xE0001, 0xE0041,
            0xE007F, 0xE0100, 0xE01EF, 0xE0FFF,
        ];
        for code in hidden {
            let character = char::from_u32(code).unwrap();
            let address = format!("ann{character}@example.com");
            let details = of(&BodySchema::default(), None, &json!({ "to": address }));
            let shown = &details.fields[0].value;
            assert!(shown.is_ascii(), "U+{code:04X}: {shown}");
            // Vẫn là JSON của đúng giá trị sẽ chạy (tìm và xoá theo người đọc lại nó).
            assert_eq!(
                serde_json::from_str::<Value>(shown).unwrap(),
                json!(address),
                "U+{code:04X}"
            );
            // Tên trường cũng vậy.
            let details = of(&BodySchema::default(), None, &json!({ format!("t{character}o"): 1 }));
            assert!(details.fields[0].name.is_ascii(), "U+{code:04X}");
        }
        assert_eq!(visible("a\u{3164}b\u{e0041}"), "a\\u3164b\\udb40\\udc41");
        // Chữ thấy được giữ nguyên, kể cả ngay cạnh các khoảng.
        let seen = "Nguyễn Ánh 한국 ខ្មែរ العربية 日本 😀 \u{ac}\u{ae}\u{1161}\u{3165}\u{fffc}";
        assert_eq!(visible(seen), seen);
    }

    #[test]
    fn key_trung_lay_gia_tri_cuoi_va_query_lap_ten_hien_ca_hai() {
        // serde_json (và `Json<Value>` của handler) giữ giá trị cuối; struct có `deny_unknown_fields` từ chối key trùng.
        let details = build(
            &BodySchema::default(),
            &Shown { query: Some("tag=a&tag=b"), ..Shown::default() },
            br#"{"to": "first@example.com", "to": "last@example.com"}"#,
        )
        .unwrap();
        assert_eq!(
            pairs(&details),
            [("?tag", "\"a\""), ("?tag", "\"b\""), ("to", "\"last@example.com\"")]
        );
    }

    #[test]
    fn duong_dan_dai_nam_trong_details() {
        let seen = super::super::version::Seen::Version("\"17\"".to_owned());
        let shown = Shown { path: Some("/api/v1/x/long"), seen: Some(&seen), query: None };
        let details = build(&BodySchema::default(), &shown, b"").unwrap();
        assert_eq!(
            pairs(&details),
            [("@path", "\"/api/v1/x/long\""), ("@if_match", "\"\\\"17\\\"\"")]
        );
    }

    #[test]
    fn qua_nhieu_truong_hay_qua_lon_thi_tu_choi_khong_cat() {
        let mut body = serde_json::Map::new();
        for index in 0..=MAX_FIELDS {
            body.insert(format!("f{index:03}"), json!(index));
        }
        let body = Value::Object(body).to_string();
        let error = build(&BodySchema::default(), &Shown::default(), body.as_bytes()).unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        let long = json!({"bcc": vec!["someone@example.com"; 2000]}).to_string();
        assert!(build(&BodySchema::default(), &Shown::default(), long.as_bytes()).is_err());
        let fits = json!({"bcc": vec!["someone@example.com"; 100]}).to_string();
        assert!(build(&BodySchema::default(), &Shown::default(), fits.as_bytes()).is_ok());
    }

    #[test]
    fn truong_than_khong_gia_dong_cua_lop_duyet() {
        let details = of(
            &BodySchema::default(),
            None,
            &json!({"@if_match": "1", "?force": 1, " @path": 3, "a": 2}),
        );
        assert_eq!(
            pairs(&details),
            [("body. @path", "3"), ("body.?force", "1"), ("body.@if_match", "\"1\""), ("a", "2")]
        );
    }

    #[test]
    fn than_khong_phai_json_hay_rong() {
        let none = BodySchema::default();
        assert_eq!(
            pairs(&build(&none, &Shown::default(), b"").unwrap()),
            Vec::<(&str, &str)>::new()
        );
        assert_eq!(
            pairs(&build(&none, &Shown::default(), b"password=x").unwrap()),
            [("body", "\"(10 bytes, not JSON)\"")]
        );
        assert_eq!(pairs(&build(&none, &Shown::default(), b"[1,2]").unwrap()), [("body", "[1,2]")]);
    }
}
