//! Lệnh rủi ro phải chờ người duyệt khi AI agent gọi.
//!
//! Hai luật, kiểm trên file sinh:
//!
//! - `api-approval` (`docs/openapi.json`): mọi `DELETE`, và mọi `POST` / `PUT` / `PATCH` mà đoạn cuối của đường dẫn là
//!   một động từ chạm tiền hay không hoàn tác được ([`RISKY`]: `refunds`, `payouts`, `void`, `erase`, `issue`…), phải
//!   mang `x-approval: "agent"` (`approval = "agent"` trên `#[endpoint]`). Endpoint công khai (`x-public`)
//!   đứng ngoài.
//! - `mcp-approval` (`docs/mcp-tools.json`): tool khai `destructive` phải khai `requires_approval_for_agent`; và tool
//!   cùng việc với một endpoint mang `x-approval: "agent"` cũng vậy (MCP không làm được điều REST cấm). Chiều ngược
//!   lại thuộc `api-approval`: tool đòi duyệt cho agent thì endpoint cùng việc cũng phải đòi (agent gọi REST
//!   không được bỏ qua bước duyệt mà tool có). "Cùng việc" theo quy ước tên:
//!   `operationId` của endpoint là `<module>_<tên>` và tool là `<module>.<tên>`.
//!
//! Ngoại lệ có chủ đích ghi ở [`ALLOW_FILE`], mỗi dòng `<luật> <METHOD|TOOL> <đường dẫn|tên tool> # lý do` — lý do
//! bắt buộc. Dòng trỏ tới endpoint hay tool không còn tồn tại là lỗi: để lại thì endpoint sau này trùng đường dẫn được miễn
//! mà không ai xét. Dòng còn trỏ đúng nhưng không khớp vi phạm nào chỉ được cảnh báo (nhắc xoá).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::boundaries::Violation;

const OPENAPI_FILE: &str = "docs/openapi.json";
const MCP_FILE: &str = "docs/mcp-tools.json";
pub const ALLOW_FILE: &str = "xtask/approval-allow.txt";
const RULES: &[&str] = &["api-approval", "mcp-approval"];

/// Lệnh rủi ro mà đoạn cuối đường dẫn không nói lên được: (method, đường dẫn đầy đủ). Mọi lệnh cấp quyền (role,
/// permission, trần quyền, nhà cung cấp đăng nhập) nằm ở đây hay ở [`RISKY`].
const RISKY_OPERATIONS: &[(&str, &str)] = &[
    // Thay toàn bộ hạn mức (mặc định của mọi khách, hay của một khách; `{}` là gỡ hết), bản cũ không giữ.
    ("put", "/api/v1/kernel/limits"),
    ("put", "/api/v1/kernel/tenants/{id}/limits"),
    // Sửa permission của một role = đổi quyền của mọi người giữ role đó.
    ("put", "/api/v1/auth/roles/{id}"),
    // Mời người lạ kèm role.
    ("post", "/api/v1/auth/invitations"),
    // Cho nhân viên nền tảng vào hỗ trợ.
    ("post", "/api/v1/auth/support-grants"),
    // Chia một bản ghi cho người, cả một role hay một nút: cấp quyền trên bản ghi đó.
    ("post", "/api/v1/kernel/shares"),
    // Đặt mật khẩu cho tài khoản chưa có: người đặt đăng nhập được thay chủ tài khoản.
    ("put", "/api/v1/auth/users/{id}/password"),
    // Nhà cung cấp đăng nhập: role mặc định cho người đăng nhập qua nó, liên kết tài khoản theo email (hôm nay chỉ phiên
    // đăng nhập làm được — miễn trong xtask/approval-allow.txt; giữ ở đây để bỏ chặn phiên thì gate đòi duyệt).
    ("post", "/api/v1/auth/oidc-providers"),
    ("patch", "/api/v1/auth/oidc-providers/{id}"),
];

