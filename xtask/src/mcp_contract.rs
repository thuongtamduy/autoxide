//! Hợp đồng tool MCP đủ cho agent, kiểm trên `docs/mcp-tools.json` — luật `mcp-tool-contract`:
//!
//! - mỗi tool có `title` (tên ngắn cho giao diện), `output_schema` là object, và gợi ý `idempotent` / `open_world`
//!   (kernel luôn sinh; thiếu nghĩa là manifest cũ hay sinh tay — chạy `cargo xtask regen`);
//! - kết quả có kiểu: `data` của kết quả không phải JSON tự do (`{}`, sinh ra khi tool trả `serde_json::json!`) —
//!   agent và client đọc `outputSchema` để biết nhận được gì;
//! - mô tả cho mọi tham số: mỗi thuộc tính của `input_schema` có `description` không rỗng (agent chỉ đọc schema để biết
//!   điền gì; trường thiếu `///` trên kiểu đầu vào là thiếu mô tả) — kể cả trường lồng (`lines[].variant_id`,
//!   `prices[].variant_id`).
//!
//! Không có danh sách miễn: tool nào sai là vi phạm.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::boundaries::Violation;

const MCP_FILE: &str = "docs/mcp-tools.json";
const RULE: &str = "mcp-tool-contract";

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let text =
        fs::read_to_string(root.join(MCP_FILE)).map_err(|error| format!("{MCP_FILE}: {error}"))?;
    let manifest: Value =
        serde_json::from_str(&text).map_err(|error| format!("{MCP_FILE}: {error}"))?;
    Ok(check_manifest(&manifest))
}

fn check_manifest(manifest: &Value) -> Vec<Violation> {
    let mut violations = Vec::new();
    let tools = manifest.get("tools").and_then(Value::as_array).into_iter().flatten();
    for tool in tools {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
        let mut problem = |message: String| {
            violations.push(Violation {
                rule: RULE,
                location: format!("{MCP_FILE} {name}"),
                message,
            });
        };
        if tool.get("title").and_then(Value::as_str).is_none_or(|title| title.trim().is_empty()) {
            problem("the tool has no `title`".to_owned());
        }
        for hint in ["idempotent", "open_world"] {
            if !tool.pointer(&format!("/annotations/{hint}")).is_some_and(Value::is_boolean) {
                problem(format!("the tool has no `{hint}` hint"));
            }
        }
        if let Some(input) = tool.get("input_schema") {
            let mut missing = Vec::new();
            undescribed(input, input, "", &mut Vec::new(), &mut missing);
            for path in missing {
                problem(format!(
                    "the parameter `{path}` has no description; add a `///` line on the field of the \
                     input type"
                ));
            }
        }
        let Some(output) = tool.get("output_schema").filter(|output| output.is_object()) else {
            problem("the tool has no `output_schema`".to_owned());
            continue;
        };
        if output.pointer("/properties/data").is_some_and(is_free_form) {
            problem(
                "the result is free-form JSON (`data` is `{}`), so `outputSchema` does not say what comes \
                 back"
                    .to_owned(),
            );
        }
    }
    violations
}

/// Follows `$ref` (`#/...` inside `root`) to the schema it names; a schema without one is returned as it is.
fn resolved<'a>(root: &'a Value, schema: &'a Value) -> &'a Value {
    match schema.get("$ref").and_then(Value::as_str).and_then(|path| path.strip_prefix('#')) {
        Some(pointer) => root.pointer(pointer).unwrap_or(schema),
        None => schema,
    }
}

