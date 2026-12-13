//! Lưới chặn lâu dài cho nhóm route KHÔNG `no-store` (`plain_routes`): lớp idempotency lưu response của nhóm này để
//! trả lại khi gửi lại cùng `Idempotency-Key`, nên response 2xx của nó không được chứa secret. Test duyệt OpenAPI của
//! nhóm: mọi trường (kể cả lồng, qua `$ref`) của thân response 2xx có tên kiểu bí mật thì đỏ — trừ [`ALLOWED`] có lý
//! do. Ai thêm secret vào nhóm này phải chuyển route sang nhóm `no_store` (`secret_routes`).

use std::collections::BTreeSet;

use serde_json::Value;

/// Mảnh tên trường coi là bí mật (so chữ thường).
const SECRET_PARTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "key",
    "code",
    "recovery",
    "otpauth",
    "credential",
    "hash",
    "salt",
    "private",
];

/// `Schema.field` được miễn, kèm lý do.
const ALLOWED: &[(&str, &str)] = &[];

fn secret_name(field: &str) -> bool {
    let field = field.to_ascii_lowercase();
    SECRET_PARTS.iter().any(|part| field.contains(part))
}

fn is_boolean(schema: &Value) -> bool {
    match schema.get("type") {
        Some(Value::String(kind)) => kind == "boolean",
        Some(Value::Array(kinds)) => kinds.iter().all(|kind| kind == "boolean" || kind == "null"),
        _ => false,
    }
}

// Đi qua schema `schema` (nhãn `label`): mọi thuộc tính, qua `$ref` (mỗi schema một lần), `allOf` / `oneOf` / `anyOf`,
// `items`, `additionalProperties`, object lồng inline.
fn walk(
    document: &Value,
    schema: &Value,
    label: &str,
    seen: &mut BTreeSet<String>,
    found: &mut BTreeSet<String>,
) {
    if let Some(name) = schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|path| path.strip_prefix("#/components/schemas/"))
    {
        if seen.insert(name.to_owned())
            && let Some(target) = document.pointer(&format!("/components/schemas/{name}"))
        {
            walk(document, target, name, seen, found);
        }
        return;
    }
    for key in ["allOf", "oneOf", "anyOf"] {
        for part in schema.get(key).and_then(Value::as_array).into_iter().flatten() {
            walk(document, part, label, seen, found);
        }
    }
    for key in ["items", "additionalProperties"] {
        if let Some(inner) = schema.get(key).filter(|inner| inner.is_object()) {
            walk(document, inner, label, seen, found);
        }
    }
    for (field, property) in
        schema.get("properties").and_then(Value::as_object).into_iter().flatten()
    {
        // Cờ có / không (`has_password`) không phải secret.
        if secret_name(field) && !is_boolean(property) {
            found.insert(format!("{label}.{field}"));
        }
        walk(document, property, &format!("{label}.{field}"), seen, found);
    }
}

// `Schema.field` tên kiểu bí mật trong thân response 2xx của mọi route trong `document`.
fn secret_fields(document: &Value) -> BTreeSet<String> {
    let (mut seen, mut found) = (BTreeSet::new(), BTreeSet::new());
    for item in document.get("paths").and_then(Value::as_object).into_iter().flatten() {
        for operation in item.1.as_object().into_iter().flatten().map(|(_, operation)| operation) {
            let responses = operation.get("responses").and_then(Value::as_object);
            for (status, response) in responses.into_iter().flatten() {
                if !status.starts_with('2') {
                    continue;
                }
                let content = response.get("content").and_then(Value::as_object);
                for media in content.into_iter().flatten().map(|(_, media)| media) {
                    if let Some(schema) = media.get("schema") {
                        walk(document, schema, "body", &mut seen, &mut found);
                    }
                }
            }
        }
    }
    found
}

#[test]
fn plain_routes_return_no_secret() {
    let document = serde_json::to_value(super::plain_routes().openapi()).unwrap();
    assert!(
        document.get("paths").and_then(Value::as_object).is_some_and(|paths| paths.len() > 10),
        "OpenAPI của nhóm không no-store phải có route"
    );
    let found = secret_fields(&document);
    let leaking: Vec<&String> = found
        .iter()
        .filter(|found| !ALLOWED.iter().any(|(allowed, _)| allowed == &found.as_str()))
        .collect();
    assert!(
        leaking.is_empty(),
        "response 2xx của route KHÔNG no-store (lớp idempotency lưu lại) có trường tên kiểu bí mật: {leaking:?} — \
         chuyển route sang `secret_routes` (modules/auth/src/http/mod.rs), hay miễn có lý do ở ALLOWED"
    );
    // Dòng miễn không còn khớp thì xoá (danh sách chỉ giảm).
    let stale: Vec<&str> = ALLOWED
        .iter()
        .map(|(allowed, _)| *allowed)
        .filter(|allowed| !found.contains(*allowed))
        .collect();
    assert!(stale.is_empty(), "dòng miễn không còn khớp, xoá khỏi ALLOWED: {stale:?}");
}

#[test]
fn bat_truong_bi_mat_trong_response_2xx() {
    let document = serde_json::json!({
        "paths": {"/x": {"post": {"responses": {
            "201": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Made"}}}},
            "400": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Problem"}}}}
        }}}},
        "components": {"schemas": {
            "Made": {"properties": {"id": {}, "inner": {"type": "array", "items": {"$ref": "#/components/schemas/Inner"}}}},
            "Inner": {"properties": {"refresh_token": {}, "name": {}, "has_password": {"type": "boolean"}}},
            "Problem": {"properties": {"secret": {}}}
        }}
    });
    let found: Vec<String> = secret_fields(&document).into_iter().collect();
    assert_eq!(found, vec!["Inner.refresh_token".to_owned()]);
}
