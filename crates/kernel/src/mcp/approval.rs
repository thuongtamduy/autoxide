//! Tools whose command waits for a person's approval when an AI agent calls it.

use serde_json::{Map, Value};

use super::Tool;
use crate::access::Principal;
use crate::error::Error;

impl Tool {
    /// Risky command: the corresponding REST declares `x-approval: "agent"`. When an agent
    /// calls this tool it is rejected (`approval_required`) and pointed to the REST endpoint to ask a person
    /// to approve - MCP cannot do what REST forbids.
    pub fn requires_approval_for_agent(mut self) -> Self {
        self.approval_for_agent = true;
        self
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

    /// Refuses an agent calling a tool that needs a person's approval (see
    /// [`requires_approval_for_agent`](Self::requires_approval_for_agent)).
    pub(crate) fn check_approval(
        &self,
        principal: &Principal,
        arguments: &Value,
    ) -> Result<(), Error> {
        let spared = !self.approval_unless.is_empty()
            && arguments.as_object().is_some_and(|given| {
                crate::ops::approvals::unless::holds_all(&self.approval_unless, given)
            });
        if self.approval_for_agent
            && !spared
            && principal.actor_kind() == crate::access::ActorKind::Agent
        {
            return Err(Error::forbidden(
                "approval_required",
                "Tool `{tool}` needs a person's approval when an agent calls it, and MCP cannot ask for one: \
                 call the REST endpoint that does the same. It answers 202 with an approval request; once a \
                 person approves it, send the same request again with the header `Autoxide-Approval: <id>`.",
            )
            .with_param("tool", self.name.clone()));
        }
        Ok(())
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
