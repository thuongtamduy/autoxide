//! The result contract of a tool: the JSON Schema of its successful result (MCP `outputSchema`) and its
//! title.
//!
//! The schema is built from the Rust type the tool returns, like OpenAPI from a handler's type, then wrapped
//! in the same envelope the MCP endpoint puts around the result (`{"data": …}`, or a page `data` +
//! `pagination` kept as is). So `structuredContent` always matches `outputSchema`: both come from one type.

use serde_json::{Map, Value, json};
use utoipa::ToSchema;
use utoipa::openapi::RefOr;
use utoipa::openapi::schema::Schema;

use super::resources::rewrite_refs;

/// The schema of a successful result of a tool returning `O`: the envelope, child types under `$defs`.
pub(super) fn envelope_schema<O: ToSchema>() -> Value {
    let mut nested: Vec<(String, RefOr<Schema>)> = Vec::new();
    O::schemas(&mut nested);
    let inner = serde_json::to_value(O::schema()).unwrap_or(Value::Null);
    let mut envelope = if is_page(&inner) {
        inner
    } else {
        json!({"type": "object", "properties": {"data": inner}, "required": ["data"]})
    };
    if let Value::Object(object) = &mut envelope
        && !nested.is_empty()
    {
        let defs: Map<String, Value> = nested
            .into_iter()
            .map(|(name, schema)| (name, serde_json::to_value(schema).unwrap_or(Value::Null)))
            .collect();
        object.insert("$defs".to_owned(), Value::Object(defs));
    }
    rewrite_refs(&mut envelope);
    envelope
}

// Cùng luật với `envelope` của endpoint MCP (đọc giá trị lúc chạy): object có đúng hai trường `data` và
// `pagination` là một trang, giữ nguyên; còn lại bọc trong `data`. Ở đây đọc schema thay cho giá trị.
/// Whether the schema is that of a page (`Page<T>`): an object with exactly the properties `data` and
/// `pagination`.
fn is_page(schema: &Value) -> bool {
    schema.get("properties").and_then(Value::as_object).is_some_and(|properties| {
        properties.len() == 2
            && properties.contains_key("data")
            && properties.contains_key("pagination")
    })
}

/// The problems of an output schema: every `$ref` must point at a type under `$defs` (MCP clients resolve
/// only references inside the schema itself).
pub(super) fn problems(tool: &str, schema: &Value) -> Vec<String> {
    let defs = schema.get("$defs").and_then(Value::as_object);
    let mut dangling = std::collections::BTreeSet::new();
    collect_dangling(schema, defs, &mut dangling);
    dangling
        .into_iter()
        .map(|target| {
            format!(
                "tool `{tool}`: the result type refers to `{target}`, which its schema does not \
                 include; derive `ToSchema` on that type (not `value_type = …` to an unknown type)"
            )
        })
        .collect()
}

fn collect_dangling(
    node: &Value,
    defs: Option<&Map<String, Value>>,
    dangling: &mut std::collections::BTreeSet<String>,
) {
    match node {
        Value::Object(object) => {
            for (key, value) in object {
                match value {
                    Value::String(target) if key == "$ref" => {
                        let known = target
                            .strip_prefix("#/$defs/")
                            .is_some_and(|name| defs.is_some_and(|defs| defs.contains_key(name)));
                        if !known {
                            dangling.insert(target.clone());
                        }
                    }
                    _ => collect_dangling(value, defs, dangling),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_dangling(item, defs, dangling)),
        _ => {}
    }
}

/// A title made from a tool name: the short name with `_` as spaces and a capital first letter
/// (`notes.create_note` → `Create note`).
pub(super) fn title_from_name(name: &str) -> String {
    let short = name.rsplit('.').next().unwrap_or(name).replace('_', " ");
    let mut characters = short.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pagination::Page;

    /// A child type, referenced from [`Parent`].
    #[derive(serde::Serialize, ToSchema)]
    struct Child {
        name: String,
    }

    /// A type with a child type.
    #[derive(serde::Serialize, ToSchema)]
    struct Parent {
        id: u32,
        child: Child,
    }

    #[test]
    fn ket_qua_thuong_boc_trong_data_kieu_con_o_defs() {
        let schema = envelope_schema::<Parent>();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["data"]));
        assert_eq!(schema["properties"]["data"]["properties"]["child"]["$ref"], "#/$defs/Child");
        assert_eq!(schema["$defs"]["Child"]["properties"]["name"]["type"], "string");
        assert!(problems("demo.get", &schema).is_empty());
    }

    #[test]
    fn trang_giu_nguyen_data_va_pagination() {
        let schema = envelope_schema::<Page<Parent>>();
        let properties = schema["properties"].as_object().unwrap();
        assert_eq!(properties.len(), 2, "{schema}");
        assert_eq!(properties["data"]["type"], "array");
        assert!(schema["$defs"].get("Pagination").is_some(), "{schema}");
        assert!(schema["$defs"].get("Parent").is_some(), "{schema}");
        assert!(problems("demo.list", &schema).is_empty(), "{:?}", problems("demo.list", &schema));
    }

    #[test]
    fn ket_qua_khong_co_gi_hay_json_tu_do() {
        assert!(problems("demo.x", &envelope_schema::<()>()).is_empty());
        let free = envelope_schema::<Value>();
        assert_eq!(free["required"], json!(["data"]));
    }

    #[test]
    fn tham_chieu_treo_bi_bao() {
        let schema = json!({"properties": {"data": {"$ref": "#/components/schemas/Gone"}}});
        assert_eq!(problems("demo.x", &schema).len(), 1);
    }

    #[test]
    fn tieu_de_tu_ten() {
        assert_eq!(title_from_name("notes.create_note"), "Create note");
        assert_eq!(title_from_name("list"), "List");
    }
}
