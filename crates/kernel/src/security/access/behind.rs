//! Who is behind an approved command of an AI agent: the agent, and the person who approved it.
//!
//! The command runs with the permissions both have ([`Principal::bounded_by`]), which settles every rule that asks for
//! a permission. A rule that asks something else ("the caller's own record", "someone of this tenant", "not for yourself", "the
//! record was shared with the caller") is asked of each of them: [`Principal::behind`], [`Principal::each_behind`].

use std::sync::Arc;

use uuid::Uuid;

use super::{CommandApproval, Principal};
use crate::error::Error;

/// [`Error::with_reason`](crate::error::Error::with_reason) of a refusal that means "you hold less than this needs" and
/// names no `permission` parameter (e.g. giving a role that can do more than the caller). When such a command ran with less than the
/// agent holds, the agent is told so (403 `kernel.approval_too_narrow`) instead.
pub const BEYOND_CALLER: &str = "beyond_caller";

/// The approval of a command, with the two people it is asked of; `None` when both are the same person and nothing of the
/// approver needs asking (a command that needs no permission).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Approved {
    pub(super) approval: CommandApproval,
    people: Option<(Principal, Principal)>,
}

impl Principal {
    /// Marks an agent's command a person approved (the approval layer, after the approver re-confirmed): the
    /// command's own [`require_fresh`](Self::require_fresh) lets the agent's credential through.
    #[must_use]
    pub(crate) fn approved_by_person(mut self, approval: CommandApproval) -> Self {
        self.approved = Some(Arc::new(Approved { approval, people: None }));
        self
    }

    /// [`approved_by_person`](Self::approved_by_person) for a caller that is the common part of `agent` and `approver`.
    #[must_use]
    pub(crate) fn approved_between(
        mut self,
        approval: CommandApproval,
        agent: Principal,
        approver: Principal,
    ) -> Self {
        let agent = agent.approved_by_person(approval.clone());
        let approver = approver.approved_by_person(approval.clone());
        self.approved = Some(Arc::new(Approved { approval, people: Some((agent, approver)) }));
        self
    }

    /// Everyone a rule that is not a permission is asked of: the caller alone, or for an approved command of an AI agent,
    /// the agent (as it could act when it asked) and then the person who approved it, each with their own permissions.
    #[autoxide_macros::unstable_pub]
    pub fn behind(&self) -> Vec<&Principal> {
        match self.approved.as_deref() {
            Some(Approved { people: Some((agent, approver)), .. }) => vec![agent, approver],
            _ => vec![self],
        }
    }

    /// Asks `rule` of everyone [`behind`](Self::behind) the call: `Ok` when all of them pass. A refusal of the caller
    /// is returned as it is; one of the person who approved the command says so (403 `kernel.approval_too_narrow`), since the
    /// agent can do nothing about it but ask someone else.
    #[autoxide_macros::unstable_pub]
    pub fn each_behind(
        &self,
        mut rule: impl FnMut(&Principal) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for (position, who) in self.behind().into_iter().enumerate() {
            rule(who).map_err(|error| if position == 0 { error } else { of_approver(error) })?;
        }
        Ok(())
    }

    /// `error`, the refusal of a rule about the account `person` ("not for yourself"): as it is when they are the caller, like
    /// [`each_behind`](Self::each_behind) when they approved the command.
    #[autoxide_macros::unstable_pub]
    pub fn refusal_about(&self, person: Uuid, error: Error) -> Error {
        let approver = self.approval().is_some_and(|approval| approval.approved_by == person);
        if approver && person != self.user_id() { of_approver(error) } else { error }
    }
}

/// The refusal `error` of the person who approved the command, as the agent gets it.
//
// Lỗi tạm (database, "thử lại") giữ nguyên: không nói gì về người duyệt.
pub(super) fn of_approver(error: Error) -> Error {
    if crate::http::idempotency::is_retryable(&error) {
        return error;
    }
    // Lỗi đầu vào (422): từng ô sai cho agent biết người duyệt vướng ở đâu.
    error
        .fields()
        .iter()
        .fold(approval_too_narrow(error.code()), |refusal, field| refusal.with_field(field.clone()))
}

/// The answer to an approved command refused with the code `reason` because it runs with less than the agent holds.
//
// Câu của handler nói "bạn không có quyền này" thì sai với agent: lúc này nó có, chỉ là lúc xin chưa có, hay người duyệt không có.
pub(crate) fn approval_too_narrow(reason: &str) -> Error {
    Error::forbidden(
        "kernel.approval_too_narrow",
        "Nothing was done (`{reason}`): an approved command runs with no more than you could do when you asked and no more \
         than the person who approved it may do themselves, which is less than you may do now. Ask again: send the command \
         without `Autoxide-Approval`, and someone who may do it themselves decides.",
    )
    .with_param("reason", reason)
}
