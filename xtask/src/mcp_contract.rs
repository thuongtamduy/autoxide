//! Hợp đồng tool MCP đủ cho agent (bước 71 G4), kiểm trên `docs/mcp-tools.json` — luật `mcp-tool-contract`:
//!
//! - mỗi tool có `title` (tên ngắn cho giao diện), `output_schema` là object, và gợi ý `idempotent` / `open_world`
//!   (kernel luôn sinh; thiếu nghĩa là manifest cũ hay sinh tay — chạy `cargo xtask regen`);
//! - kết quả có kiểu: `data` của kết quả không phải JSON tự do (`{}`, sinh ra khi tool trả `serde_json::json!`) —
//!   agent và client đọc `outputSchema` để biết nhận được gì. Tool cũ chưa sửa ghi ở [`ALLOW_FILE`], chỉ giảm;
//! - mô tả cho mọi tham số: mỗi thuộc tính của `input_schema` có `description` không rỗng (agent chỉ đọc schema để biết
//!   điền gì; trường thiếu `///` trên kiểu đầu vào là thiếu mô tả) — kể cả trường lồng (`lines[].variant_id`,
//!   `prices[].variant_id`). Chỗ chưa sửa kịp ghi ở [`ALLOW_FILE`] dạng `<tool> <đường dẫn> # lý do`, chỉ giảm.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::boundaries::Violation;

const MCP_FILE: &str = "docs/mcp-tools.json";
pub const ALLOW_FILE: &str = "xtask/mcp-contract-allow.txt";
const RULE: &str = "mcp-tool-contract";

pub struct Report {
    pub violations: Vec<Violation>,
    pub warnings: Vec<String>,
}

pub fn check(root: &Path) -> Result<Report, String> {
    let text =
        fs::read_to_string(root.join(MCP_FILE)).map_err(|error| format!("{MCP_FILE}: {error}"))?;
    let manifest: Value =
        serde_json::from_str(&text).map_err(|error| format!("{MCP_FILE}: {error}"))?;
    let allowed = parse_allow(&fs::read_to_string(root.join(ALLOW_FILE)).unwrap_or_default())?;
    Ok(check_manifest(&manifest, &allowed))
}

fn check_manifest(manifest: &Value, allowed: &BTreeSet<String>) -> Report {
    let mut violations = Vec::new();
    let mut used = BTreeSet::new();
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
                let entry = format!("{name} {path}");
                if allowed.contains(&entry) {
                    used.insert(entry);
                    continue;
                }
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
            if allowed.contains(name) {
                used.insert(name.to_owned());
            } else {
                problem(
                    "the result is free-form JSON (`data` is `{}`), so `outputSchema` does not say what \
                     comes back"
                        .to_owned(),
                );
            }
        }
    }
    let warnings = allowed
        .difference(&used)
        .map(|tool| format!("warning: {ALLOW_FILE}: `{tool}` is now in order; remove the line"))
        .collect();
    Report { violations, warnings }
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

/// Mỗi dòng: `<tool> # lý do` (kết quả tự do) hay `<tool> <đường dẫn tham số> # lý do` (tham số lồng chưa có mô
/// tả); lý do bắt buộc.
fn parse_allow(text: &str) -> Result<BTreeSet<String>, String> {
    let mut entries = BTreeSet::new();
    for (index, line) in text.lines().enumerate() {
        let content = line.split('#').next().unwrap_or("").trim();
        if content.is_empty() {
            continue;
        }
        if !(1..=2).contains(&content.split_whitespace().count()) {
            return Err(format!(
                "{ALLOW_FILE}:{}: expected `<tool> # reason` or `<tool> <parameter path> # reason`",
                index + 1
            ));
        }
        let reason = line.split_once('#').map_or("", |(_, reason)| reason.trim());
        if reason.is_empty() {
            return Err(format!("{ALLOW_FILE}:{}: give the reason after `#`", index + 1));
        }
        entries.insert(content.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    Ok(entries)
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

    fn rules(tools: Vec<Value>, allowed: &[&str]) -> Report {
        let allowed = allowed.iter().map(|tool| (*tool).to_owned()).collect();
        check_manifest(&json!({"tools": tools}), &allowed)
    }

    #[test]
    fn ket_qua_co_kieu_thi_qua() {
        let typed = tool(json!({"type": "object", "properties": {"deleted": {"type": "string"}}}));
        let report = rules(vec![typed], &[]);
        assert!(report.violations.is_empty() && report.warnings.is_empty());
    }

    #[test]
    fn tham_so_thieu_mo_ta_bi_chan() {
        let mut bare = tool(json!({"type": "string"}));
        bare["input_schema"]["properties"]["note"] = json!({"type": "string"});
        assert_eq!(rules(vec![bare], &[]).violations.len(), 1);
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
        let report = rules(vec![nested.clone()], &[]);
        assert_eq!(report.violations.len(), 1);
        assert!(report.violations[0].message.contains("`lines[].quantity`"));
        // Có trong danh sách chấp nhận thì qua; dòng thừa thì cảnh báo.
        assert!(
            rules(vec![nested.clone()], &["notes.delete lines[].quantity"]).violations.is_empty()
        );
        assert_eq!(rules(vec![nested], &["notes.delete lines[].sku"]).warnings.len(), 1);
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
        let report = rules(vec![nested], &[]);
        assert_eq!(report.violations.len(), 1, "{}", report.violations.len());
        assert!(report.violations[0].message.contains("`tree.name`"));
    }

    #[test]
    fn ket_qua_tu_do_bi_chan_tru_khi_co_trong_danh_sach() {
        assert_eq!(rules(vec![tool(json!({}))], &[]).violations.len(), 1);
        assert!(rules(vec![tool(json!({}))], &["notes.delete"]).violations.is_empty());
        let fixed = tool(json!({"type": "string"}));
        assert_eq!(rules(vec![fixed], &["notes.delete"]).warnings.len(), 1);
    }

    #[test]
    fn thieu_tieu_de_goi_y_hay_schema_ket_qua() {
        let mut bare = tool(json!({"type": "string"}));
        bare["title"] = json!("");
        bare["annotations"] = json!({});
        bare["output_schema"] = Value::Null;
        let report = rules(vec![bare], &[]);
        assert_eq!(report.violations.len(), 4, "{:?}", report.violations.len());
    }

    #[test]
    fn dong_danh_sach_phai_co_ly_do() {
        assert!(parse_allow("notes.delete # old").is_ok());
        assert!(parse_allow("notes.delete lines[].sku # old").is_ok());
        assert!(parse_allow("notes.delete lines[].sku").is_err());
        assert!(parse_allow("notes.delete").is_err());
        assert!(parse_allow("a b c # x").is_err());
    }
}
