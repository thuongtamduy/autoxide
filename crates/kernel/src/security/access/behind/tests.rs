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

/// Lệnh đã duyệt: agent lúc này có `now`, lúc xin có `asked`; người duyệt (người 2) có `approver`.
fn command(now: &[&str], asked: &[&str], approver: &[&str]) -> Principal {
    let approval = CommandApproval {
        id: Uuid::from_u128(5),
        approved_by: Uuid::from_u128(2),
        requested_at: Timestamp::now(),
    };
    let both: Vec<&str> = now
        .iter()
        .filter(|name| asked.contains(name) && approver.contains(name))
        .copied()
        .collect();
    robot(&both).approved_between(approval, robot(now), robot(asked), holding(2, approver))
}

fn needs_give(who: &Principal) -> Result<(), Error> {
    if who.allows(GIVE) {
        return Ok(());
    }
    Err(Error::forbidden("demo.own_refusal", "You cannot give this."))
}

/// Mỗi hàng: agent lúc này, agent lúc xin, người duyệt, câu trả lời — như nhau dù luật hỏi trên phần chung hay từng người.
#[test]
fn tu_choi_noi_dung_ai_thieu() {
    let (yes, no): (&[&str], &[&str]) = (&[GIVE], &[]);
    for (now, asked, approver, expected) in [
        (yes, yes, yes, None),
        (yes, yes, no, Some(TOO_NARROW)),
        (yes, no, yes, Some(TOO_NARROW)),
        (yes, no, no, Some(TOO_NARROW)),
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

/// Hỏi lần lượt agent rồi người duyệt, mỗi người với quyền của chính họ.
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

/// Luật về một tài khoản ("không phải cho chính mình"): chỉ đổi câu khi đó là người duyệt mà không phải người gọi.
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

/// Lỗi tạm giữ nguyên (gửi lại là được); lỗi đầu vào của người duyệt giữ từng ô sai; câu đã nói về người duyệt không bọc thêm.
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
