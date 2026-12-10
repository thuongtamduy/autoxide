//! Mẫu của MỌI loại event trong sổ event của bản đầy đủ (`docs/events.json`) thoả schema payload của nó.

use serde_json::{Value, json};

use super::sample;

/// Bộ kiểm JSON Schema tối thiểu, đủ cho các từ khoá schema payload dùng; lỗi ghi vào `problems` kèm đường dẫn.
fn check(root: &Value, schema: &Value, value: &Value, path: &str, problems: &mut Vec<String>) {
    let Some(object) = schema.as_object() else { return };
    if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
        let name = reference.strip_prefix("#/$defs/").unwrap();
        return check(root, &root["$defs"][name], value, path, problems);
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(choices) = object.get(key).and_then(Value::as_array) {
            let fits = choices.iter().any(|choice| {
                let mut inner = Vec::new();
                check(root, choice, value, path, &mut inner);
                inner.is_empty()
            });
            if !fits {
                problems.push(format!("{path}: no `{key}` choice fits {value}"));
            }
        }
    }
    for part in object.get("allOf").and_then(Value::as_array).into_iter().flatten() {
        check(root, part, value, path, problems);
    }
    if let Some(values) = object.get("enum").and_then(Value::as_array)
        && !values.contains(value)
    {
        problems.push(format!("{path}: {value} is not in the enum"));
    }
    if let Some(kind) = object.get("type") {
        let kinds: Vec<&str> = match kind {
            Value::String(kind) => vec![kind.as_str()],
            Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        let fits = kinds.iter().any(|kind| match *kind {
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            "null" => value.is_null(),
            _ => true,
        });
        if !fits {
            problems.push(format!("{path}: {value} is not of type {kind}"));
        }
    }
    if let (Some(format), Some(text)) =
        (object.get("format").and_then(Value::as_str), value.as_str())
    {
        let fits = match format {
            "uuid" => uuid::Uuid::parse_str(text).is_ok(),
            "date-time" => {
                serde_json::from_value::<autoxide_kernel::time::Timestamp>(value.clone()).is_ok()
            }
            _ => true,
        };
        if !fits {
            problems.push(format!("{path}: `{text}` is not a {format}"));
        }
    }
    if let (Some(minimum), Some(number)) =
        (object.get("minimum").and_then(Value::as_f64), value.as_f64())
        && number < minimum
    {
        problems.push(format!("{path}: {number} is below {minimum}"));
    }
    if let Some(fields) = value.as_object() {
        for required in object.get("required").and_then(Value::as_array).into_iter().flatten() {
            let name = required.as_str().unwrap();
            if !fields.contains_key(name) {
                problems.push(format!("{path}: `{name}` is missing"));
            }
        }
        let properties = object.get("properties").and_then(Value::as_object);
        for (name, field) in fields {
            match properties.and_then(|properties| properties.get(name)) {
                Some(property) => check(root, property, field, &format!("{path}.{name}"), problems),
                None if object.get("additionalProperties") == Some(&Value::Bool(false)) => {
                    problems.push(format!("{path}: `{name}` is not allowed"));
                }
                None => {}
            }
        }
    }
    if let (Some(items), Some(list)) = (object.get("items"), value.as_array()) {
        for (index, item) in list.iter().enumerate() {
            check(root, items, item, &format!("{path}[{index}]"), problems);
        }
    }
}

#[test]
fn mau_cua_moi_event_dung_schema() {
    let catalog: Value =
        serde_json::from_str(include_str!("../../../../../docs/events.json")).unwrap();
    let events = catalog["events"].as_array().unwrap();
    assert!(events.len() > 50, "{}", events.len());
    let mut problems = Vec::new();
    for event in events {
        let schema = &event["payload"];
        if schema.is_null() {
            continue;
        }
        let example = sample(schema, schema, 0);
        check(schema, schema, &example, event["name"].as_str().unwrap(), &mut problems);
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn mau_theo_kieu_dinh_dang_va_tham_chieu() {
    let schema = json!({
        "type": "object",
        "required": ["id"],
        "properties": {
            "id": {"type": "string", "format": "uuid"},
            "at": {"type": ["string", "null"], "format": "date-time"},
            "count": {"type": "integer", "minimum": 1},
            "kind": {"type": "string", "enum": ["a", "b"]},
            "named": {"type": "string", "example": "auth.user_created"},
            "child": {"oneOf": [{"type": "null"}, {"$ref": "#/$defs/Child"}]},
            "tags": {"type": "array", "items": {"type": "string"}},
        },
        "$defs": {"Child": {"type": "object", "properties": {"ok": {"type": "boolean"}}}},
    });
    assert_eq!(
        sample(&schema, &schema, 0),
        json!({
            "id": "0193e3a4-7b1c-7f00-9a51-6f2b8c0d4e11",
            "at": "2026-01-15T09:30:00Z",
            "count": 1,
            "kind": "a",
            "named": "auth.user_created",
            "child": {"ok": false},
            "tags": ["string"],
        })
    );
    // Kiểu tự tham chiếu: dừng ở độ sâu tối đa, không lặp mãi.
    let tree = json!({"$ref": "#/$defs/Node", "$defs": {"Node": {"type": "object", "properties": {"child": {"$ref": "#/$defs/Node"}}}}});
    assert!(sample(&tree, &tree, 0).is_object());
}
