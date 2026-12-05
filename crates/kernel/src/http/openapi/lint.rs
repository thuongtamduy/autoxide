//! Quality checks of the OpenAPI document: what a caller needs to use the API without reading the code.

use std::collections::{BTreeMap, BTreeSet};

use utoipa::openapi::path::{Operation, ParameterIn, PathItem};
use utoipa::openapi::{OpenApi, RefOr};

use super::{OpenApiDocument, operations};

/// The machine-readable permission contract (spec 54 P1): each operation declares exactly one
/// of:
///
/// - `x-public: true` - callable without signing in;
/// - `x-permissions: [..]` - requires sign-in and one of the permissions (an empty list: only sign-in is
///   required); the HTTP layer refuses a caller with none of them before the handler runs.
///   With `x-buyers: true` as well, a buyer account (which has no permissions)
///   may also call the operation; staff still need one of the permissions.
///
/// Each declared permission must be mentioned in the operation's description or 403 response, so the
/// human-readable text does not drift from the declaration.
fn access_problems(endpoint: &str, operation: &Operation) -> Vec<String> {
    let extensions = operation.extensions.as_ref();
    let public = extensions.and_then(|extensions| extensions.get("x-public"));
    let permissions = extensions.and_then(|extensions| extensions.get("x-permissions"));
    match (public, permissions) {
        (Some(serde_json::Value::Bool(true)), None) => Vec::new(),
        (None, Some(serde_json::Value::Array(names))) => {
            let mut text = format!(
                "{} {}",
                operation.summary.as_deref().unwrap_or_default(),
                operation.description.as_deref().unwrap_or_default()
            );
            if let Some(RefOr::T(forbidden)) = operation.responses.responses.get("403") {
                text.push_str(&forbidden.description);
            }
            names
                .iter()
                .filter_map(|name| match name.as_str() {
                    Some(name) if text.contains(&format!("`{name}`")) => None,
                    Some(name) => Some(format!(
                        "{endpoint}: `x-permissions` lists `{name}`, but neither the description nor \
                         the 403 response mentions it"
                    )),
                    None => Some(format!("{endpoint}: `x-permissions` must list permission names")),
                })
                .collect()
        }
        _ => vec![format!(
            "{endpoint}: declare who may call it — add `extensions((\"x-permissions\" = \
             json!([\"<module>.<permission>\"])))` (`[]`: any signed-in caller) or \
             `extensions((\"x-public\" = json!(true)))` to `#[utoipa::path]`"
        )],
    }
}

/// Checks whether the document is enough to call the API correctly without reading the source code. Returns
/// the list of problems; empty means it passes. The gate runs this function on the document of the whole
/// program.
pub fn lint(document: &OpenApiDocument) -> Vec<String> {
    let openapi = &document.0;
    let mut problems = Vec::new();
    let mut operation_ids = BTreeSet::new();
    for (path, item) in &openapi.paths.paths {
        for (method, operation) in operations(item) {
            let endpoint = format!("{} {path}", method.to_uppercase());
            if operation.summary.as_deref().is_none_or(|summary| summary.trim().is_empty()) {
                problems.push(format!(
                    "{endpoint}: no summary — add a `///` doc comment to the handler"
                ));
            }
            // Câu tóm tắt thôi không đủ cho người gọi (agent đọc OpenAPI): cần thêm đoạn mô tả.
            if operation.description.as_deref().is_none_or(|text| text.trim().is_empty()) {
                problems.push(format!(
                    "{endpoint}: no description — add a paragraph after the summary line of the \
                     handler's `///` doc comment (what it does, who may call it, what to call next)"
                ));
            }
            if operation.tags.as_ref().is_none_or(Vec::is_empty) {
                problems.push(format!("{endpoint}: no tag"));
            }
            match &operation.operation_id {
                None => problems.push(format!("{endpoint}: no operationId")),
                Some(id) => {
                    if !operation_ids.insert(id.clone()) {
                        problems.push(format!("{endpoint}: operationId `{id}` is used twice"));
                    }
                }
            }
            // Cùng tên và vị trí khai hai lần thì tài liệu mâu thuẫn (một bản bắt buộc, một bản
            // không) và SDK TypeScript sinh ra không biên dịch được. Tên header không phân biệt hoa
            // thường (RFC 9110), tên tham số khác thì có.
            let mut seen = BTreeSet::new();
            for parameter in operation.parameters.iter().flatten() {
                if let RefOr::T(parameter) = parameter {
                    let place = match parameter.parameter_in {
                        ParameterIn::Header => "header",
                        ParameterIn::Path => "path",
                        ParameterIn::Query => "query",
                        ParameterIn::QueryString => "querystring",
                        ParameterIn::Cookie => "cookie",
                    };
                    let name = if place == "header" {
                        parameter.name.to_ascii_lowercase()
                    } else {
                        parameter.name.clone()
                    };
                    if !seen.insert((place, name)) {
                        problems.push(format!(
                            "{endpoint}: {place} parameter `{}` is declared twice",
                            parameter.name
                        ));
                    }
                }
            }
            let responses = &operation.responses.responses;
            // `101`: bắt tay WebSocket thành công (bước 69 P3) cũng là trả lời thành công.
            if !responses
                .keys()
                .any(|status| status.starts_with('2') || status.starts_with('3') || status == "101")
            {
                problems.push(format!(
                    "{endpoint}: no success response — declare what the endpoint returns"
                ));
            }
            for (status, response) in responses {
                if let RefOr::T(response) = response
                    && response.description.trim().is_empty()
                {
                    problems.push(format!("{endpoint}: response {status} has no description"));
                }
            }
            problems.extend(access_problems(&endpoint, operation));
        }
        problems.extend(head_problems(path, item));
    }
    match serde_json::to_value(openapi) {
        Ok(document) => {
            problems.extend(dangling_refs(&document));
            problems.extend(untranslated_text(&document, "OpenAPI"));
        }
        Err(error) => problems.push(format!("the document cannot be serialized: {error}")),
    }
    problems
}