/// Đoạn cuối đường dẫn của lệnh ghi (không phải `DELETE`) bị coi là rủi ro: chạm tiền, xoá hay không hoàn tác được.
const RISKY: &[&str] = &[
    "adjust",
    "adjustments",
    // Bước duyệt của quy trình (thành viên chờ duyệt, lượt chạy tự động, API key): agent duyệt thay người
    // là bỏ qua chính bước kiểm của người.
    "approve",
    "cancel",
    "close",
    "delete",
    "erase",
    "change",
    "fulfil",
    "gift-cards",
    "issue",
    "mark-paid",
    "memberships",
    "merge",
    "move",
    "pay",
    "payments",
    "payouts",
    "promote",
    "purge",
    "refunds",
    "release",
    "replace",
    "retire",
    "reverse",
    "roles",
    "schedule",
    "send",
    "suspend",
    "transitions",
    "void",
    "vouchers",
];

pub struct Report {
    pub violations: Vec<Violation>,
    pub warnings: Vec<String>,
}

type Key = (&'static str, String, String);

pub fn check(root: &Path) -> Result<Report, String> {
    let openapi = read_json(root, OPENAPI_FILE)?;
    let tools = read_json(root, MCP_FILE)?;
    let allow_text = fs::read_to_string(root.join(ALLOW_FILE)).unwrap_or_default();
    let allowed = parse_allow(&allow_text)?;
    let mut found = operations(&openapi);
    found.extend(destructive_tools(&tools));
    found.extend(tools_of_approved_operations(&openapi, &tools));
    found.extend(operations_of_approved_tools(&openapi, &tools));
    let mut used = BTreeSet::new();
    let mut violations = Vec::new();
    for (key, message) in found {
        if allowed.contains(&key) {
            used.insert(key);
            continue;
        }
        let (rule, method, path) = key;
        let location = if method == "TOOL" {
            format!("{MCP_FILE} {path}")
        } else {
            format!("{OPENAPI_FILE} {method} {path}")
        };
        violations.push(Violation { rule, location, message });
    }
    let (missing, unused): (Vec<&Key>, Vec<&Key>) =
        allowed.difference(&used).partition(|key| !exists(key, &openapi, &tools));
    violations.extend(missing.into_iter().map(|(rule, method, path)| Violation {
        rule,
        location: ALLOW_FILE.to_owned(),
        message: format!("`{method} {path}` does not exist (any more); remove the line"),
    }));
    let warnings = unused
        .into_iter()
        .map(|(rule, method, path)| {
            format!(
                "warning: {ALLOW_FILE}: `{rule} {method} {path}` no longer matches a violation; remove the line"
            )
        })
        .collect();
    Ok(Report { violations, warnings })
}

/// Endpoint hay tool mà một dòng miễn trỏ tới có trong file sinh không.
fn exists((_, method, path): &Key, openapi: &Value, tools: &Value) -> bool {
    if method == "TOOL" {
        let mut listed = tools.get("tools").and_then(Value::as_array).into_iter().flatten();
        return listed.any(|tool| tool.get("name").and_then(Value::as_str) == Some(path.as_str()));
    }
    openapi
        .get("paths")
        .and_then(|paths| paths.get(path))
        .is_some_and(|item| item.get(method.to_lowercase()).is_some())
}

fn read_json(root: &Path, file: &str) -> Result<Value, String> {
    let text = fs::read_to_string(root.join(file)).map_err(|error| format!("{file}: {error}"))?;
    serde_json::from_str(&text).map_err(|error| format!("{file}: {error}"))
}

fn parse_allow(text: &str) -> Result<BTreeSet<Key>, String> {
    let mut entries = BTreeSet::new();
    for (index, line) in text.lines().enumerate() {
        let content = line.split('#').next().unwrap_or("").trim();
        if content.is_empty() {
            continue;
        }
        let fields: Vec<&str> = content.split_whitespace().collect();
        let [rule, method, path] = fields.as_slice() else {
            return Err(format!(
                "{ALLOW_FILE}:{}: expected `<rule> <METHOD|TOOL> <path|tool> # reason`",
                index + 1
            ));
        };
        let Some(rule) = RULES.iter().find(|known| *known == rule) else {
            return Err(format!("{ALLOW_FILE}:{}: unknown rule `{rule}`", index + 1));
        };
        let reason = line.split_once('#').map_or("", |(_, reason)| reason.trim());
        if reason.is_empty() {
            return Err(format!("{ALLOW_FILE}:{}: give the reason after `#`", index + 1));
        }
        entries.insert((*rule, (*method).to_owned(), (*path).to_owned()));
    }
    Ok(entries)
}

/// Lệnh rủi ro của REST chưa mang `x-approval: "agent"`.
fn operations(document: &Value) -> Vec<(Key, String)> {
    let Some(paths) = document.get("paths").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for (path, item) in paths {
        if !path.starts_with("/api/v1/") {
            continue;
        }
        let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        for method in ["post", "put", "patch", "delete"] {
            let Some(operation) = item.get(method) else { continue };
            let listed = RISKY_OPERATIONS.contains(&(method, path.as_str()));
            if method != "delete" && !RISKY.contains(&last) && !listed {
                continue;
            }
            if operation.get("x-public").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if operation.get("x-approval").and_then(Value::as_str) == Some("agent") {
                continue;
            }
            found.push((
                ("api-approval", method.to_uppercase(), path.clone()),
                "deletes, touches money or cannot be undone, but an AI agent's call runs without a person's \
                 approval; add `approval = \"agent\"` (or `(\"x-approval\" = json!(\"agent\"))` in \
                 `extensions`), or list it in xtask/approval-allow.txt with the reason"
                    .to_owned(),
            ));
        }
    }
    found
}

/// Tool `destructive` chưa khai `requires_approval_for_agent`.
fn destructive_tools(document: &Value) -> Vec<(Key, String)> {
    let Some(tools) = document.get("tools").and_then(Value::as_array) else {
        return Vec::new();
    };
    let flag = |tool: &Value, name: &str| {
        tool.pointer(&format!("/annotations/{name}")).and_then(Value::as_bool) == Some(true)
    };
    tools
        .iter()
        .filter(|tool| flag(tool, "destructive") && !flag(tool, "requires_approval_for_agent"))
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .map(|name| {
            (
                ("mcp-approval", "TOOL".to_owned(), name.to_owned()),
                "is destructive but an AI agent's call runs without a person's approval; add \
                 `.requires_approval_for_agent()` (and `approval = \"agent\"` on its REST endpoint), or list \
                 it in xtask/approval-allow.txt with the reason"
                    .to_owned(),
            )
        })
        .collect()
}

/// Tool cùng việc với endpoint có `x-approval: "agent"` (`operationId` `<module>_<tên>` ↔ tool `<module>.<tên>`) mà
/// chưa khai `requires_approval_for_agent`.
fn tools_of_approved_operations(openapi: &Value, tools: &Value) -> Vec<(Key, String)> {
    let mut approved = BTreeSet::new();
    for (path, item) in openapi.get("paths").and_then(Value::as_object).into_iter().flatten() {
        let Some(module) = path.strip_prefix("/api/v1/").and_then(|rest| rest.split('/').next())
        else {
            continue;
        };
        for operation in item.as_object().into_iter().flat_map(|item| item.values()) {
            if operation.get("x-approval").and_then(Value::as_str) != Some("agent") {
                continue;
            }
            let Some(name) = operation
                .get("operationId")
                .and_then(Value::as_str)
                .and_then(|id| id.strip_prefix(&format!("{module}_")))
            else {
                continue;
            };
            approved.insert(format!("{module}.{name}"));
        }
    }
    let flag = |tool: &Value, name: &str| {
        tool.pointer(&format!("/annotations/{name}")).and_then(Value::as_bool) == Some(true)
    };
    tools
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|tool| !flag(tool, "requires_approval_for_agent") && !flag(tool, "destructive"))
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .filter(|name| approved.contains(*name))
        .map(|name| {
            (
                ("mcp-approval", "TOOL".to_owned(), name.to_owned()),
                "does what a REST endpoint marked `x-approval: \"agent\"` does (same name), but an AI agent's \
                 call runs without a person's approval; add `.requires_approval_for_agent()`"
                    .to_owned(),
            )
        })
        .collect()
}

