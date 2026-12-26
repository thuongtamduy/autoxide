//! REST ↔ MCP đi cùng nhau, kiểm trên tài liệu OpenAPI và danh sách tool MCP — luật `mcp-parity`. `cargo xtask check` đọc
//! hai file trong `docs/` của repo core; `cargo autoxide check` lấy hai tài liệu từ máy chủ của repo module
//! (`server_documents.rs`). Chung một phần kiểm:
//!
//! - mỗi operation REST (không công khai, không phải SCIM của IdP) có tool MCP cùng việc, để agent làm được điều người
//!   dùng REST làm được; chưa có thì ghi `rest-only` ở file miễn ([`Names::allow`]) kèm lý do;
//! - tool và operation cùng việc phải nhận **đúng cùng tập permission**. Cả hai bên đều hiểu tập là "bất kỳ một" trong
//!   danh sách (`x-permissions` của OpenAPI; `Tool::requires` + `or_requires` của tool), nên so hai tập bằng nhau là so
//!   đúng nghĩa: tập khác nghĩa là một bên cho vào người bên kia từ chối;
//!   lệch có chủ đích ghi `permission <tool>` ở file miễn;
//! - operation khai header `If-Match` thì tool cùng việc phải nhận tham số chữ `version` (`version::expected`): thiếu thì
//!   agent dùng MCP ghi đè lên thay đổi của người khác mà không có cách nào nói mình đã đọc bản nào. Không có danh sách miễn.
//!
//! "Cùng việc": theo quy ước tên (`operationId` `<module>_<tên>` ↔ tool `<module>.<tên>`), hay theo cặp khai tay ở
//! [`Names::pairs`] (`<tool> <METHOD> <đường dẫn>`; một tool có thể đi với nhiều operation) khi tên khác nhau. Manifest
//! tool chưa mang đường dẫn REST của nó, nên cặp khai tay là chỗ duy nhất nối hai bên.
//!
//! Dòng ở file miễn không còn cần (operation đã có tool, permission đã khớp, operation hay tool không còn) chỉ bị
//! cảnh báo, nhắc xoá: các phiên khác thêm tool song song nên baseline rút dần khi gộp. Chỉ giảm.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::boundaries::Violation;

const RULE: &str = "mcp-parity";
/// IdP gọi bằng token SCIM, không phải agent: đứng ngoài.
const SCIM_PREFIX: &str = "/api/v1/auth/scim/v2/";
const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

/// Nơi lấy hai tài liệu và hai file khai tay, như câu báo gọi chúng.
pub struct Names<'a> {
    pub openapi: &'a str,
    pub tools: &'a str,
    pub allow: &'a str,
    pub pairs: &'a str,
}

#[derive(Debug)]
pub struct Report {
    pub violations: Vec<Violation>,
    pub warnings: Vec<String>,
}

/// Một operation REST: `METHOD /đường/dẫn`, id, permission, công khai hay không.
struct Operation {
    key: String,
    id: String,
    permissions: BTreeSet<String>,
    public: bool,
    /// Khai header `If-Match`.
    versioned: bool,
}

/// Một tool MCP: permission, có tham số chữ `version` hay không.
struct Tool {
    permissions: BTreeSet<String>,
    takes_version: bool,
}