/// Paths (`lines[].variant_id`, `text.meta_title`) of the properties of `schema` that have no description, at any
/// depth: an agent fills nested fields (`lines[]`, `prices[]`) by reading the schema as well. `seen`: the `$ref`
/// being followed, so a type that contains itself ends.
fn undescribed(
    root: &Value,
    schema: &Value,
    path: &str,
    seen: &mut Vec<String>,
    missing: &mut Vec<String>,
) {
    let target = resolved(root, schema);
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        if seen.iter().any(|known| known == reference) {
            return;
        }
        seen.push(reference.to_owned());
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        for branch in target.get(key).and_then(Value::as_array).into_iter().flatten() {
            undescribed(root, branch, path, seen, missing);
        }
    }
    if let Some(items) = target.get("items") {
        undescribed(root, items, &format!("{path}[]"), seen, missing);
    }
    for (field, child) in target.get("properties").and_then(Value::as_object).into_iter().flatten()
    {
        let full = if path.is_empty() { field.clone() } else { format!("{path}.{field}") };
        // Mô tả đặt trên ô, hay trên kiểu mà ô trỏ tới (`$ref`).
        let described = [child, resolved(root, child)].iter().any(|candidate| {
            candidate
                .get("description")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty())
        });
        if !described {
            missing.push(full.clone());
        }
        undescribed(root, child, &full, seen, missing);
    }
    if schema.get("$ref").is_some() {
        seen.pop();
    }
}

/// A schema that accepts any value: no keyword other than `description` / `default` / `title`.
fn is_free_form(schema: &Value) -> bool {
    schema.as_object().is_some_and(|object| {
        object.keys().all(|key| matches!(key.as_str(), "description" | "default" | "title"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(data: Value) -> Value {
        json!({
            "name": "notes.delete",
            "title": "Delete",
            "annotations": {"idempotent": true, "open_world": false},
            "input_schema": {"type": "object", "properties": {"id": {"description": "Id."}}},
            "output_schema": {"type": "object", "properties": {"data": data}, "required": ["data"]},
        })
    }

    fn rules(tools: Vec<Value>) -> Vec<Violation> {
        check_manifest(&json!({"tools": tools}))
    }

    #[test]
    fn ket_qua_co_kieu_thi_qua() {
        let typed = tool(json!({"type": "object", "properties": {"deleted": {"type": "string"}}}));
        assert!(rules(vec![typed]).is_empty());
    }

    #[test]
    fn tham_so_thieu_mo_ta_bi_chan() {
        let mut bare = tool(json!({"type": "string"}));
        bare["input_schema"]["properties"]["note"] = json!({"type": "string"});
        assert_eq!(rules(vec![bare]).len(), 1);
    }

    #[test]
    fn tham_so_long_thieu_mo_ta_bi_chan() {
        let mut nested = tool(json!({"type": "string"}));
        nested["input_schema"]["properties"]["lines"] = json!({
            "description": "Lines.",
            "type": "array",
            "items": {"type": "object", "properties": {
                "sku": {"description": "Sku.", "type": "string"},
                "quantity": {"type": "integer"},
            }},
        });
        let violations = rules(vec![nested]);
        assert_eq!(violations.len(), 1);
        assert!(violations[0].message.contains("`lines[].quantity`"));
    }

    #[test]
    fn tham_so_long_qua_ref_va_tu_tham_chieu() {
        let mut nested = tool(json!({"type": "string"}));
        nested["input_schema"]["$defs"] = json!({
            "Node": {"type": "object", "properties": {
                "name": {"type": "string"},
                "child": {"$ref": "#/$defs/Node", "description": "Child."},
            }},
        });
        nested["input_schema"]["properties"]["tree"] =
            json!({"$ref": "#/$defs/Node", "description": "Tree."});
        let violations = rules(vec![nested]);
        assert_eq!(violations.len(), 1, "{}", violations.len());
        assert!(violations[0].message.contains("`tree.name`"));
    }

    #[test]
    fn ket_qua_tu_do_bi_chan() {
        assert_eq!(rules(vec![tool(json!({}))]).len(), 1);
    }

    #[test]
    fn thieu_tieu_de_goi_y_hay_schema_ket_qua() {
        let mut bare = tool(json!({"type": "string"}));
        bare["title"] = json!("");
        bare["annotations"] = json!({});
        bare["output_schema"] = Value::Null;
        let violations = rules(vec![bare]);
        assert_eq!(violations.len(), 4, "{:?}", violations.len());
    }
}
