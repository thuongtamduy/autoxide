//! What an agent's command asks, for the person who decides: every field of its query and body, read from the very
//! bytes whose hash the approval is bound to.
//!
//! Every query parameter is shown first, then every top-level field of the body: nothing the command carries is left
//! out, so nothing runs that the person did not see. A secret is masked (`•••`) at any depth: a field the request
//! schema marks `writeOnly` or `format: password`, or one named like a password, token, API key or card (see
//! `mcp::sensitive_name`, a safety net). A masked value is what the person cannot check. Nothing is cut either: a
//! command with more than [`MAX_FIELDS`] fields, or whose details exceed [`MAX_BYTES`], is refused (422) — the agent
//! splits it.
//
// Vì sao dựng ở lớp duyệt từ chính byte đã băm (không để handler tự khai bằng hàm): lớp duyệt chạy TRƯỚC handler, và
// lệnh chỉ chạy lại được với đúng byte đó (`body_hash`) — tóm tắt không thể lệch với lệnh sẽ chạy.
//
// Vì sao hiện MỌI trường (không cho endpoint chọn trường): trường không hiện vẫn chạy mà người duyệt không thấy — tên
// khai sai, `alias`, struct không `deny_unknown_fields` đều thành chỗ giấu. Vì sao từ chối thay vì cắt: phần bị cắt là
// phần người duyệt không thấy mà lệnh vẫn chạy (agent nhồi trường rác, danh sách bcc dài hơn chỗ cắt).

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
    /// Every query parameter, then the body fields shown, complete (never cut).
    pub fields: Vec<ApprovalField>,
}

/// One field of the command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ApprovalField)]
pub(crate) struct ApprovalField {
    /// A query parameter (`?force`), or a body field (`cc`).
    #[schema(example = "bcc")]
    pub name: String,
    /// The value: text as is, anything else as compact JSON. A secret (a field named like a password, token, key or
    /// card, at any depth) reads `•••`.
    #[schema(example = "[\"audit@example.com\"]")]
    pub value: String,
}

