//! Work a tool starts in the background (an export, a tenant move, an import), followed as an MCP **task**
//! (the `io.modelcontextprotocol/tasks` extension of the 2026-07-28 specification).
//!
//! The tool itself does not change: it queues the work and returns its state, as today. It declares with
//! [`Tool::runs_in_background`](super::Tool::runs_in_background) which of its module's tools reads that state
//! again, which field holds it, and which states mean "still working", "done" or "cancelled" (anything else
//! means "failed"). A client that declares the tasks extension then gets a task instead of the state:
//! `tasks/get` calls the status tool, `tasks/cancel` the cancel tool, both as the caller, through the same
//! permission and plan checks as `tools/call` — a task can do nothing the caller could not do with the tools.

use serde_json::Value;

/// How to follow and cancel the work a tool starts in the background. Build with [`Background::new`].
#[derive(Debug, Clone)]
pub struct Background {
    status_tool: &'static str,
    arguments: fn(&Value) -> Option<Value>,
    field: &'static str,
    working: &'static [&'static str],
    completed: &'static [&'static str],
    cancelled: &'static [&'static str],
    cancel_tool: Option<&'static str>,
}

/// Where a background work is, as an MCP task status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TaskStatus {
    Working,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    /// The status as the MCP task protocol writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Working => "working",
            TaskStatus::Completed => "completed",
            TaskStatus::Failed => "failed",
            TaskStatus::Cancelled => "cancelled",
        }
    }
}

impl Background {
    /// The work is read again by tool `status_tool` (short name, a tool of the same module), called with the
    /// arguments `arguments` builds from the started tool's result (the value under `data`; `None`: nothing
    /// was started, e.g. a dry run, and the result is returned as is). Its state is the string field `field`
    /// of the status tool's result.
    pub const fn new(
        status_tool: &'static str,
        field: &'static str,
        arguments: fn(&Value) -> Option<Value>,
    ) -> Self {
        Background {
            status_tool,
            arguments,
            field,
            working: &[],
            completed: &[],
            cancelled: &[],
            cancel_tool: None,
        }
    }

    /// States meaning the work goes on (e.g. `pending`, `running`).
    #[must_use]
    pub const fn working(mut self, states: &'static [&'static str]) -> Self {
        self.working = states;
        self
    }

    /// States meaning the work is done and its result is ready (e.g. `ready`).
    #[must_use]
    pub const fn completed(mut self, states: &'static [&'static str]) -> Self {
        self.completed = states;
        self
    }

    /// States meaning someone cancelled the work.
    #[must_use]
    pub const fn cancelled(mut self, states: &'static [&'static str]) -> Self {
        self.cancelled = states;
        self
    }

    /// The tool (short name, same module) that cancels the work, called with the same arguments as the
    /// status tool. Without it the work cannot be cancelled.
    #[must_use]
    pub const fn cancel_with(mut self, tool: &'static str) -> Self {
        self.cancel_tool = Some(tool);
        self
    }

    /// Short name of the status tool.
    pub fn status_tool(&self) -> &'static str {
        self.status_tool
    }

    /// Short name of the cancel tool, if any.
    pub fn cancel_tool(&self) -> Option<&'static str> {
        self.cancel_tool
    }

    /// Arguments of the status (and cancel) tool for a result `data`; `None` when nothing runs in the
    /// background.
    pub fn arguments(&self, data: &Value) -> Option<Value> {
        (self.arguments)(data)
    }

    /// The task status of a result `data` of the status tool (or of the started tool); `None` when the field
    /// is missing.
    pub fn status(&self, data: &Value) -> Option<TaskStatus> {
        let state = data.get(self.field)?.as_str()?;
        Some(if self.working.contains(&state) {
            TaskStatus::Working
        } else if self.completed.contains(&state) {
            TaskStatus::Completed
        } else if self.cancelled.contains(&state) {
            TaskStatus::Cancelled
        } else {
            TaskStatus::Failed
        })
    }

    /// A sentence for the client: the state, and `progress.done` / `progress.total` when the result has them.
    pub fn message(&self, data: &Value) -> String {
        let state = data.get(self.field).and_then(Value::as_str).unwrap_or("unknown");
        let done = data.pointer("/progress/done").and_then(Value::as_u64);
        let total = data.pointer("/progress/total").and_then(Value::as_u64);
        match (done, total) {
            (Some(done), Some(total)) => format!("{state}: {done} of {total}"),
            _ => state.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn export() -> Background {
        Background::new("get_export", "status", |data| Some(json!({"id": data.get("id")?})))
            .working(&["pending", "running"])
            .completed(&["ready"])
            .cancelled(&["cancelled"])
            .cancel_with("cancel_export")
    }

    #[test]
    fn trang_thai_doi_sang_trang_thai_task() {
        let background = export();
        assert_eq!(background.status(&json!({"status": "pending"})), Some(TaskStatus::Working));
        assert_eq!(background.status(&json!({"status": "ready"})), Some(TaskStatus::Completed));
        assert_eq!(background.status(&json!({"status": "cancelled"})), Some(TaskStatus::Cancelled));
        assert_eq!(background.status(&json!({"status": "expired"})), Some(TaskStatus::Failed));
        assert_eq!(background.status(&json!({"plan": []})), None);
        assert_eq!(background.arguments(&json!({"id": 7})), Some(json!({"id": 7})));
        assert_eq!(background.arguments(&json!({})), None);
    }

    #[test]
    fn cau_bao_tien_do() {
        let background = export();
        let running = json!({"status": "running", "progress": {"done": 3, "total": 10}});
        assert_eq!(background.message(&running), "running: 3 of 10");
        assert_eq!(background.message(&json!({"status": "ready"})), "ready");
    }
}
