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
    /// The caller of a command that is about to wait for a person, for the checks before asking: an API key or an OAuth
    /// client, which can never re-confirm, is not asked to, since the person who approves it does. It does not make the
    /// command approved.
    //
    // Phiên của người thì vẫn bị đòi: họ xác nhận được, và chính sách của họ có thể chặt hơn của người duyệt (vào từ khách
    // khác thì mang mức chặt hơn của hai khách), nên lần duyệt không thay được.
    #[must_use]
    pub(crate) fn asking_approval(self) -> Self {
        if self.is_session() { self } else { self.never_asked_to_confirm() }
    }

    fn never_asked_to_confirm(mut self) -> Self {
        self.step_up = self.step_up.map(super::StepUp::not_enforced);
        self
    }

    /// Marks a command a person approved (the approval layer, after the approver re-confirmed): nothing asks the API key or
    /// OAuth client that sent it to re-confirm, neither [`require_fresh`](Self::require_fresh) nor a sensitive permission. A
    /// person's own session still answers for itself. Which permissions the tenant marked as sensitive stays known.
    //
    // Client OAuth mang chính sách xác nhận lại của khách mà không bao giờ xác nhận được: còn hỏi thì lệnh đã duyệt vẫn bị từ
    // chối, xin lại bao nhiêu lần cũng vậy.
    #[must_use]
    pub(crate) fn approved_by_person(self, approval: CommandApproval) -> Self {
        let mut approved = self.asking_approval();
        approved.approved = Some(Arc::new(Approved { approval, people: None }));
        approved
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
        // Người duyệt đã xác nhận lúc duyệt; phiên đó có thể đã cũ hay đã hết, không hỏi họ lần nữa.
        let approver = approver.never_asked_to_confirm();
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
         without `Autoxide-Approval` (over MCP: call the tool again), and someone who may do it themselves decides.",
    )
    .with_param("reason", reason)
}

#[cfg(test)]
mod tests {
    // Từng người đứng sau một lệnh đã duyệt bị hỏi riêng, và câu từ chối nói đúng ai thiếu.

    use super::super::ActorKind;
    use super::*;
    use crate::error::FieldError;
    use crate::time::Timestamp;

    const GIVE: &str = "demo.give";
    const TOO_NARROW: &str = "kernel.approval_too_narrow";

    fn holding(user: u128, names: &[&str]) -> Principal {
        Principal::new(Uuid::from_u128(user), names.iter().map(|name| (*name).to_owned()))
    }

    fn robot(names: &[&str]) -> Principal {
        holding(1, names).via_api_key(Uuid::from_u128(10)).with_actor_kind(ActorKind::Agent)
    }