/// A `HEAD` declared next to a `GET` follows its own `x-permissions` in the permission layer,
/// so it must not be more open than that `GET`: when the `GET` lists permissions, the
/// `HEAD` lists permissions too, each of them also opening the `GET`, and lets buyer accounts in (`x-buyers`) only
/// when the `GET` does. Both public is fine.
fn head_problems(path: &str, item: &PathItem) -> Option<String> {
    let (Some(get), Some(head)) = (&item.get, &item.head) else { return None };
    let listed = |operation: &Operation| -> Vec<String> {
        operation
            .extensions
            .as_ref()
            .and_then(|extensions| extensions.get("x-permissions"))
            .and_then(|value| value.as_array())
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect()
    };
    let buyers = |operation: &Operation| {
        operation
            .extensions
            .as_ref()
            .and_then(|extensions| extensions.get("x-buyers"))
            .is_some_and(|value| value == true)
    };
    if buyers(head) && !buyers(get) {
        return Some(format!(
            "HEAD {path}: lets buyer accounts in (`x-buyers`) but GET {path} does not — remove `x-buyers` from the HEAD"
        ));
    }
    let (get, head) = (listed(get), listed(head));
    if get.is_empty() {
        return None;
    }
    let wider: Vec<&String> = head.iter().filter(|name| !get.contains(name)).collect();
    if head.is_empty() || !wider.is_empty() {
        return Some(format!(
            "HEAD {path}: is more open than GET {path} — list in `x-permissions` only permissions of the GET \
             ({get:?}), at least one"
        ));
    }
    None
}

/// The names of schemas that two places in `documents` (place name, that place's document) declare with
/// different content. The same name with the same content (e.g. the kernel's `Problem`, used by every
/// module) is fine.
pub(crate) fn schema_conflicts<'a>(
    documents: impl IntoIterator<Item = (&'a str, &'a OpenApi)>,
) -> Vec<String> {
    let mut seen: BTreeMap<&str, (&str, serde_json::Value)> = BTreeMap::new();
    let mut problems = Vec::new();
    for (owner, document) in documents {
        let Some(components) = &document.components else { continue };
        for (name, schema) in &components.schemas {
            let value = serde_json::to_value(schema).unwrap_or_default();
            match seen.get(name.as_str()) {
                Some((first, known)) if *known != value => problems.push(format!(
                    "schema `{name}` is declared differently by `{first}` and `{owner}` — one \
                     would silently replace the other; rename one with `#[schema(as = …)]`"
                )),
                Some(_) => {}
                None => {
                    seen.insert(name, (owner, value));
                }
            }
        }
    }
    problems
}

/// Every `$ref` must point to an entry that exists in the document itself: a missing entry makes the
/// document invalid - standard validators and SDK generators reject the whole file.
fn dangling_refs(document: &serde_json::Value) -> Vec<String> {
    let mut refs = BTreeSet::new();
    collect_refs(document, &mut refs);
    refs.into_iter()
        .filter(|reference| {
            let target = reference
                .strip_prefix("#/")
                .map(|path| path.split('/').try_fold(document, |node, key| node.get(key)));
            !matches!(target, Some(Some(_)))
        })
        .map(|reference| {
            format!(
                "`$ref` `{reference}` points to nothing in the document — the type is used but \
                 not registered (derive `ToSchema` and list it, or mark the field `inline`)"
            )
        })
        .collect()
}

