//! MCP tasks (the `io.modelcontextprotocol/tasks` extension, spec 2026-07-28): a tool that starts work in the
//! background ([`Background`](crate::mcp::Background)) answers a client that declares the extension with a
//! task (`resultType: "task"`) instead of the work's first state; the client polls `tasks/get` and may send
//! `tasks/cancel`.
//!
//! The server keeps no task table. The task id is an opaque, unsigned token naming the tool that started the
//! work, the arguments of its status tool and the creation time. It grants nothing: `tasks/get` and
//! `tasks/cancel` call the status / cancel tool declared by that very tool, as the caller, through the same
//! permission, plan and quota checks as `tools/call`. A forged id can only make the caller call, with
//! arguments of their choice, a tool they could call anyway.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::protocol::{self, RpcError};
use super::transport::Caller;
use super::{McpServer, envelope, object};
use crate::error::{Error, ErrorKind};
use crate::mcp::{TaskStatus, Tool};

/// The extension's identifier, in `extensions` of the client and server capabilities.
pub(super) const EXTENSION: &str = "io.modelcontextprotocol/tasks";

/// How often the client should poll, in milliseconds.
const POLL_INTERVAL_MS: u64 = 2000;

/// What a task id carries.
#[derive(Debug, Serialize, Deserialize)]
struct Handle {
    /// Full name of the tool that started the work.
    tool: String,
    /// Arguments of its status and cancel tools.
    arguments: Value,
    /// When the task was created (RFC 3339).
    created_at: String,
}

fn encode(handle: &Handle) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(handle).unwrap_or_default())
}

fn decode(id: &str) -> Option<Handle> {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(id).ok()?).ok()
}

fn unknown_task() -> RpcError {
    RpcError::invalid_params(
        "Unknown task: it is not yours, or it no longer exists. Call the tool again to start new work.",
    )
}

/// The task fields shared by every answer.
fn task(id: &str, created_at: &str, status: TaskStatus, message: String) -> Map<String, Value> {
    object(json!({
        "taskId": id,
        "status": status.as_str(),
        "statusMessage": message,
        "createdAt": created_at,
        "lastUpdatedAt": crate::time::Timestamp::now().to_string(),
        // Không giữ bảng task: task sống chừng nào việc nền còn đọc được qua tool trạng thái.
        "ttlMs": Value::Null,
        "pollIntervalMs": POLL_INTERVAL_MS,
    }))
}

impl McpServer {
    /// After `tool` returned `value`: the `CreateTaskResult` when the caller's client takes tasks and the tool
    /// started work that is still going on; `None` returns the result as it is.
    pub(super) fn started_task(
        &self,
        tool: &Tool,
        value: &Value,
        caller: &Caller,
    ) -> Option<Map<String, Value>> {
        let background = tool.background()?;
        if !caller.tasks {
            return None;
        }
        let arguments = background.arguments(value)?;
        if background.status(value)? != TaskStatus::Working {
            return None;
        }
        let created_at = crate::time::Timestamp::now().to_string();
        let handle = Handle { tool: tool.name().to_owned(), arguments, created_at };
        let id = encode(&handle);
        let mut result =
            task(&id, &handle.created_at, TaskStatus::Working, background.message(value));
        result.insert("resultType".to_owned(), Value::from("task"));
        Some(result)
    }

    /// The started tool and one of the tools it names (`status` or `cancel`), when the caller may use both.
    fn follow_tool(
        &self,
        handle: &Handle,
        caller: &Caller,
        cancel: bool,
    ) -> Result<(&Tool, &Tool), RpcError> {
        let allowed = |name: &str| {
            self.tools.iter().find(|tool| tool.name() == name && tool.allows(&caller.principal))
        };
        let started = allowed(&handle.tool).ok_or_else(unknown_task)?;
        let background = started.background().ok_or_else(unknown_task)?;
        let module = started.name().split('.').next().unwrap_or_default();
        let short = if cancel {
            background.cancel_tool().ok_or_else(|| {
                RpcError::invalid_params(format!(
                    "The work of `{}` cannot be cancelled once started.",
                    started.name()
                ))
            })?
        } else {
            background.status_tool()
        };
        let follow = allowed(&format!("{module}.{short}")).ok_or_else(unknown_task)?;
        Ok((started, follow))
    }

    /// The error of a status or cancel call, as a protocol error (a missing record reads as an unknown task).
    fn task_error(&self, tool: &str, error: &Error, caller: &Caller) -> RpcError {
        match error.kind() {
            ErrorKind::NotFound => unknown_task(),
            _ => self.protocol_error(tool, error, caller.language),
        }
    }

    /// `tasks/get`: the work's state, read again with the status tool.
    pub(super) async fn get_task(
        &self,
        params: &Map<String, Value>,
        caller: &Caller,
    ) -> Result<Map<String, Value>, RpcError> {
        let id = params.get("taskId").and_then(Value::as_str).unwrap_or_default();
        let handle = decode(id).ok_or_else(unknown_task)?;
        let (started, status_tool) = self.follow_tool(&handle, caller, false)?;
        let background = started.background().ok_or_else(unknown_task)?;
        let value = self
            .invoke(status_tool, handle.arguments.clone(), caller)
            .await
            .map_err(|error| self.task_error(status_tool.name(), &error, caller))?;
        let status = background.status(&value).unwrap_or(TaskStatus::Failed);
        let mut result = task(id, &handle.created_at, status, background.message(&value));
        match status {
            TaskStatus::Completed => {
                // Như kết quả `tools/call` đồng bộ của tool đã bắt đầu việc.
                let mut call = protocol::tool_result(envelope(value));
                call.insert("resultType".to_owned(), Value::from("complete"));
                result.insert("result".to_owned(), Value::Object(call));
            }
            TaskStatus::Failed => {
                let reason =
                    value.get("error").and_then(Value::as_str).unwrap_or("no reason given");
                let error = RpcError::new(
                    protocol::code::INTERNAL_ERROR,
                    format!("The background work of `{}` failed: {reason}", started.name()),
                )
                .with_data(envelope(value));
                result.insert("error".to_owned(), error.into_message(None)["error"].clone());
            }
            TaskStatus::Working | TaskStatus::Cancelled => {}
        }
        Ok(result)
    }

    /// `tasks/cancel`: calls the cancel tool; acknowledged with an empty result (the work stops as soon as it
    /// can — `tasks/get` shows `cancelled`, or the state it reached first).
    pub(super) async fn cancel_task(
        &self,
        params: &Map<String, Value>,
        caller: &Caller,
    ) -> Result<Map<String, Value>, RpcError> {
        let id = params.get("taskId").and_then(Value::as_str).unwrap_or_default();
        let handle = decode(id).ok_or_else(unknown_task)?;
        let (_, cancel_tool) = self.follow_tool(&handle, caller, true)?;
        self.invoke(cancel_tool, handle.arguments, caller)
            .await
            .map_err(|error| self.task_error(cancel_tool.name(), &error, caller))?;
        Ok(Map::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ma_task_doc_lai_duoc_ma_hong_thi_khong() {
        let handle = Handle {
            tool: "kernel.export_tenant".to_owned(),
            arguments: json!({"export_id": "x"}),
            created_at: "2026-12-02T00:00:00Z".to_owned(),
        };
        let back = decode(&encode(&handle)).unwrap();
        assert_eq!(back.tool, "kernel.export_tenant");
        assert_eq!(back.arguments, json!({"export_id": "x"}));
        assert!(decode("%%").is_none());
        assert!(decode(&URL_SAFE_NO_PAD.encode("{}")).is_none());
    }
}