/// So tài liệu OpenAPI `openapi` với manifest tool `tools`; `allow`, `pairs`: nội dung hai file khai tay.
pub fn check_documents(
    openapi: &Value,
    tools: &Value,
    allow: &str,
    pairs: &str,
    names: &Names<'_>,
) -> Result<Report, String> {
    let (openapi_name, tools_name) = (names.openapi, names.tools);
    let (allow_file, pairs_file) = (names.allow, names.pairs);
    let operations = operations(openapi);
    let tools = tools_by_name(tools);
    let (rest_only, permission_lines) = parse_allow(allow, allow_file)?;
    let manual = parse_pairs(pairs, pairs_file)?;

    let by_id: BTreeMap<&str, &Operation> =
        operations.values().map(|operation| (operation.id.as_str(), operation)).collect();
    // Tool → các operation cùng việc.
    let mut paired: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut violations = Vec::new();
    let mut warnings = Vec::new();
    for name in tools.keys() {
        if let Some((module, rest)) = name.split_once('.')
            && let Some(operation) = by_id.get(format!("{module}_{rest}").as_str())
        {
            paired.entry(name.clone()).or_default().insert(operation.key.clone());
        }
    }
    for (line, tool, key) in &manual {
        let problem = if !tools.contains_key(tool) {
            Some(format!("the tool `{tool}` does not exist"))
        } else if !operations.contains_key(key) {
            Some(format!("the operation `{key}` does not exist"))
        } else {
            None
        };
        match problem {
            Some(text) => violations.push(Violation {
                rule: RULE,
                location: format!("{pairs_file}:{line}"),
                message: format!("{text}; fix or remove the line"),
            }),
            None => {
                paired.entry(tool.clone()).or_default().insert(key.clone());
            }
        }
    }
    let covered: BTreeSet<&String> = paired.values().flatten().collect();

    // 1) Operation REST không có tool.
    let mut used_rest_only = BTreeSet::new();
    for operation in operations.values() {
        let exempt = operation.public
            || operation.key.split_once(' ').is_some_and(|(_, path)| path.starts_with(SCIM_PREFIX));
        if exempt {
            continue;
        }
        if covered.contains(&operation.key) {
            if rest_only.contains_key(&operation.key) {
                warnings.push(format!(
                    "warning: {allow_file}: `{}` now has an MCP tool; remove the `rest-only` line",
                    operation.key
                ));
            }
            continue;
        }
        if rest_only.contains_key(&operation.key) {
            used_rest_only.insert(operation.key.clone());
            continue;
        }
        violations.push(Violation {
            rule: RULE,
            location: format!("{openapi_name} {}", operation.key),
            message: format!(
                "REST operation `{}` has no MCP tool with the same job; add the tool (name `<module>.<name>`, or a \
                 line in {pairs_file}), or add `rest-only {}` with a reason to {allow_file}",
                operation.id, operation.key
            ),
        });
    }
    for key in rest_only.keys() {
        if !operations.contains_key(key) {
            warnings.push(format!(
                "warning: {allow_file}: `rest-only {key}`: the operation is gone; remove the line"
            ));
        }
    }

    // 2) Permission của từng cặp.
    let mut used_permission = BTreeSet::new();
    for (tool, keys) in &paired {
        let tool_set = &tools[tool].permissions;
        for key in keys {
            let rest_set = &operations[key].permissions;
            if tool_set == rest_set {
                continue;
            }
            if permission_lines.contains_key(tool) {
                used_permission.insert(tool.clone());
                continue;
            }
            violations.push(Violation {
                rule: RULE,
                location: format!("{tools_name} {tool}"),
                message: format!(
                    "the tool accepts {} but `{key}` accepts {}; make the two sets the same, or add \
                     `permission {tool}` with a reason to {allow_file}",
                    show(tool_set),
                    show(rest_set)
                ),
            });
        }
    }
    for tool in permission_lines.keys() {
        if !used_permission.contains(tool) {
            warnings.push(format!(
                "warning: {allow_file}: `permission {tool}`: the permissions now match (or the pair is gone); remove the line"
            ));
        }
    }

    // 3) Sửa theo phiên bản đã đọc.
    for (tool, keys) in &paired {
        for key in keys {
            if operations[key].versioned && !tools[tool].takes_version {
                violations.push(Violation {
                    rule: RULE,
                    location: format!("{tools_name} {tool}"),
                    message: format!(
                        "`{key}` takes `If-Match` but the tool has no text input `version`; add `version: \
                         Option<String>`, read it with `version::expected` and pass it to the same service function"
                    ),
                });
            }
        }
    }
    Ok(Report { violations, warnings })
}

fn show(set: &BTreeSet<String>) -> String {
    if set.is_empty() {
        "no permission (any signed-in caller)".to_owned()
    } else {
        format!("any one of [{}]", set.iter().cloned().collect::<Vec<_>>().join(", "))
    }
}

