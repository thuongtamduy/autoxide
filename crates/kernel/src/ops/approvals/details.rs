//! What an agent's command asks, for the person who decides: the fields of its query and body, read from the very
//! bytes whose hash the approval is bound to.
//!
//! A command declares which body fields matter with `approval_shows = ["to", "cc", …]` on `#[endpoint]` (OpenAPI
//! extension `x-approval-shows`); without it every top-level field of the body is shown. Query parameters are always
//! shown, first. A field whose name looks like a secret (password, token, key, card…) is masked at any depth. Nothing
//! is cut or left out: a command with more than [`MAX_FIELDS`] fields to show, or whose details exceed [`MAX_BYTES`],
//! is refused (422) — the agent splits it.
//
// Vì sao dựng ở lớp duyệt từ chính byte đã băm (không để handler tự khai bằng hàm): lớp duyệt chạy TRƯỚC handler, và
// lệnh chỉ chạy lại được với đúng byte đó (`body_hash`) — tóm tắt không thể lệch với lệnh sẽ chạy. Khai bằng danh sách
// tên trường (không phải hàm) đi được qua OpenAPI, nên không cần đăng ký gì thêm lúc khởi động.
//
// Vì sao từ chối thay vì cắt: phần bị cắt / bỏ là phần người duyệt không thấy mà lệnh vẫn chạy (agent nhồi 30 trường
// rác trước trường thật, hay danh sách bcc dài hơn chỗ cắt). Giới hạn đủ rộng cho lệnh thật, và giữ dòng trong database
// nhỏ.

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

/// The details of the command whose query is `query` (without `?`) and body `body`; `shows`: the body fields the
/// command declares (`None`: every top-level field). Too many fields or too large: a validation error.
pub(super) fn build(
    shows: Option<&[String]>,
    query: Option<&str>,
    body: &[u8],
) -> Result<ApprovalDetails, Error> {
    let mut fields: Vec<(String, Value)> = Vec::new();
    for (name, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        let value = masked(&name, Value::String(value.into_owned()));
        fields.push((format!("?{name}"), value));
    }
    if !body.iter().all(u8::is_ascii_whitespace) {
        match serde_json::from_slice::<Value>(body) {
            Ok(Value::Object(object)) => match shows {
                Some(names) => {
                    for name in names {
                        if let Some(value) = object.get(name) {
                            fields.push((name.clone(), masked(name, value.clone())));
                        }
                    }
                }
                None => {
                    for (name, value) in object {
                        let value = masked(&name, value);
                        fields.push((name, value));
                    }
                }
            },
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
fn masked(name: &str, value: Value) -> Value {
    if crate::mcp::sensitive_name(name) && !matches!(value, Value::Null | Value::Bool(_)) {
        return Value::String(crate::privacy::MASK.to_owned());
    }
    match value {
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| {
                    let value = masked(&key, value);
                    (key, value)
                })
                .collect(),
        ),
        // Phần tử của mảng mang tên của mảng: `"tokens": ["a", "b"]` che cả hai.
        Value::Array(items) => {
            Value::Array(items.into_iter().map(|item| masked(name, item)).collect())
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(shows: Option<&[&str]>, query: Option<&str>, body: &Value) -> ApprovalDetails {
        let shows: Option<Vec<String>> =
            shows.map(|names| names.iter().map(|name| (*name).to_owned()).collect());
        build(shows.as_deref(), query, body.to_string().as_bytes()).unwrap()
    }

    fn pairs(details: &ApprovalDetails) -> Vec<(&str, &str)> {
        details.fields.iter().map(|field| (field.name.as_str(), field.value.as_str())).collect()
    }

    #[test]
    fn chi_hien_truong_da_khai_theo_thu_tu_khai() {
        let body = json!({"kind": "invoice", "bcc": ["a@example.com"], "params": {"x": 1}, "locale": "vi"});
        let details = of(Some(&["bcc", "kind", "missing"]), None, &body);
        assert_eq!(pairs(&details), [("bcc", "[\"a@example.com\"]"), ("kind", "invoice")]);
    }

    #[test]
    fn khong_khai_thi_hien_query_truoc_roi_moi_truong() {
        let details = of(None, Some("force=true&reason=a%20b"), &json!({"name": "Sales"}));
        assert_eq!(pairs(&details), [("?force", "true"), ("?reason", "a b"), ("name", "Sales")]);
    }

    #[test]
    fn che_bi_mat_o_moi_do_sau_ke_ca_truong_da_khai_va_query() {
        let body = json!({
            "password": "hunter2",
            "nested": {"clientSecret": "s3", "list": [{"api_key": "k"}], "tokens": ["t1"], "keep": "ok"},
            "has_password": true,
        });
        let details = of(Some(&["password", "nested", "has_password"]), Some("token=abc"), &body);
        let text = serde_json::to_string(&details).unwrap();
        for secret in ["hunter2", "s3", "\"k\"", "abc", "t1"] {
            assert!(!text.contains(secret), "{secret} lộ: {text}");
        }
        assert_eq!(details.fields[1].value, crate::privacy::MASK);
        assert!(details.fields[2].value.contains("ok"));
        assert_eq!(details.fields[3].value, "true");
    }

    #[test]
    fn qua_nhieu_truong_hay_qua_lon_thi_tu_choi_khong_cat() {
        let mut body = serde_json::Map::new();
        for index in 0..=MAX_FIELDS {
            body.insert(format!("f{index:03}"), json!(index));
        }
        let body = Value::Object(body).to_string();
        let error = build(None, None, body.as_bytes()).unwrap_err();
        assert_eq!(error.code(), "validation_failed");
        // Đã khai trường: trường thừa không tính.
        let shows = vec!["f001".to_owned()];
        assert_eq!(build(Some(&shows), None, body.as_bytes()).unwrap().fields.len(), 1);
        let long = json!({"bcc": vec!["someone@example.com"; 2000]}).to_string();
        assert!(build(None, None, long.as_bytes()).is_err());
        let fits = json!({"bcc": vec!["someone@example.com"; 100]}).to_string();
        assert!(build(None, None, fits.as_bytes()).is_ok());
    }

    #[test]
    fn than_khong_phai_json_hay_rong() {
        assert_eq!(pairs(&build(None, None, b"").unwrap()), Vec::<(&str, &str)>::new());
        assert_eq!(
            pairs(&build(None, None, b"password=x").unwrap()),
            [("body", "(10 bytes, not JSON)")]
        );
        assert_eq!(pairs(&build(None, None, b"[1,2]").unwrap()), [("body", "[1,2]")]);
    }
}
