//! Lists EVERY field of a JSON body that has the wrong shape (missing, wrong type, wrong format, unknown), by
//! comparing the body with the JSON Schema of its type — the same schema OpenAPI publishes.
//!
//! Serde stops at the first such error, so on its own a client with three mistyped fields would fix them one
//! request at a time. This check runs only after serde has refused the body (the error path): a valid body
//! costs nothing more.

// Chỉ kiểm HÌNH DẠNG (kiểu JSON, định dạng UUID / thời điểm, trường bắt buộc, trường lạ) — đúng thứ serde kiểm.
// Luật giá trị (độ dài, khoảng, định dạng nghiệp vụ) vẫn ở `Validate` và service: không chép ra đây.

use std::collections::HashMap;

use serde_json::{Map, Value};
use utoipa::ToSchema;
use utoipa::openapi::RefOr;
use utoipa::openapi::schema::Schema;

use crate::error::FieldError;

/// Where OpenAPI puts the schema of a named child type.
const REF_PREFIX: &str = "#/components/schemas/";

/// How deep `$ref` chains and nested values are followed (a body's nesting is already bounded by the JSON reader).
const MAX_DEPTH: usize = 128;

/// The shape problems of `body` against the schema of `T`, in the order of the schema's fields. Empty when the
/// schema accepts the body (serde may still refuse it, for a rule the schema does not state).
pub(crate) fn problems<T: ToSchema>(body: &Value) -> Vec<FieldError> {
    let mut nested: Vec<(String, RefOr<Schema>)> = Vec::new();
    T::schemas(&mut nested);
    let defs: HashMap<String, Value> = nested
        .into_iter()
        .map(|(name, schema)| (name, serde_json::to_value(schema).unwrap_or(Value::Null)))
        .collect();
    let root = serde_json::to_value(T::schema()).unwrap_or(Value::Null);
    let mut found = Vec::new();
    Checker { defs: &defs }.check(&root, body, "", false, 0, &mut found);
    // Theo tên trường: thứ tự ổn định, dễ đọc (thuộc tính của schema đã theo bảng chữ cái).
    found.sort_by(|left, right| left.field.cmp(&right.field));
    found
}

struct Checker<'a> {
    defs: &'a HashMap<String, Value>,
}

