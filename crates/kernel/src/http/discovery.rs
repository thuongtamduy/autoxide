//! Machine discovery beyond `/llms.txt`:
//!
//! - `/llms-full.txt`: `/llms.txt` followed by every operation (method, path, summary, permission, whether an AI agent's
//!   call waits for approval) and every MCP tool with its description — one file an agent can read to know the whole
//!   surface without fetching the OpenAPI document. Built once, after the OpenAPI document.
//! - `/.well-known/api-catalog` (RFC 9727): a linkset (RFC 9264) naming the REST API and the MCP endpoint, with their
//!   descriptions (`service-desc`), documentation (`service-doc`), metadata (`service-meta`) and health (`status`).

use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use serde_json::{Value, json};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::mcp::Tool;

/// Path of the full text for agents.
pub const LLMS_FULL_PATH: &str = "/llms-full.txt";
/// Media type of a linkset in JSON (RFC 9264).
const LINKSET_JSON: &str =
    "application/linkset+json; profile=\"https://www.rfc-editor.org/info/rfc9727\"";

/// What the catalog points to.
pub(super) struct CatalogInputs<'a> {
    /// `AUTOXIDE_HTTP_PUBLIC_URL` without a trailing `/`; links are relative when unset.
    pub(super) base: &'a str,
    pub(super) api_docs: bool,
    pub(super) mcp: bool,
    /// OAuth sign-in is on: the MCP entry links its protected resource metadata.
    pub(super) oauth: bool,
    pub(super) health: bool,
}

/// The linkset of the catalog.
pub(super) fn catalog(inputs: &CatalogInputs<'_>) -> Value {
    let base = inputs.base;
    let link = |path: &str, kind: &str| json!([{"href": format!("{base}{path}"), "type": kind}]);
    let mut api = json!({
        "anchor": format!("{base}{}", super::API_PREFIX),
        "service-desc": link(super::OPENAPI_PATH, "application/vnd.oai.openapi+json;version=3.1"),
        "service-meta": link(super::LLMS_PATH, "text/plain"),
    });
    if inputs.api_docs {
        api["service-doc"] = link(super::DOCS_PATH, "text/html");
    }
    if inputs.health {
        api["status"] = link("/health/ready", "application/json");
    }
    let mut linkset = vec![api];
    if inputs.mcp {
        // Mô tả tool của MCP lấy bằng `tools/list` trên chính endpoint; tài liệu cho người và agent là llms-full.
        let mut mcp = json!({
            "anchor": format!("{base}{}", super::MCP_PATH),
            "service-doc": link(LLMS_FULL_PATH, "text/plain"),
        });
        if inputs.oauth {
            mcp["service-meta"] = link(
                &format!("{}{}", super::oauth::PROTECTED_RESOURCE_PATH, super::MCP_PATH),
                "application/json",
            );
        }
        linkset.push(mcp);
    }
    json!({ "linkset": linkset })
}

/// `/llms-full.txt`: `llms` followed by every operation of `openapi` and every tool.
pub(super) fn render_full(llms: &str, openapi: &Value, tools: &[Tool]) -> String {
    let mut text = String::with_capacity(llms.len() * 8);
    text.push_str(llms);
    let _ = writeln!(text, "\n## Endpoints\n");
    let _ = writeln!(
        text,
        "Each line: method, path, summary; then the permission it needs (`public`: anyone, `signed in`: any \
         signed-in caller), and `approval` when an AI agent's call waits for a person (answers 202).\n"
    );
    if let Some(paths) = openapi.get("paths").and_then(Value::as_object) {
        for (path, item) in paths {
            for method in ["get", "post", "put", "patch", "delete"] {
                let Some(operation) = item.get(method) else { continue };
                let summary = operation.get("summary").and_then(Value::as_str).unwrap_or("");
                let _ = write!(text, "- `{} {path}`: {summary}", method.to_uppercase());
                let _ = write!(text, " [{}]", access(operation));
                if operation.get("x-approval").and_then(Value::as_str) == Some("agent") {
                    let unless = operation.get("x-approval-unless").and_then(Value::as_object);
                    let _ = write!(text, " [{}]", approval(unless));
                }
                let _ = writeln!(text);
            }
        }
    }
    if !tools.is_empty() {
        let _ = writeln!(text, "\n## MCP tools\n");
        for tool in tools {
            let mut notes = Vec::new();
            let permissions: Vec<String> =
                tool.permissions().map(|permission| format!("`{}`", permission.name())).collect();
            // Permission cần thêm (`also_requires`): mọi cái, nối bằng "and"; tool chỉ khai chúng thì không ghi
            // "signed in" (không phải ai đăng nhập cũng gọi được).
            let also: Vec<String> = tool
                .also_required()
                .iter()
                .map(|permission| format!("`{}`", permission.name()))
                .collect();
            notes.push(match (permissions.is_empty(), also.is_empty()) {
                (true, true) => "signed in".to_owned(),
                (true, false) => also.join(" and "),
                (false, true) => permissions.join(" or "),
                (false, false) => {
                    format!("{} and {}", permissions.join(" or "), also.join(" and "))
                }
            });
            if tool.is_read_only() {
                notes.push("read-only".to_owned());
            }
            if tool.is_destructive() {
                notes.push("destructive".to_owned());
            }
            if tool.needs_approval_over_mcp() {
                notes.push(format!("{} on every MCP call", approval(Some(tool.approval_unless()))));
            } else if tool.needs_approval_for_agent() {
                notes.push(approval(Some(tool.approval_unless())));
            }
            let _ = writeln!(
                text,
                "- `{}`: {} [{}]",
                tool.name(),
                tool.description(),
                notes.join(", ")
            );
        }
    }
    text
}