/// Mọi operation ghi theo `"METHOD /path"`.
fn operations(openapi: &Value) -> BTreeMap<String, Operation> {
    let mut found = BTreeMap::new();
    for (path, item) in openapi.get("paths").and_then(Value::as_object).into_iter().flatten() {
        for method in METHODS {
            let Some(operation) = item.get(method) else { continue };
            let key = format!("{} {path}", method.to_uppercase());
            let permissions = operation
                .get("x-permissions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            found.insert(
                key.clone(),
                Operation {
                    key,
                    id: operation
                        .get("operationId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    permissions,
                    public: operation.get("x-public").and_then(Value::as_bool) == Some(true),
                    versioned: takes_if_match(operation),
                },
            );
        }
    }
    found
}

/// Operation khai header `If-Match` (tên header không phân biệt hoa thường).
fn takes_if_match(operation: &Value) -> bool {
    operation.get("parameters").and_then(Value::as_array).into_iter().flatten().any(|parameter| {
        parameter.get("in").and_then(Value::as_str) == Some("header")
            && parameter
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.eq_ignore_ascii_case("if-match"))
    })
}

/// Tool có tham số `version` kiểu chữ. Tham số `version` kiểu số là chuyện khác (số phiên bản của nội dung).
fn takes_version(tool: &Value) -> bool {
    match tool.pointer("/input_schema/properties/version/type") {
        Some(Value::String(kind)) => kind == "string",
        Some(Value::Array(kinds)) => kinds.iter().any(|kind| kind == "string"),
        _ => false,
    }
}

fn tools_by_name(tools: &Value) -> BTreeMap<String, Tool> {
    tools
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|tool| {
            let name = tool.get("name").and_then(Value::as_str)?;
            let permissions = tool
                .get("permissions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            Some((name.to_owned(), Tool { permissions, takes_version: takes_version(tool) }))
        })
        .collect()
}

/// Dòng có nội dung (bỏ trống và `#` đầu dòng), cắt `# lý do` cuối dòng; trả `(số dòng, nội dung, lý do)`.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str, &str)> {
    text.lines().enumerate().filter_map(|(index, line)| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (body, reason) = line.split_once('#').unwrap_or((line, ""));
        Some((index + 1, body.trim(), reason.trim()))
    })
}

type AllowLines = BTreeMap<String, usize>;
/// Một dòng của [`Names::pairs`]: số dòng, tool, "METHOD path".
type PairLine = (usize, String, String);

/// `rest-only <METHOD> <path> # lý do`, `permission <tool> # lý do` (lý do bắt buộc).
fn parse_allow(text: &str, file: &str) -> Result<(AllowLines, AllowLines), String> {
    let (mut rest_only, mut permission) = (BTreeMap::new(), BTreeMap::new());
    for (line, body, reason) in lines(text) {
        let words: Vec<&str> = body.split_whitespace().collect();
        let bad = || {
            format!(
                "{file}:{line}: expected `rest-only <METHOD> <path> # reason` or `permission <tool> # reason`"
            )
        };
        if reason.is_empty() {
            return Err(bad());
        }
        match words.as_slice() {
            ["rest-only", method, path] => {
                rest_only.insert(format!("{} {path}", method.to_uppercase()), line);
            }
            ["permission", tool] => {
                permission.insert((*tool).to_owned(), line);
            }
            _ => return Err(bad()),
        }
    }
    Ok((rest_only, permission))
}

