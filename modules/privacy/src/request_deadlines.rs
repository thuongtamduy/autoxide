//! Hạn của một yêu cầu về dữ liệu cá nhân, và lần nhắc kế tiếp theo các hạn đó.

use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration, Timestamp};

use crate::entity::Request;
use crate::rules::{RequestRule, RuleVersion, add_working_days};
use crate::service::{Due, first_reminder, keep_due, next_reminder};

/// Đặt hạn phản hồi, hạn thực hiện (theo loại, bên thứ ba, gia hạn) và lần nhắc kế tiếp của `request`.
pub(crate) fn plan(
    request: &mut Request,
    rules: &RuleVersion,
    now: Timestamp,
) -> Result<(), Error> {
    let rule = rule_of(rules, &request.kind)?;
    let due_before = request.due_at;
    request.respond_by = add_working_days(request.received_at, rule.respond_working_days);
    let days = if request.third_parties { rule.third_party_days } else { rule.complete_days };
    request.due_at =
        request.received_at + Duration::from_days(days + i64::from(request.extension_days));
    request.remind_at = if request.closed_at.is_some() {
        None
    } else {
        let deadlines = pending(request, rules);
        // Hạn bị rút ngắn (thôi có bên thứ ba) có thể đã tới mốc nhắc hay đã qua: nhắc ngay, như việc ghi trễ.
        let next = if request.due_at < due_before {
            first_reminder(&deadlines, now)
        } else {
            next_reminder(&deadlines, now)
        };
        keep_due(request.remind_at, next, now)
    };
    Ok(())
}

/// Hạn chưa xong của một yêu cầu còn mở: phản hồi (khi chưa phản hồi) và thực hiện.
pub(crate) fn pending(request: &Request, rules: &RuleVersion) -> Vec<Due> {
    if request.closed_at.is_some() {
        return Vec::new();
    }
    let lead = Duration::from_hours(rules.reminders.request_hours_before);
    let due = |at| Due::new(request.received_at, at, lead);
    let mut deadlines = vec![due(request.due_at)];
    if request.responded_at.is_none() {
        deadlines.push(due(request.respond_by));
    }
    deadlines
}

pub(crate) fn rule_of<'a>(rules: &'a RuleVersion, kind: &str) -> Result<&'a RequestRule, Error> {
    rules
        .requests
        .get(kind)
        .ok_or_else(|| Error::internal(format!("privacy rules have no deadlines for `{kind}`")))
}