/// `approval`, and the input values that spare it.
fn approval(unless: Option<&serde_json::Map<String, Value>>) -> String {
    match unless.filter(|unless| !unless.is_empty()) {
        Some(unless) => {
            format!("approval unless {}", crate::ops::approvals::unless::listed(unless))
        }
        None => "approval".to_owned(),
    }
}

/// Who may call `operation`, from its `x-public` / `x-permissions` extensions.
fn access(operation: &Value) -> String {
    if operation.get("x-public").and_then(Value::as_bool) == Some(true) {
        return "public".to_owned();
    }
    let names: Vec<String> = operation
        .get("x-permissions")
        .and_then(Value::as_array)
        .map(|names| {
            names.iter().filter_map(Value::as_str).map(|name| format!("`{name}`")).collect()
        })
        .unwrap_or_default();
    if names.is_empty() { "signed in".to_owned() } else { names.join(" or ") }
}

/// Shared state: the full text (filled once the OpenAPI document exists) and the catalog.
#[derive(Clone)]
pub(super) struct Discovery {
    pub(super) full: Arc<OnceLock<axum::body::Bytes>>,
    pub(super) catalog: axum::body::Bytes,
}

/// `/llms-full.txt` and `/.well-known/api-catalog`.
pub(super) fn routes(state: Discovery) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(llms_full)).routes(routes!(api_catalog)).with_state(state)
}

/// Everything an AI agent needs to know about this server, in one text.
///
/// `/llms.txt` followed by every endpoint (method, path, summary, the permission it needs, whether an AI agent's call
/// waits for a person's approval) and every MCP tool with its description. Generated at start-up.
#[utoipa::path(
    get,
    path = "/llms-full.txt",
    extensions(("x-public" = json!(true))),
    tag = "health",
    operation_id = "llms_full_txt",
    responses((status = 200, description = "The full overview, as Markdown text.", content_type = "text/plain", body = String))
)]
async fn llms_full(State(state): State<Discovery>) -> impl IntoResponse {
    let text = state.full.get().cloned().unwrap_or_default();
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        text,
    )
}

/// API catalog of this server (RFC 9727).
///
/// A linkset (RFC 9264) with one entry for the REST API (`service-desc`: the OpenAPI document; `service-meta`:
/// `/llms.txt`; `service-doc`: the API reference when enabled; `status`: the readiness probe) and one for the MCP
/// endpoint when it exists (`service-doc`: `/llms-full.txt`; `service-meta`: its OAuth protected resource metadata, when
/// OAuth sign-in is on).
#[utoipa::path(
    get,
    path = "/.well-known/api-catalog",
    extensions(("x-public" = json!(true))),
    tag = "health",
    operation_id = "api_catalog",
    responses((status = 200, description = "The catalog, as `application/linkset+json`.", content_type = "application/linkset+json", body = Object))
)]
async fn api_catalog(State(state): State<Discovery>) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, LINKSET_JSON), (header::CACHE_CONTROL, "public, max-age=300")],
        state.catalog,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn danh_muc_neu_api_va_mcp() {
        let value = catalog(&CatalogInputs {
            base: "https://api.example.com",
            api_docs: true,
            mcp: true,
            oauth: true,
            health: true,
        });
        assert_eq!(value["linkset"][0]["anchor"], "https://api.example.com/api/v1");
        assert_eq!(
            value["linkset"][0]["service-desc"][0]["href"],
            "https://api.example.com/api/v1/openapi.json"
        );
        assert_eq!(value["linkset"][1]["anchor"], "https://api.example.com/mcp");
        assert_eq!(
            value["linkset"][1]["service-meta"][0]["href"],
            "https://api.example.com/.well-known/oauth-protected-resource/mcp"
        );
        let bare = catalog(&CatalogInputs {
            base: "",
            api_docs: false,
            mcp: false,
            oauth: false,
            health: false,
        });
        assert_eq!(bare["linkset"].as_array().unwrap().len(), 1);
        assert!(bare["linkset"][0].get("service-doc").is_none());
    }

    #[test]
    fn llms_full_liet_ke_endpoint_va_quyen() {
        let openapi = json!({"paths": {
            "/api/v1/x/{id}": {"delete": {"summary": "Delete x.", "x-permissions": ["x.write"], "x-approval": "agent"}},
            "/llms.txt": {"get": {"summary": "Overview.", "x-public": true}},
        }});
        let text = render_full("# Autoxide\n", &openapi, &[]);
        assert!(text.starts_with("# Autoxide\n"));
        assert!(
            text.contains("- `DELETE /api/v1/x/{id}`: Delete x. [`x.write`] [approval]"),
            "{text}"
        );
        assert!(text.contains("- `GET /llms.txt`: Overview. [public]"), "{text}");
    }
}