/// `<tool> <METHOD> <path>` → `(số dòng, tool, "METHOD path")`.
fn parse_pairs(text: &str, file: &str) -> Result<Vec<PairLine>, String> {
    lines(text)
        .map(|(line, body, _)| match body.split_whitespace().collect::<Vec<_>>().as_slice() {
            [tool, method, path] => {
                Ok((line, (*tool).to_owned(), format!("{} {path}", method.to_uppercase())))
            }
            _ => Err(format!("{file}:{line}: expected `<tool> <METHOD> <path>`")),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NAMES: Names<'static> = Names {
        openapi: "docs/openapi.json",
        tools: "docs/mcp-tools.json",
        allow: "allow.txt",
        pairs: "pairs.txt",
    };

    fn check(openapi: &Value, tools: &Value, allow: &str, pairs: &str) -> Report {
        check_documents(openapi, tools, allow, pairs, &NAMES).unwrap()
    }

    fn openapi() -> Value {
        json!({"paths": {
            "/api/v1/notes": {
                "get": {"operationId": "notes_list_notes", "x-permissions": ["notes.read"]},
                "post": {"operationId": "notes_create_note", "x-permissions": ["notes.write"]}
            },
            "/api/v1/notes/{id}": {"delete": {"operationId": "notes_delete_note", "x-permissions": ["notes.write"]}},
            "/api/v1/ping": {"get": {"operationId": "kernel_ping", "x-public": true}}
        }})
    }

    fn tools(list: &[(&str, &[&str])]) -> Value {
        json!({"tools": list.iter().map(|(name, permissions)| json!({"name": name, "permissions": permissions})).collect::<Vec<_>>()})
    }

    #[test]
    fn thiếu_tool_và_lệch_permission_đều_bị_báo() {
        let report = check(&openapi(), &tools(&[("notes.list_notes", &["notes.write"])]), "", "");
        let messages: Vec<_> = report.violations.iter().map(|v| v.message.as_str()).collect();
        assert_eq!(messages.len(), 3, "{messages:?}");
        assert!(
            messages
                .iter()
                .any(|m| m.contains("accepts any one of [notes.write]")
                    && m.contains("[notes.read]"))
        );
    }

    #[test]
    fn cặp_khai_tay_và_baseline_làm_gate_xanh() {
        let allow = "rest-only POST /api/v1/notes # chưa có tool\npermission notes.remove # lệch có chủ đích\n";
        let pairs = "notes.remove DELETE /api/v1/notes/{id}\n";
        let tools =
            tools(&[("notes.list_notes", &["notes.read"]), ("notes.remove", &["notes.read"])]);
        let report = check(&openapi(), &tools, allow, pairs);
        assert!(
            report.violations.is_empty(),
            "{:?}",
            report.violations.iter().map(|v| &v.message).collect::<Vec<_>>()
        );
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn dòng_baseline_thừa_được_nhắc_xoá() {
        let allow = "rest-only POST /api/v1/notes # cũ\npermission notes.create_note # cũ\n";
        let tools = tools(&[
            ("notes.list_notes", &["notes.read"]),
            ("notes.create_note", &["notes.write"]),
            ("notes.delete_note", &["notes.write"]),
        ]);
        let report = check(&openapi(), &tools, allow, "");
        assert!(report.violations.is_empty());
        assert_eq!(report.warnings.len(), 2);
    }

    #[test]
    fn if_match_đòi_tham_số_version() {
        let openapi = json!({"paths": {"/api/v1/notes/{id}": {"patch": {
            "operationId": "notes_update_note",
            "x-permissions": ["notes.write"],
            "parameters": [{"in": "path", "name": "id"}, {"in": "header", "name": "If-Match"}]
        }}}});
        let found = |name: &str, version: Value, pairs: &str| {
            let tools = json!({"tools": [{
                "name": name,
                "permissions": ["notes.write"],
                "input_schema": {"properties": {"id": {"type": "string"}, "version": version}}
            }]});
            let report = check(&openapi, &tools, "", pairs);
            report.violations.into_iter().map(|v| v.message).collect::<Vec<_>>()
        };
        for missing in [json!(null), json!({"type": ["integer", "null"], "format": "int32"})] {
            let messages = found("notes.update_note", missing.clone(), "");
            assert_eq!(messages.len(), 1, "{messages:?}");
            assert!(messages[0].contains("If-Match") && messages[0].contains("version"));
            // Cặp khai tay cũng bị kiểm.
            let pairs = "notes.rename PATCH /api/v1/notes/{id}\n";
            assert_eq!(found("notes.rename", missing, pairs).len(), 1);
        }
        for given in [json!({"type": ["string", "null"]}), json!({"type": "string"})] {
            assert!(found("notes.update_note", given, "").is_empty());
        }
    }

    #[test]
    fn dòng_không_có_lý_do_bị_từ_chối() {
        assert!(parse_allow("rest-only GET /x\n", "allow.txt").is_err());
    }
}
