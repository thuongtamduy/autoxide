//! Event mẫu cho từng loại event: dựng từ JSON Schema của payload mà module khai (`EventInfo::of`), không viết tay
//! từng cái — loại event mới tự có mẫu, mẫu không lệch khỏi schema.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Delivered;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Map, Value};

use super::WebhookService;

/// Độ sâu tối đa khi dựng mẫu: kiểu tự tham chiếu (cây) dừng ở đây thay vì lặp mãi.
const MAX_DEPTH: usize = 12;

/// Giá trị mẫu của một số định dạng chuỗi.
const SAMPLE_UUID: &str = "0193e3a4-7b1c-7f00-9a51-6f2b8c0d4e11";
const SAMPLE_TIME: &str = "2026-01-15T09:30:00Z";

impl WebhookService {
    /// Thân webhook mẫu của loại event `name` (đúng dạng bên nhận sẽ nhận: `type`, `timestamp`, `sandbox`, `data`),
    /// payload dựng từ schema của nó; `None` khi không có loại event này.
    pub(crate) fn event_example(
        &self,
        tenant: &TenantContext,
        name: &str,
    ) -> Result<Option<Value>, Error> {
        let Some((module, info)) =
            // Event chỉ tới người nhận không đi webhook: không có mẫu.
            self.event_catalog()
                .with_modules()
                .find(|(_, info)| info.name() == name && !info.is_for_recipient())
        else {
            return Ok(None);
        };
        // Event của module thử nghiệm chưa có hợp đồng payload: mẫu là object rỗng.
        let payload = info
            .payload_schema()
            .map_or_else(|| Value::Object(Map::new()), |schema| sample(&schema, &schema, 0));
        let event = Delivered::new(tenant.clone(), module, name, payload)
            .subject(Some(format!("{module}.example:{SAMPLE_UUID}")));
        let body = crate::delivery::body(&event)?;
        serde_json::from_str(&body).map(Some).map_err(Error::internal)
    }
}

/// Giá trị mẫu thoả `schema` (JSON Schema 2020-12; `$ref` trỏ vào `$defs` của `root`): `example` / `examples` /
/// `const` / `enum` đầu tiên nếu có, không thì một giá trị theo `type` và `format`; object có đủ mọi thuộc tính.
pub(crate) fn sample(root: &Value, schema: &Value, depth: usize) -> Value {
    let Some(object) = schema.as_object().filter(|_| depth <= MAX_DEPTH) else {
        return Value::Null;
    };
    if let Some(example) = object.get("example") {
        return example.clone();
    }
    let first = |key: &str| object.get(key).and_then(Value::as_array).and_then(|list| list.first());
    if let Some(example) = first("examples") {
        return example.clone();
    }
    if let Some(constant) = object.get("const") {
        return constant.clone();
    }
    if let Some(value) = first("enum") {
        return value.clone();
    }
    if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
        let target = reference
            .strip_prefix("#/$defs/")
            .and_then(|name| root.get("$defs").and_then(|defs| defs.get(name)));
        return target.map_or(Value::Null, |target| sample(root, target, depth + 1));
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(choices) = object.get(key).and_then(Value::as_array) {
            // Phương án khác `null` đầu tiên: mẫu có dữ liệu để xem.
            let choice = choices.iter().find(|choice| !is_null_type(choice)).or(choices.first());
            return choice.map_or(Value::Null, |choice| sample(root, choice, depth + 1));
        }
    }
    if let Some(parts) = object.get("allOf").and_then(Value::as_array) {
        let mut merged = Map::new();
        for part in parts {
            match sample(root, part, depth + 1) {
                Value::Object(fields) => merged.extend(fields),
                other => return other,
            }
        }
        return Value::Object(merged);
    }
    let kind = match object.get("type") {
        Some(Value::String(kind)) => kind.as_str(),
        Some(Value::Array(kinds)) => {
            kinds.iter().filter_map(Value::as_str).find(|kind| *kind != "null").unwrap_or("null")
        }
        _ if object.contains_key("properties") => "object",
        _ => return Value::Null,
    };
    match kind {
        "string" => Value::from(match object.get("format").and_then(Value::as_str) {
            Some("uuid") => SAMPLE_UUID,
            Some("date-time") => SAMPLE_TIME,
            Some("date") => "2026-01-15",
            Some("email") => "user@example.com",
            Some("uri" | "url") => "https://example.com/",
            _ => "string",
        }),
        "integer" | "number" => object
            .get("minimum")
            .filter(|minimum| minimum.is_number())
            .cloned()
            .unwrap_or(Value::from(0)),
        "boolean" => Value::Bool(false),
        "array" => {
            let item = object.get("items").map(|items| sample(root, items, depth + 1));
            Value::Array(item.into_iter().collect())
        }
        "object" => {
            let mut fields = Map::new();
            if let Some(properties) = object.get("properties").and_then(Value::as_object) {
                for (name, property) in properties {
                    fields.insert(name.clone(), sample(root, property, depth + 1));
                }
            }
            Value::Object(fields)
        }
        _ => Value::Null,
    }
}

/// `schema` chỉ cho `null` (`{"type": "null"}`).
fn is_null_type(schema: &Value) -> bool {
    schema.get("type").and_then(Value::as_str) == Some("null")
}

#[cfg(test)]
mod tests;