    // Lệnh đã duyệt: agent lúc này có `now`, lúc xin có `asked`; người duyệt (người 2) có `approver`.
    fn command(
        now: &[&'static str],
        asked: &[&'static str],
        approver: &[&'static str],
    ) -> Principal {
        let approval = CommandApproval {
            id: Uuid::from_u128(5),
            approved_by: Uuid::from_u128(2),
            requested_at: Timestamp::now(),
        };
        // Như `within_approved`: agent chỉ còn phần có cả lúc này lẫn lúc xin.
        let common = |one: &[&'static str], other: &[&'static str]| -> Vec<&'static str> {
            one.iter().filter(|name| other.contains(name)).copied().collect()
        };
        let agent = common(now, asked);
        let both = common(&agent, approver);
        robot(&both).approved_between(approval, robot(now), robot(&agent), holding(2, approver))
    }

    fn needs_give(who: &Principal) -> Result<(), Error> {
        if who.allows(GIVE) {
            return Ok(());
        }
        Err(Error::forbidden("demo.own_refusal", "You cannot give this."))
    }

    // Mỗi hàng: agent lúc này, agent lúc xin, người duyệt, câu trả lời — như nhau dù luật hỏi trên phần chung hay từng người.
    #[test]
    fn tu_choi_noi_dung_ai_thieu() {
        let (yes, no): (&[&'static str], &[&'static str]) = (&[GIVE], &[]);
        for (now, asked, approver, expected) in [
            (yes, yes, yes, None),
            (yes, yes, no, Some(TOO_NARROW)),
            (yes, no, yes, Some(TOO_NARROW)),
            (yes, no, no, Some(TOO_NARROW)),
            (no, yes, yes, Some("demo.own_refusal")),
            (no, yes, no, Some("demo.own_refusal")),
            (no, no, yes, Some("demo.own_refusal")),
            (no, no, no, Some("demo.own_refusal")),
        ] {
            let run = command(now, asked, approver);
            let each = run.each_behind(needs_give).err();
            let common = run.ask(needs_give).err();
            let codes = [&each, &common].map(|error| error.as_ref().map(Error::code));
            assert_eq!(codes, [expected; 2], "{now:?} {asked:?} {approver:?}");
        }
        // Người gọi thường: một mình họ, câu của chính luật.
        let plain = holding(1, no);
        assert_eq!(plain.behind(), [&plain]);
        assert!(plain.alone().is_none());
        assert_eq!(plain.each_behind(needs_give).unwrap_err().code(), "demo.own_refusal");
        assert_eq!(plain.ask(needs_give).unwrap_err().code(), "demo.own_refusal");
    }

    // Luật tách vai (giữ quyền soát thì không được trao): agent nhận quyền soát SAU khi xin nên phần đã duyệt không có nó;
    // người duyệt giữ nó nên bị từ chối. Câu trả lời phải nói về người duyệt, không đổ cho quyền agent mới có.
    #[test]
    fn nguoi_duyet_vuong_thi_noi_ve_nguoi_duyet() {
        const AUDIT: &str = "demo.audit";
        let apart = |who: &Principal| {
            if who.allows(AUDIT) {
                return Err(Error::forbidden("demo.own_refusal", "Auditors do not give."));
            }
            Ok(())
        };
        let run = command(&[GIVE, AUDIT], &[GIVE], &[GIVE, AUDIT]);
        assert_eq!(run.each_behind(apart).unwrap_err().code(), TOO_NARROW);
        // Chính agent vướng từ lúc xin: câu của nó.
        let run = command(&[GIVE, AUDIT], &[GIVE, AUDIT], &[GIVE]);
        assert_eq!(run.each_behind(apart).unwrap_err().code(), "demo.own_refusal");
        assert!(command(&[GIVE], &[GIVE], &[GIVE]).each_behind(apart).is_ok());
    }

    // Hỏi lần lượt agent rồi người duyệt, mỗi người với quyền của chính họ.
    #[test]
    fn hoi_dung_nguoi_theo_thu_tu() {
        let run = command(&[GIVE, "demo.new"], &[GIVE], &[GIVE, "demo.other"]);
        let mut asked = Vec::new();
        run.each_behind(|who| {
            asked.push((who.user_id(), who.allows("demo.other"), who.allows("demo.new")));
            Ok(())
        })
        .unwrap();
        assert_eq!(asked, [(Uuid::from_u128(1), false, false), (Uuid::from_u128(2), true, false)]);
        let alone = run.alone().unwrap();
        assert!(alone.allows("demo.new"), "một mình: quyền agent có lúc này");
        // Người đứng sau, hỏi riêng, không còn là một lệnh có nhiều người.
        assert!(alone.alone().is_none() && alone.approval().is_some());
    }

    // Luật về một tài khoản ("không phải cho chính mình"): chỉ đổi câu khi đó là người duyệt mà không phải người gọi.
    #[test]
    fn cau_tu_choi_ve_mot_tai_khoan() {
        let refusal = || Error::forbidden("demo.not_yourself", "Not for yourself.");
        let run = command(&[GIVE], &[GIVE], &[GIVE]);
        let about = |caller: &Principal, person: u128| {
            caller.refusal_about(Uuid::from_u128(person), refusal()).code().to_owned()
        };
        assert_eq!(about(&run, 2), TOO_NARROW, "người duyệt");
        assert_eq!(about(&run, 1), "demo.not_yourself", "chính agent");
        assert_eq!(about(&run, 3), "demo.not_yourself", "người khác");
        assert_eq!(about(&holding(2, &[]), 2), "demo.not_yourself", "không phải lệnh đã duyệt");
        // Chủ agent tự duyệt: người gọi cũng là người duyệt, câu của chính họ.
        let approval = CommandApproval {
            id: Uuid::from_u128(5),
            approved_by: Uuid::from_u128(1),
            requested_at: Timestamp::now(),
        };
        let own = robot(&[]).approved_between(approval, robot(&[]), robot(&[]), holding(1, &[]));
        assert_eq!(about(&own, 1), "demo.not_yourself");
    }

    // Lỗi tạm giữ nguyên (gửi lại là được); lỗi đầu vào của người duyệt giữ từng ô sai; câu đã nói về người duyệt không bọc thêm.
    #[test]
    fn loi_tam_va_o_sai_giu_nguyen() {
        let busy = || Error::unavailable("demo.busy", "Try again.");
        assert_eq!(of_approver(busy()).code(), "demo.busy");
        let own = Error::forbidden("demo.own_refusal", "No.");
        assert_eq!(who_lacks(busy(), Err::<(), _>(own)).code(), "demo.busy");
        let field = Error::validation(vec![FieldError::new("role_ids", "exceeds_own", "too much")]);
        let told = of_approver(field);
        assert_eq!((told.code(), told.fields().len()), (TOO_NARROW, 1));
        let again = of_approver(told);
        assert_eq!(again.params().collect::<Vec<_>>(), [("reason", "validation_failed")]);
    }
}