/// Endpoint cùng việc với một tool `requires_approval_for_agent` (`<module>.<tên>` ↔ `operationId` `<module>_<tên>`)
/// mà chưa mang `x-approval: "agent"`.
fn operations_of_approved_tools(openapi: &Value, tools: &Value) -> Vec<(Key, String)> {
    let approved: BTreeSet<String> = tools
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|tool| {
            tool.pointer("/annotations/requires_approval_for_agent").and_then(Value::as_bool)
                == Some(true)
        })
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .map(|name| name.replacen('.', "_", 1))
        .collect();
    let mut found = Vec::new();
    for (path, item) in openapi.get("paths").and_then(Value::as_object).into_iter().flatten() {
        if !path.starts_with("/api/v1/") {
            continue;
        }
        for (method, operation) in item.as_object().into_iter().flatten() {
            let Some(id) = operation.get("operationId").and_then(Value::as_str) else { continue };
            if !approved.contains(id)
                || operation.get("x-approval").and_then(Value::as_str) == Some("agent")
                || operation.get("x-public").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            found.push((
                ("api-approval", method.to_uppercase(), path.clone()),
                "does what an MCP tool marked `requires_approval_for_agent` does (same name), but an AI agent's \
                 call through REST runs without a person's approval; add `approval = \"agent\"`"
                    .to_owned(),
            ));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn delete_va_dong_tu_rui_ro_can_duyet() {
        let document = json!({"paths": {
            "/api/v1/x/{id}": {"delete": {}, "patch": {}},
            "/api/v1/x/{id}/refunds": {"post": {}},
            "/api/v1/x/{id}/approved": {"delete": {"x-approval": "agent"}},
            "/api/v1/x/public/{id}/cancel": {"post": {"x-public": true}},
        }});
        let keys: Vec<_> = operations(&document).into_iter().map(|(key, _)| key).collect();
        assert_eq!(
            keys,
            [
                ("api-approval", "DELETE".to_owned(), "/api/v1/x/{id}".to_owned()),
                ("api-approval", "POST".to_owned(), "/api/v1/x/{id}/refunds".to_owned()),
            ]
        );
    }

    #[test]
    fn tool_destructive_can_duyet() {
        let document = json!({"tools": [
            {"name": "x.a", "annotations": {"destructive": true, "requires_approval_for_agent": false}},
            {"name": "x.b", "annotations": {"destructive": true, "requires_approval_for_agent": true}},
            {"name": "x.c", "annotations": {"destructive": false, "requires_approval_for_agent": false}},
        ]});
        let names: Vec<_> =
            destructive_tools(&document).into_iter().map(|((_, _, name), _)| name).collect();
        assert_eq!(names, ["x.a"]);
    }

    #[test]
    fn tool_cung_viec_voi_endpoint_can_duyet_cung_can_duyet() {
        let openapi = json!({"paths": {
            "/api/v1/x/{id}/approve": {"post": {"operationId": "x_approve_change", "x-approval": "agent"}},
            "/api/v1/x/{id}": {"patch": {"operationId": "x_update_thing"}},
        }});
        let tools = json!({"tools": [
            {"name": "x.approve_change", "annotations": {"destructive": false, "requires_approval_for_agent": false}},
            {"name": "x.update_thing", "annotations": {"destructive": false, "requires_approval_for_agent": false}},
            {"name": "y.approve_change", "annotations": {"destructive": false, "requires_approval_for_agent": false}},
        ]});
        let names: Vec<_> = tools_of_approved_operations(&openapi, &tools)
            .into_iter()
            .map(|((_, _, name), _)| name)
            .collect();
        assert_eq!(names, ["x.approve_change"]);
    }

    #[test]
    fn endpoint_cung_viec_voi_tool_can_duyet_cung_can_duyet() {
        let openapi = json!({"paths": {
            "/api/v1/x/{id}/finalize": {"post": {"operationId": "x_finalize_thing"}},
            "/api/v1/x/{id}/close": {"post": {"operationId": "x_close_thing", "x-approval": "agent"}},
            "/api/v1/x/{id}": {"patch": {"operationId": "x_update_thing"}},
        }});
        let tools = json!({"tools": [
            {"name": "x.finalize_thing", "annotations": {"requires_approval_for_agent": true}},
            {"name": "x.close_thing", "annotations": {"requires_approval_for_agent": true}},
            {"name": "x.update_thing", "annotations": {"requires_approval_for_agent": false}},
        ]});
        let keys: Vec<_> = operations_of_approved_tools(&openapi, &tools)
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(
            keys,
            [("api-approval", "POST".to_owned(), "/api/v1/x/{id}/finalize".to_owned())]
        );
    }

    /// Dòng miễn trỏ tới endpoint / tool không có: lỗi. Còn trỏ đúng mà không cần nữa: chỉ cảnh báo.
    #[test]
    fn dong_mien_tro_toi_thu_khong_con_la_loi() {
        let root = std::env::temp_dir().join(format!("autoxide-approval-{}", std::process::id()));
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::create_dir_all(root.join("xtask")).unwrap();
        let openapi = json!({"paths": {
            "/api/v1/x/{id}": {"delete": {}, "get": {}},
            "/api/v1/x/{id}/approved": {"delete": {"x-approval": "agent"}},
        }});
        let tools = json!({"tools": [{"name": "x.a", "annotations": {"destructive": true}}]});
        fs::write(root.join(OPENAPI_FILE), openapi.to_string()).unwrap();
        fs::write(root.join(MCP_FILE), tools.to_string()).unwrap();
        let lines = [
            "api-approval DELETE /api/v1/x/{id} # needed",
            "mcp-approval TOOL x.a # needed",
            "api-approval DELETE /api/v1/x/{id}/approved # no longer needed",
            "api-approval DELETE /api/v1/gone/{id} # path removed",
            "api-approval POST /api/v1/x/{id} # method removed",
            "mcp-approval TOOL x.gone # tool removed",
        ];
        fs::write(root.join(ALLOW_FILE), lines.join("\n")).unwrap();

        let report = check(&root).unwrap();

        let _ = fs::remove_dir_all(&root);
        let messages: Vec<_> = report.violations.iter().map(|found| &found.message).collect();
        assert_eq!(messages.len(), 3, "{messages:?}");
        for gone in ["DELETE /api/v1/gone/{id}", "POST /api/v1/x/{id}", "TOOL x.gone"] {
            assert!(
                messages.iter().any(|message| message.contains(&format!("`{gone}`"))),
                "{messages:?}"
            );
        }
        assert!(report.violations.iter().all(|found| found.location == ALLOW_FILE));
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        assert!(report.warnings[0].contains("/approved"));
    }

    #[test]
    fn dong_cho_phep_phai_co_ly_do() {
        assert!(parse_allow("api-approval DELETE /api/v1/x # ").is_err());
        assert!(parse_allow("api-approval DELETE /api/v1/x").is_err());
        assert!(parse_allow("nope DELETE /api/v1/x # r").is_err());
        assert_eq!(parse_allow("mcp-approval TOOL x.a # vì sao").unwrap().len(), 1);
    }
}
