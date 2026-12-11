//! What the idempotency layer needs to know about MCP requests: which body is a `tools/call`, the fingerprint of
//! a request without its JSON-RPC `id`, and a stored answer given back with the retry's own `id`.

use std::sync::Arc;

use serde_json::Value;

use super::MCP_PATH;
use crate::error::Error;

/// Marker the idempotency layer puts on a `tools/call` sent with an `Idempotency-Key` that was already used for
/// a different request: the call is not run, the server answers a tool error (`isError`, with `code` and `message`
/// in the caller's language) like any other failure an agent can read, instead of a bare HTTP 422. The MCP
/// server (not the idempotency layer) builds the answer because only it holds the translations.
#[derive(Clone)]
pub(in crate::http) struct ReusedKey(pub(in crate::http) Arc<Error>);

fn on_endpoint(path: &str) -> bool {
    path == MCP_PATH || path.strip_prefix(MCP_PATH).is_some_and(|rest| rest.starts_with('/'))
}

/// Whether `body` is a JSON-RPC `tools/call` (with an `id`, so a response can be matched) sent to an MCP endpoint.
pub(in crate::http) fn is_tool_call(path: &str, body: &[u8]) -> bool {
    on_endpoint(path)
        && serde_json::from_slice::<Value>(body).is_ok_and(|request| {
            request.get("method").and_then(Value::as_str) == Some("tools/call")
                && request.get("id").is_some_and(|id| !id.is_null())
        })
}

/// The body of an MCP request without its JSON-RPC `id`, for the idempotency fingerprint: a client numbers every
/// attempt anew, so the `id` says nothing about whether two attempts are the same command. `None`: not an MCP
/// endpoint, or not JSON (the caller hashes the bytes as they are).
pub(in crate::http) fn fingerprint_body(path: &str, body: &[u8]) -> Option<Vec<u8>> {
    if !on_endpoint(path) {
        return None;
    }
    let mut request: Value = serde_json::from_slice(body).ok()?;
    match &mut request {
        Value::Object(object) => {
            object.remove("id");
        }
        Value::Array(items) => {
            for item in items.iter_mut().filter_map(Value::as_object_mut) {
                item.remove("id");
            }
        }
        _ => return None,
    }
    serde_json::to_vec(&request).ok()
}

/// A stored MCP answer for a retry: the `id` of the stored response is the first attempt's; the retry's own
/// `id` replaces it, so the client matches the answer to the request it just sent. Anything else is returned
/// as stored.
pub(in crate::http) fn stored_for_request(path: &str, request: &[u8], stored: Vec<u8>) -> Vec<u8> {
    if !on_endpoint(path) {
        return stored;
    }
    let id = serde_json::from_slice::<Value>(request)
        .ok()
        .and_then(|request| request.get("id").filter(|id| !id.is_null()).cloned());
    let (Some(id), Ok(Value::Object(mut answer))) = (id, serde_json::from_slice::<Value>(&stored))
    else {
        return stored;
    };
    if !answer.contains_key("id") {
        return stored;
    }
    answer.insert("id".to_owned(), id);
    serde_json::to_vec(&answer).unwrap_or(stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_trung_chi_ap_cho_tool_call_cua_endpoint_mcp() {
        let call = br#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"x.y"}}"#;
        assert!(is_tool_call("/mcp/notes", call));
        // Không phải tools/call, hay không phải endpoint MCP: để lớp REST trả 422.
        let list = br#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#;
        assert!(!is_tool_call("/mcp", list));
        assert!(!is_tool_call("/api/v1/notes", call));
        assert!(!is_tool_call("/mcpx", call));
    }

    #[test]
    fn dau_vet_bo_id_json_rpc_va_phat_lai_mang_id_moi() {
        let first = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"x"}}"#;
        let again = br#"{"jsonrpc":"2.0","id":"abc","method":"tools/call","params":{"name":"x"}}"#;
        assert_eq!(fingerprint_body("/mcp", first), fingerprint_body("/mcp", again));
        let other = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"y"}}"#;
        assert_ne!(fingerprint_body("/mcp", first), fingerprint_body("/mcp", other));
        assert!(fingerprint_body("/api/v1/x", first).is_none());
        let stored = br#"{"jsonrpc":"2.0","id":1,"result":{}}"#.to_vec();
        let replayed = stored_for_request("/mcp", again, stored.clone());
        let replayed: Value = serde_json::from_slice(&replayed).unwrap();
        assert_eq!(replayed["id"], "abc");
        assert_eq!(stored_for_request("/api/v1/x", again, stored.clone()), stored);
    }
}
