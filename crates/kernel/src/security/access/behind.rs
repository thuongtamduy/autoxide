//! Who is behind an approved command of an AI agent: the agent, and the person who approved it.
//!
//! The command runs with the permissions both have ([`Principal::bounded_by`]), which settles every rule that asks for
//! a permission. A rule that asks something else ("the caller's own record", "someone of this tenant", "not for yourself", "the
//! record was shared with the caller") is asked of each of them: [`Principal::behind`], [`Principal::each_behind`].

use std::sync::Arc;

use uuid::Uuid;

use super::{CommandApproval, Principal};
use crate::error::Error;

/// The approval of a command, with everyone it is asked of; `None` for one of those people alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Approved {
    pub(super) approval: CommandApproval,
    people: Option<People>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct People {
    /// The agent as it may act now, whatever it could do when it asked.
    now: Principal,
    /// The agent, with no more than it could do when it asked.
    agent: Principal,
    approver: Principal,
}

impl Principal {
    /// Marks an agent's command a person approved (the approval layer, after the approver re-confirmed): nothing asks the
    /// agent's credential to re-confirm, neither [`require_fresh`](Self::require_fresh) nor a sensitive permission. Which
    /// permissions the tenant marked as sensitive stays known.
    //
    // Client OAuth mang chính sách xác nhận lại của khách mà không bao giờ xác nhận được: còn hỏi thì lệnh đã duyệt vẫn bị từ
    // chối, xin lại bao nhiêu lần cũng vậy.
    #[must_use]
    pub(crate) fn approved_by_person(mut self, approval: CommandApproval) -> Self {
        self.step_up = self.step_up.map(super::StepUp::not_enforced);
        self.approved = Some(Arc::new(Approved { approval, people: None }));
        self
    }

    /// [`approved_by_person`](Self::approved_by_person) for a caller that is the common part of `agent` (what `now`, the
    /// agent resending the command, could already do when it asked) and `approver`.
    #[must_use]
    pub(crate) fn approved_between(
        self,
        approval: CommandApproval,
        now: Principal,
        agent: Principal,
        approver: Principal,
    ) -> Self {
        let [now, agent, approver] =
            [now, agent, approver].map(|who| who.approved_by_person(approval.clone()));
        let mut both = self.approved_by_person(approval.clone());
        both.approved =
            Some(Arc::new(Approved { approval, people: Some(People { now, agent, approver }) }));
        both
    }

    /// For an approved command of an AI agent, the agent as it may act now, without the limits of the approval: a rule the
    /// command failed is asked again of it, and [`who_lacks`] tells whose refusal to answer with. `None` for any other caller.
    /// Never decides what the command may do.
    #[autoxide_macros::unstable_pub]
    pub fn alone(&self) -> Option<&Principal> {
        self.approved.as_deref()?.people.as_ref().map(|people| &people.now)
    }

    /// Asks `rule` of the call. When an approved command of an AI agent is refused, the refusal says who lacks what the rule
    /// asks ([`who_lacks`]). Every check of a permission on [`Principal`] that returns an error does this by itself; a service
    /// does it for a rule of its own about how much the caller holds ("you cannot give more than you have").
    #[autoxide_macros::unstable_pub]
    pub fn ask<T>(&self, rule: impl Fn(&Principal) -> Result<T, Error>) -> Result<T, Error> {
        rule(self).map_err(|refused| match self.alone() {
            Some(alone) => who_lacks(refused, rule(alone)),
            None => refused,
        })
    }

    /// Everyone a rule that is not a permission is asked of: the caller alone, or for an approved command of an AI agent,
    /// the agent (as it could act when it asked) and then the person who approved it, each with their own permissions.
    #[autoxide_macros::unstable_pub]
    pub fn behind(&self) -> Vec<&Principal> {
        match self.approved.as_deref() {
            Some(Approved { people: Some(People { agent, approver, .. }), .. }) => {
                vec![agent, approver]
            }
            _ => vec![self],
        }
    }

    /// Asks `rule` of everyone [`behind`](Self::behind) the call: `Ok` when all of them pass. A refusal of the caller
    /// is returned as it is, unless they pass now and did not when they asked; that one, and one of the person who approved the
    /// command, says so (403 `kernel.approval_too_narrow`), since the agent can do nothing about it but ask again.
    #[autoxide_macros::unstable_pub]
    pub fn each_behind(
        &self,
        mut rule: impl FnMut(&Principal) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for (position, who) in self.behind().into_iter().enumerate() {
            let Err(refused) = rule(who) else { continue };
            return Err(match self.alone() {
                Some(_) if position > 0 => of_approver(refused),
                Some(alone) => who_lacks(refused, rule(alone)),
                None => refused,
            });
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

/// The answer to an approved command of an AI agent that `refused` a rule, given what the rule answers for the agent
/// [`alone`](Principal::alone): its own refusal when it does not pass either (someone else approving changes nothing), otherwise
/// 403 `kernel.approval_too_narrow`: the agent may do it, but could not when it asked, or the person who approved may not.
#[autoxide_macros::unstable_pub]
pub fn who_lacks<T>(refused: Error, alone: Result<T, Error>) -> Error {
    match alone {
        Err(own) if !crate::http::idempotency::is_retryable(&refused) => own,
        _ => of_approver(refused),
    }
}

/// The refusal `error` of the person who approved the command, as the agent gets it.
//
// Lỗi tạm (database, "thử lại") giữ nguyên: không nói gì về người duyệt.
pub(super) fn of_approver(error: Error) -> Error {
    if crate::http::idempotency::is_retryable(&error)
        || error.code() == "kernel.approval_too_narrow"
    {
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
fn approval_too_narrow(reason: &str) -> Error {
    Error::forbidden(
        "kernel.approval_too_narrow",
        "Nothing was done (`{reason}`): an approved command runs with no more than you could do when you asked and no more \
         than the person who approved it may do themselves, which is less than you may do now. Ask again: send the command \
         without `Autoxide-Approval`, and someone who may do it themselves decides.",
    )
    .with_param("reason", reason)
}

#[cfg(test)]
mod tests;
