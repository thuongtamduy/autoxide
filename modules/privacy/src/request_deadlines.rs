//! Hạn của một yêu cầu về dữ liệu cá nhân, và lần nhắc kế tiếp theo các hạn đó.

use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration, Timestamp};

use crate::entity::Request;
use crate::rules::{RequestRule, RuleVersion, add_working_days};
use crate::service::{Due, reminder_after};

/// Đặt hạn phản hồi, hạn thực hiện (theo loại, bên thứ ba, gia hạn) và lần nhắc kế tiếp của `request`.
pub(crate) fn plan(
    request: &mut Request,
    rules: &RuleVersion,
    now: Timestamp,
) -> Result<(), Error> {
    let rule = rule_of(rules, &request.kind)?;
    // Dòng mới có hai hạn bằng lúc nhận (chưa tính): mọi hạn tính ra đều là hạn mới.
    let before = pending(request, rules);
    request.respond_by = add_working_days(request.received_at, rule.respond_working_days);
    let days = if request.third_parties { rule.third_party_days } else { rule.complete_days };
    request.due_at =
        request.received_at + Duration::from_days(days + i64::from(request.extension_days));
    request.remind_at = if request.closed_at.is_some() {
        None
    } else {
        reminder_after(request.remind_at, &before, &pending(request, rules), now)
    };
    Ok(())
}

/// Hạn chưa xong của một yêu cầu còn mở: phản hồi (khi chưa phản hồi) và thực hiện.
pub(crate) fn pending(request: &Request, rules: &RuleVersion) -> Vec<Due> {
    if request.closed_at.is_some() {
        return Vec::new();
    }
    let lead = Duration::from_hours(rules.reminders.request_hours_before);
    let due = |task, at| Due::new(task, request.received_at, at, lead);
    let mut deadlines = vec![due("complete", request.due_at)];
    if request.responded_at.is_none() {
        deadlines.push(due("respond", request.respond_by));
    }
    deadlines
}

pub(crate) fn rule_of<'a>(rules: &'a RuleVersion, kind: &str) -> Result<&'a RequestRule, Error> {
    rules
        .requests
        .get(kind)
        .ok_or_else(|| Error::internal(format!("privacy rules have no deadlines for `{kind}`")))
}