fn collect_refs(node: &serde_json::Value, refs: &mut BTreeSet<String>) {
    match node {
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                match value {
                    serde_json::Value::String(reference) if key == "$ref" => {
                        refs.insert(reference.clone());
                    }
                    _ => collect_refs(value, refs),
                }
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| collect_refs(item, refs)),
        _ => {}
    }
}

/// Descriptions sent outward (OpenAPI, MCP tools) must be in English: `///` on a type with `ToSchema` /
/// `IntoParams` is copied straight into them. Reports every `summary` / `description` containing Vietnamese
/// text; `what` is the document's name in the message.
pub(crate) fn untranslated_text(document: &serde_json::Value, what: &str) -> Vec<String> {
    let mut problems = Vec::new();
    collect_untranslated(document, what, &mut problems);
    problems
}

fn collect_untranslated(node: &serde_json::Value, what: &str, problems: &mut Vec<String>) {
    match node {
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                match value {
                    serde_json::Value::String(text)
                        if matches!(key.as_str(), "summary" | "description" | "title")
                            && looks_vietnamese(text) =>
                    {
                        problems.push(format!(
                            "{what}: `{text}` is not English — `///` comments on handlers and on \
                             types with `ToSchema`/`IntoParams` are published; write them in \
                             English and keep notes for readers of the code in `//` comments"
                        ));
                    }
                    _ => collect_untranslated(value, what, problems),
                }
            }
        }
        serde_json::Value::Array(items) => {
            items.iter().for_each(|item| collect_untranslated(item, what, problems));
        }
        _ => {}
    }
}

/// Contains letters specific to Vietnamese (`ă â đ ê ô ơ ư`, or vowels with tone marks).
fn looks_vietnamese(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c, 'ă' | 'Ă' | 'đ' | 'Đ' | 'ơ' | 'Ơ' | 'ư' | 'Ư')
            || ('\u{1EA0}'..='\u{1EF9}').contains(&c)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn item(get: serde_json::Value, head: serde_json::Value) -> PathItem {
        let operation = |permissions: serde_json::Value| {
            let mut operation = json!({"responses": {}});
            if permissions == json!("buyers") {
                operation["x-permissions"] = json!(["m.read"]);
                operation["x-buyers"] = json!(true);
            } else if !permissions.is_null() {
                operation["x-permissions"] = permissions;
            }
            operation
        };
        serde_json::from_value(json!({"get": operation(get), "head": operation(head)})).unwrap()
    }

    #[test]
    fn head_khong_mo_hon_get() {
        // Cả hai công khai, hay HEAD hẹp bằng / hẹp hơn GET: được.
        assert!(head_problems("/p", &item(json!(null), json!(null))).is_none());
        assert!(
            head_problems("/p", &item(json!(["m.read", "m.list"]), json!(["m.read"]))).is_none()
        );
        // GET cần permission mà HEAD công khai, hay HEAD nhận permission GET không nhận: lỗi.
        assert!(head_problems("/p", &item(json!(["m.read"]), json!(null))).is_some());
        assert!(head_problems("/p", &item(json!(["m.read"]), json!([]))).is_some());
        assert!(head_problems("/p", &item(json!(["m.read"]), json!(["m.peek"]))).is_some());
        // HEAD cho tài khoản người mua vào mà GET không: lỗi; cả hai cho thì được.
        assert!(head_problems("/p", &item(json!(["m.read"]), json!("buyers"))).is_some());
        assert!(head_problems("/p", &item(json!("buyers"), json!("buyers"))).is_none());
    }

    #[test]
    fn bat_ref_tro_vao_khoang_khong() {
        let document = json!({
            "paths": {"/x": {"get": {"parameters": [
                {"schema": {"$ref": "#/components/schemas/Order"}},
                {"schema": {"$ref": "#/components/schemas/Page"}},
            ]}}},
            "components": {"schemas": {"Page": {"type": "object"}}},
        });
        let problems = dangling_refs(&document);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("#/components/schemas/Order"), "{problems:?}");
    }

    #[test]
    fn bat_mo_ta_tieng_viet() {
        let document = json!({"description": "Đầu vào của tool", "properties": {
            "a": {"description": "Maximum number of items, café"},
            "b": {"title": "Tên người dùng"},
            "description": {"type": "string"},
        }});
        let problems = untranslated_text(&document, "tool `x`");
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(!looks_vietnamese("Resume naïve café über"));
    }
}