impl Checker<'_> {
    /// Checks `value` (at `path`) against `schema`, adding one entry per wrong field to `found`. `in_all_of`: the
    /// schema is one part of an `allOf`, whose other parts declare more fields (an unknown field is then judged by
    /// the whole, not by this part).
    fn check(
        &self,
        schema: &Value,
        value: &Value,
        path: &str,
        in_all_of: bool,
        depth: usize,
        found: &mut Vec<FieldError>,
    ) {
        let Some(schema) = schema.as_object() else { return };
        if depth > MAX_DEPTH {
            return;
        }
        if let Some(target) = schema.get("$ref").and_then(Value::as_str) {
            if let Some(resolved) =
                target.strip_prefix(REF_PREFIX).and_then(|name| self.defs.get(name))
            {
                self.check(resolved, value, path, in_all_of, depth + 1, found);
            }
            return;
        }
        if let Some(parts) = schema.get("allOf").and_then(Value::as_array) {
            for part in parts {
                self.check(part, value, path, true, depth + 1, found);
            }
            if !in_all_of
                && let Value::Object(object) = value
                && let Some(known) = self.all_of_fields(parts, depth)
            {
                self.unknown_fields(&known, object, path, found);
            }
        }
        for keyword in ["oneOf", "anyOf"] {
            if let Some(choices) = schema.get(keyword).and_then(Value::as_array) {
                self.one_of(choices, value, path, depth, found);
            }
        }
        if let Some(allowed) = schema.get("type")
            && !type_matches(allowed, value)
        {
            found.push(type_error(path, allowed));
            return;
        }
        match value {
            Value::String(text) => {
                if let Some(problem) = format_problem(schema, text, path) {
                    found.push(problem);
                    return;
                }
            }
            Value::Number(number) => {
                if let Some(problem) = integer_problem(schema, number, path) {
                    found.push(problem);
                    return;
                }
            }
            _ => {}
        }
        if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
            && !allowed.contains(value)
        {
            let names: Vec<String> =
                allowed.iter().map(|item| format!("`{}`", plain(item))).collect();
            found.push(
                FieldError::new(field_name(path), "invalid", "must be one of {allowed}")
                    .with_param("allowed", names.join(", ")),
            );
            return;
        }
        match value {
            Value::Object(object) => self.object(schema, object, path, in_all_of, depth, found),
            Value::Array(items) => {
                if let Some(item_schema) = schema.get("items") {
                    for (index, item) in items.iter().enumerate() {
                        self.check(
                            item_schema,
                            item,
                            &format!("{path}[{index}]"),
                            false,
                            depth + 1,
                            found,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn object(
        &self,
        schema: &Map<String, Value>,
        object: &Map<String, Value>,
        path: &str,
        in_all_of: bool,
        depth: usize,
        found: &mut Vec<FieldError>,
    ) {
        let properties = schema.get("properties").and_then(Value::as_object);
        if let Some(properties) = properties {
            for (name, property) in properties {
                if let Some(item) = object.get(name) {
                    self.check(property, item, &join(path, name), false, depth + 1, found);
                }
            }
        }
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for name in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(name) {
                    found.push(FieldError::new(join(path, name), "required", "is required"));
                }
            }
        }
        match schema.get("additionalProperties") {
            // Thân đóng (`deny_unknown_fields`): trường lạ là lỗi — trừ khi đây là một phần của `allOf` (phần khác
            // có thể khai trường đó; `check` xét trường lạ theo cả khối).
            Some(Value::Bool(false)) if !in_all_of => {
                let known: Vec<&str> = properties
                    .map(|known| known.keys().map(String::as_str).collect())
                    .unwrap_or_default();
                self.unknown_fields(&known, object, path, found);
            }
            // Map (`HashMap<String, T>`): mọi giá trị theo một schema.
            Some(extra @ Value::Object(_)) => {
                for (name, item) in object {
                    if properties.is_some_and(|known| known.contains_key(name)) {
                        continue;
                    }
                    self.check(extra, item, &join(path, name), false, depth + 1, found);
                }
            }
            _ => {}
        }
    }

    fn unknown_fields(
        &self,
        known: &[&str],
        object: &Map<String, Value>,
        path: &str,
        found: &mut Vec<FieldError>,
    ) {
        let expected: Vec<String> = known.iter().map(|name| format!("`{name}`")).collect();
        let expected = if expected.is_empty() { "none".to_owned() } else { expected.join(", ") };
        for name in object.keys() {
            if !known.contains(&name.as_str()) {
                found.push(
                    FieldError::new(
                        join(path, name),
                        "invalid",
                        "is not a field of this request; the fields are {expected}",
                    )
                    .with_param("expected", &expected),
                );
            }
        }
    }

    /// The fields an `allOf` declares when it is closed (one part refuses unknown fields and no part is a map);
    /// `None` when any name is accepted.
    fn all_of_fields<'s>(&'s self, parts: &'s [Value], depth: usize) -> Option<Vec<&'s str>> {
        let mut names = Vec::new();
        let mut closed = false;
        for part in parts {
            let part = self.resolve(part, depth)?;
            match part.get("additionalProperties") {
                Some(Value::Bool(false)) => closed = true,
                // Một phần mở hay là map: mọi tên đều hợp lệ.
                Some(_) => return None,
                None => {}
            }
            if let Some(properties) = part.get("properties").and_then(Value::as_object) {
                names.extend(properties.keys().map(String::as_str));
            }
        }
        closed.then_some(names)
    }

    fn resolve<'s>(&'s self, schema: &'s Value, depth: usize) -> Option<&'s Map<String, Value>> {
        let object = schema.as_object()?;
        match object.get("$ref").and_then(Value::as_str) {
            Some(target) if depth < MAX_DEPTH => {
                let resolved = self.defs.get(target.strip_prefix(REF_PREFIX)?)?;
                self.resolve(resolved, depth + 1)
            }
            Some(_) => None,
            None => Some(object),
        }
    }

    /// `oneOf` / `anyOf`: fine when one choice accepts the value. Otherwise the problems of the only choice that is
    /// not `null` (an optional child type, `Option<Child>`), or one entry for the field.
    fn one_of(
        &self,
        choices: &[Value],
        value: &Value,
        path: &str,
        depth: usize,
        found: &mut Vec<FieldError>,
    ) {
        let mut tried: Vec<Vec<FieldError>> = Vec::new();
        for choice in choices {
            let mut problems = Vec::new();
            self.check(choice, value, path, false, depth + 1, &mut problems);
            if problems.is_empty() {
                return;
            }
            if !is_null_schema(choice) {
                tried.push(problems);
            }
        }
        match <[Vec<FieldError>; 1]>::try_from(tried) {
            Ok([only]) => found.extend(only),
            Err(_) => found.push(FieldError::new(
                field_name(path),
                "invalid",
                "does not match any of the shapes this field accepts",
            )),
        }
    }
}

fn is_null_schema(schema: &Value) -> bool {
    schema.get("type").and_then(Value::as_str) == Some("null")
}

/// Whether `value` is of one of the JSON types `allowed` names (`"string"` or `["string", "null"]`).
fn type_matches(allowed: &Value, value: &Value) -> bool {
    match allowed {
        Value::String(name) => is_type(name, value),
        Value::Array(names) => {
            names.iter().filter_map(Value::as_str).any(|name| is_type(name, value))
        }
        _ => true,
    }
}

fn is_type(name: &str, value: &Value) -> bool {
    match name {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        // Kiểu lạ: không đoán, để serde phán.
        _ => true,
    }
}

/// The entry for a value of the wrong JSON type: says the type expected (the first one that is not `null`).
fn type_error(path: &str, allowed: &Value) -> FieldError {
    let expected = match allowed {
        Value::String(name) => name.as_str(),
        Value::Array(names) => {
            names.iter().filter_map(Value::as_str).find(|name| *name != "null").unwrap_or("null")
        }
        _ => "",
    };
    // Mỗi nhánh một câu viết sẵn ngay tại `FieldError::new` (khoá dịch; gate `i18n-field`).
    let field = field_name(path);
    match expected {
        "string" => FieldError::new(field, "invalid", "must be a string"),
        "integer" => FieldError::new(field, "invalid", "must be a whole number"),
        "number" => FieldError::new(field, "invalid", "must be a number"),
        "boolean" => FieldError::new(field, "invalid", "must be `true` or `false`"),
        "object" => FieldError::new(field, "invalid", "must be a JSON object"),
        "array" => FieldError::new(field, "invalid", "must be a JSON array"),
        "null" => FieldError::new(field, "invalid", "must be `null`"),
        _ => FieldError::new(field, "invalid", "is not valid"),
    }
}

/// A text value in the wrong format for its schema (`uuid`, `date-time`, `date`); other formats are not checked here.
fn format_problem(schema: &Map<String, Value>, text: &str, path: &str) -> Option<FieldError> {
    let field = field_name(path);
    match schema.get("format").and_then(Value::as_str)? {
        "uuid" => uuid::Uuid::try_parse(text)
            .is_err()
            .then(|| FieldError::new(field, "invalid", "must be a UUID")),
        "date-time" => text.parse::<jiff::Timestamp>().is_err().then(|| {
            FieldError::new(
                field,
                "invalid",
                "must be a moment in time, e.g. `2026-12-10T08:30:00Z`",
            )
        }),
        "date" => text
            .parse::<jiff::civil::Date>()
            .is_err()
            .then(|| FieldError::new(field, "invalid", "must be a date, `YYYY-MM-DD`")),
        _ => None,
    }
}

/// A whole number out of the range of its Rust type: below 0 for an unsigned field (the generator writes
/// `minimum: 0`), beyond 32 or 64 bits for a signed `int32` / `int64` field.
fn integer_problem(
    schema: &Map<String, Value>,
    number: &serde_json::Number,
    path: &str,
) -> Option<FieldError> {
    let unsigned = schema.get("minimum").and_then(Value::as_f64) == Some(0.0);
    if unsigned {
        return number.as_i64().is_some_and(|value| value < 0).then(|| {
            FieldError::new(field_name(path), "invalid", "must be at least {min}")
                .with_param("min", 0)
        });
    }
    let fits = match schema.get("format").and_then(Value::as_str) {
        Some("int32") => number.as_i64().is_some_and(|value| i32::try_from(value).is_ok()),
        Some("int64") => number.as_i64().is_some(),
        _ => true,
    };
    (!fits).then(|| FieldError::new(field_name(path), "invalid", "is out of range"))
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() { name.to_owned() } else { format!("{path}.{name}") }
}

/// The body itself (empty path) is reported as `body`.
fn field_name(path: &str) -> String {
    if path.is_empty() { "body".to_owned() } else { path.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(utoipa::ToSchema, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Line {
        sku: String,
        quantity: u32,
    }

    #[derive(utoipa::ToSchema, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    enum Mode {
        #[serde(rename = "fast")]
        Fast,
        #[serde(rename = "slow")]
        Slow,
    }

    #[derive(utoipa::ToSchema, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Order {
        name: String,
        parent_id: Option<uuid::Uuid>,
        at: crate::time::Timestamp,
        count: i32,
        lines: Vec<Line>,
        first: Option<Line>,
        mode: Mode,
        limits: HashMap<String, i64>,
        flag: Option<bool>,
    }

    fn fields(body: Value) -> Vec<(String, String, String)> {
        problems::<Order>(&body)
            .into_iter()
            .map(|field| (field.field, field.code, field.message))
            .collect()
    }

    fn valid() -> Value {
        json!({
            "name": "a", "parent_id": null, "at": "2026-12-10T08:30:00Z", "count": 1,
            "lines": [{"sku": "x", "quantity": 2}], "first": {"sku": "y", "quantity": 0},
            "mode": "fast", "limits": {"a": 1}, "flag": true
        })
    }

    #[test]
    fn than_dung_khong_co_loi() {
        assert_eq!(fields(valid()), []);
        let mut body = valid();
        body["first"] = Value::Null;
        body.as_object_mut().map(|object| object.remove("flag"));
        assert_eq!(fields(body), []);
    }

    #[test]
    fn liet_ke_moi_loi_hinh_dang_mot_lan() {
        let body = json!({
            "name": 5,
            "parent_id": "not-a-uuid",
            "count": 1.5,
            "lines": [{"sku": "x", "quantity": -1}, {"sku": 1, "quantity": 1, "extra": true}],
            "first": {"quantity": "2"},
            "mode": "medium",
            "limits": {"a": "x"},
            "flag": "yes",
            "nmae": "typo"
        });
        let found = fields(body);
        let names: Vec<(&str, &str)> =
            found.iter().map(|(field, code, _)| (field.as_str(), code.as_str())).collect();
        assert_eq!(
            names,
            [
                ("at", "required"),
                ("count", "invalid"),
                ("first.quantity", "invalid"),
                ("first.sku", "required"),
                ("flag", "invalid"),
                ("limits.a", "invalid"),
                ("lines[0].quantity", "invalid"),
                ("lines[1].extra", "invalid"),
                ("lines[1].sku", "invalid"),
                ("mode", "invalid"),
                ("name", "invalid"),
                ("nmae", "invalid"),
                ("parent_id", "invalid"),
            ],
            "{found:#?}"
        );
        let message = |name: &str| {
            found.iter().find(|(field, _, _)| field == name).map(|(_, _, message)| message.clone())
        };
        assert_eq!(message("name").as_deref(), Some("must be a string"));
        assert_eq!(message("parent_id").as_deref(), Some("must be a UUID"));
        assert_eq!(message("count").as_deref(), Some("must be a whole number"));
        assert_eq!(message("lines[0].quantity").as_deref(), Some("must be at least 0"));
        assert_eq!(message("mode").as_deref(), Some("must be one of `fast`, `slow`"));
        assert_eq!(message("flag").as_deref(), Some("must be `true` or `false`"));
        assert_eq!(
            message("lines[1].extra").as_deref(),
            Some("is not a field of this request; the fields are `quantity`, `sku`")
        );
    }

    #[test]
    fn than_khong_phai_object() {
        let found = fields(json!([1]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "body");
        assert_eq!(found[0].2, "must be a JSON object");
    }

    #[test]
    fn so_nguyen_32_bit_va_thoi_diem() {
        let mut body = valid();
        body["count"] = json!(5_000_000_000_i64);
        body["at"] = json!("yesterday");
        let found = fields(body);
        let names: Vec<&str> = found.iter().map(|(field, _, _)| field.as_str()).collect();
        assert_eq!(names, ["at", "count"]);
    }
}