/// The details of the command whose query is `query` (without `?`) and body `body`; `secrets`: the field names the
/// request schema marks secret. Too many fields or too large: a validation error.
pub(super) fn build(
    secrets: &[String],
    query: Option<&str>,
    body: &[u8],
) -> Result<ApprovalDetails, Error> {
    let masked = |name: &str, value: Value| masked(secrets, name, value);
    let mut fields: Vec<(String, Value)> = Vec::new();
    for (name, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        let value = masked(&name, Value::String(value.into_owned()));
        fields.push((format!("?{name}"), value));
    }
    if !body.iter().all(u8::is_ascii_whitespace) {
        match serde_json::from_slice::<Value>(body) {
            Ok(Value::Object(object)) => {
                for (name, value) in object {
                    let value = masked(&name, value);
                    fields.push((name, value));
                }
            }
            Ok(other) => fields.push(("body".to_owned(), masked("body", other))),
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
            .map(|(name, value)| {
                let value = match value {
                    Value::String(text) => text,
                    other => other.to_string(),
                };
                ApprovalField { name, value }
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

/// `value` of the field `name`, with every secret masked (`null` / `true` / `false` kept: a yes/no is not a secret).
fn masked(secrets: &[String], name: &str, value: Value) -> Value {
    let secret = crate::mcp::sensitive_name(name) || secrets.iter().any(|secret| secret == name);
    if secret && !matches!(value, Value::Null | Value::Bool(_)) {
        return Value::String(crate::privacy::MASK.to_owned());
    }
    match value {
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| {
                    let value = masked(secrets, &key, value);
                    (key, value)
                })
                .collect(),
        ),
        // Phần tử của mảng mang tên của mảng: `"tokens": ["a", "b"]` che cả hai.
        Value::Array(items) => {
            Value::Array(items.into_iter().map(|item| masked(secrets, name, item)).collect())
        }
        other => other,
    }
}

/// Names of the fields the JSON schema `schema` (a part of the OpenAPI document `document`) marks secret —
/// `writeOnly: true` or `format: password` — at any depth (`$ref`, `allOf` / `oneOf` / `anyOf`, `items` followed).
pub(super) fn secret_fields(document: &Value, schema: &Value) -> Vec<String> {
    let mut found = Vec::new();
    collect(document, schema, &mut found, 0);
    found.sort();
    found.dedup();
    found
}

fn collect(document: &Value, schema: &Value, found: &mut Vec<String>, depth: usize) {
    // Schema đệ quy (cây, danh sách lồng): dừng ở độ sâu hữu hạn.
    if depth > 8 {
        return;
    }
    let schema = match schema.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            match reference.strip_prefix('#').and_then(|path| document.pointer(path)) {
                Some(target) => target,
                None => return,
            }
        }
        None => schema,
    };
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            let property = match property.get("$ref").and_then(Value::as_str) {
                Some(reference) => reference
                    .strip_prefix('#')
                    .and_then(|path| document.pointer(path))
                    .unwrap_or(property),
                None => property,
            };
            let secret = property.get("writeOnly").and_then(Value::as_bool) == Some(true)
                || property.get("format").and_then(Value::as_str) == Some("password");
            if secret {
                found.push(name.clone());
            }
            collect(document, property, found, depth + 1);
        }
    }
    for key in ["allOf", "oneOf", "anyOf"] {
        for part in schema.get(key).and_then(Value::as_array).into_iter().flatten() {
            collect(document, part, found, depth + 1);
        }
    }
    if let Some(items) = schema.get("items") {
        collect(document, items, found, depth + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(secrets: &[&str], query: Option<&str>, body: &Value) -> ApprovalDetails {
        let secrets: Vec<String> = secrets.iter().map(|name| (*name).to_owned()).collect();
        build(&secrets, query, body.to_string().as_bytes()).unwrap()
    }

    fn pairs(details: &ApprovalDetails) -> Vec<(&str, &str)> {
        details.fields.iter().map(|field| (field.name.as_str(), field.value.as_str())).collect()
    }

    #[test]
    fn hien_query_truoc_roi_moi_truong_cua_than() {
        let details = of(
            &[],
            Some("force=true&reason=a%20b"),
            &json!({"name": "Sales", "bcc": ["a@example.com"]}),
        );
        assert_eq!(
            pairs(&details),
            [
                ("?force", "true"),
                ("?reason", "a b"),
                ("bcc", "[\"a@example.com\"]"),
                ("name", "Sales")
            ]
        );
    }

    #[test]
    fn che_bi_mat_theo_ten_va_theo_schema_o_moi_do_sau() {
        let body = json!({
            "password": "hunter2",
            "nested": {"clientSecret": "s3", "list": [{"api_key": "k"}], "tokens": ["t1"], "value": "v9", "keep": "ok"},
            "has_password": true,
        });
        let details = of(&["value"], Some("token=abc"), &body);
        let text = serde_json::to_string(&details).unwrap();
        for secret in ["hunter2", "s3", "\"k\"", "abc", "t1", "v9"] {
            assert!(!text.contains(secret), "{secret} lộ: {text}");
        }
        assert_eq!(pairs(&details)[0], ("?token", crate::privacy::MASK));
        assert_eq!(pairs(&details)[1], ("has_password", "true"));
        assert!(details.fields[2].value.contains("ok"));
    }

    #[test]
    fn doc_truong_bi_mat_tu_schema_qua_ref() {
        let document = json!({"components": {"schemas": {
            "Body": {"type": "object", "properties": {
                "value": {"type": "string", "writeOnly": true},
                "pin_code": {"type": "string", "format": "password"},
                "inner": {"$ref": "#/components/schemas/Inner"},
                "plain": {"type": "string"},
            }},
            "Inner": {"type": "object", "properties": {"seed": {"type": "string", "writeOnly": true}}},
        }}});
        let schema = json!({"$ref": "#/components/schemas/Body"});
        assert_eq!(secret_fields(&document, &schema), ["pin_code", "seed", "value"]);
    }

    #[test]
    fn qua_nhieu_truong_hay_qua_lon_thi_tu_choi_khong_cat() {
        let mut body = serde_json::Map::new();
        for index in 0..=MAX_FIELDS {
            body.insert(format!("f{index:03}"), json!(index));
        }
        let body = Value::Object(body).to_string();
        let error = build(&[], None, body.as_bytes()).unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        let long = json!({"bcc": vec!["someone@example.com"; 2000]}).to_string();
        assert!(build(&[], None, long.as_bytes()).is_err());
        let fits = json!({"bcc": vec!["someone@example.com"; 100]}).to_string();
        assert!(build(&[], None, fits.as_bytes()).is_ok());
    }

    #[test]
    fn than_khong_phai_json_hay_rong() {
        assert_eq!(pairs(&build(&[], None, b"").unwrap()), Vec::<(&str, &str)>::new());
        assert_eq!(
            pairs(&build(&[], None, b"password=x").unwrap()),
            [("body", "(10 bytes, not JSON)")]
        );
        assert_eq!(pairs(&build(&[], None, b"[1,2]").unwrap()), [("body", "[1,2]")]);
    }
}
