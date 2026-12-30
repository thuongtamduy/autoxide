//! Tools whose command waits for a person's approval when an AI agent calls it.

use serde_json::{Map, Value};

use super::Tool;
use crate::access::Principal;
use crate::error::Error;

/// What a call of a tool waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// Nothing: it runs.
    No,
    /// A person's approval, which only the REST endpoint can ask for.
    AskOverRest,
    /// A person's approval, which the MCP endpoint asks for itself.
    AskHere,
}

impl Tool {
    /// Risky command: the corresponding REST declares `x-approval: "agent"`. When an agent
    /// calls this tool it is rejected (`approval_required`) and pointed to the REST endpoint to ask a person
    /// to approve - MCP cannot do what REST forbids.
    pub fn requires_approval_for_agent(mut self) -> Self {
        self.approval_for_agent = true;
        self
    }

    /// Every call through MCP waits for a person's approval, whoever is signed in: an AI agent, but also a person's own
    /// session, a service account or an app, since a program sends the call. The first call records the approval
    /// request and answers the error `kernel.approval_pending`; a person approves it outside MCP (the one whose session
    /// sent it may, if they hold its permissions); the same call then runs once, with no more than the caller could do
    /// when they asked and no more than the approver may do.
    ///
    /// Includes [`requires_approval_for_agent`](Self::requires_approval_for_agent): the REST endpoint declares
    /// `approval = "agent"`, or an agent goes around the tool. A person calling REST does not wait. A tool whose
    /// input has an optional text field `version` (the record's version) then needs it in every call.
    pub fn requires_approval_over_mcp(mut self) -> Self {
        self.approval_for_agent = true;
        self.approval_over_mcp = true;
        self
    }

    /// Xem [`requires_approval_over_mcp`](Self::requires_approval_over_mcp).
    pub fn needs_approval_over_mcp(&self) -> bool {
        self.approval_over_mcp
    }

    /// Like [`requires_approval_for_agent`](Self::requires_approval_for_agent), except when the input field `field` is
    /// exactly `value`: the REST endpoint declares the same `approval_unless`. Experimental tier: feature `unstable`.
    #[autoxide_macros::unstable_pub]
    pub fn requires_approval_for_agent_unless(
        mut self,
        field: &str,
        value: impl Into<Value>,
    ) -> Self {
        self.approval_for_agent = true;
        self.approval_unless.insert(field.to_owned(), value.into());
        self
    }

    /// The input values that spare the approval, set by
    /// [`requires_approval_for_agent_unless`](Self::requires_approval_for_agent_unless). Experimental tier: feature
    /// `unstable`.
    #[autoxide_macros::unstable_pub]
    pub fn approval_unless(&self) -> &Map<String, Value> {
        &self.approval_unless
    }

    /// Xem [`requires_approval_for_agent`](Self::requires_approval_for_agent).
    pub fn needs_approval_for_agent(&self) -> bool {
        self.approval_for_agent
    }

    /// What the call of `principal` with `arguments` waits for.
    pub(crate) fn wait_for(&self, principal: &Principal, arguments: &Value) -> Wait {
        let spared = !self.approval_unless.is_empty()
            && arguments.as_object().is_some_and(|given| {
                crate::ops::approvals::unless::holds_all(&self.approval_unless, given)
            });
        if spared {
            return Wait::No;
        }
        if self.approval_over_mcp && principal.via_mcp() {
            return Wait::AskHere;
        }
        if self.approval_for_agent && principal.actor_kind() == crate::access::ActorKind::Agent {
            return Wait::AskOverRest;
        }
        Wait::No
    }

    /// The refusal of a call whose approval MCP cannot ask for ([`Wait::AskOverRest`]).
    pub(crate) fn approval_required(&self) -> Error {
        Error::forbidden(
            "approval_required",
            "Tool `{tool}` needs a person's approval when an agent calls it, and MCP cannot ask for one: \
             call the REST endpoint that does the same. It answers 202 with an approval request; once a \
             person approves it, send the same request again with the header `Autoxide-Approval: <id>`.",
        )
        .with_param("tool", self.name.clone())
    }

    /// What `tools/list` adds to the description of a tool whose every MCP call waits; empty for any other.
    pub(crate) fn approval_note(&self) -> String {
        if !self.approval_over_mcp {
            return String::new();
        }
        let unless = match self.approval_unless.is_empty() {
            true => String::new(),
            false => format!(
                ", except one with {}",
                crate::ops::approvals::unless::listed(&self.approval_unless)
            ),
        };
        format!(
            " Every call waits for a person's approval{unless}: the first call asks for it and answers \
             `kernel.approval_pending`; once a person approved it, call again with exactly the same arguments."
        )
    }

    /// What is wrong with the declared exceptions: a field the input does not have would never spare a call.
    pub(super) fn approval_problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        for field in self.approval_unless.keys() {
            let declared = self.input_schema.pointer("/properties").and_then(|all| all.get(field));
            if declared.is_none() {
                problems.push(format!(
                    "tool `{}`: `requires_approval_for_agent_unless` names `{field}`, which its input does not have",
                    self.name
                ));
            }
        }
        problems
    }
}
