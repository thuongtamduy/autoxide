//! Lỗi chung của service `notifications` và kiểm giá trị của một thông báo (khoá chống trùng, link, tham số).

use autoxide_kernel::error::{Error, ErrorKind, FieldError};

use crate::api::{Notification, Recipient, SkipReason};

pub(crate) fn kind_unknown(kind: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.kind_unknown",
        "There is no notification kind `{kind}`; see `GET /api/v1/notifications/kinds`.",
    )
    .with_param("kind", kind)
}

pub(crate) fn recipient_unknown() -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.recipient_unknown",
        "There is no user with this id in the tenant.",
    )
}

pub(crate) fn message_not_found() -> Error {
    Error::not_found("notifications.message_not_found", "There is no such message.")
}

/// Thông báo có giá trị hợp lệ: khoá chống trùng, link, tham số.
pub(crate) fn check_notification(
    links: &crate::link::Links,
    notification: &Notification,
) -> Result<(), Error> {
    let problems = notification_problems(links, notification);
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

/// Lỗi giá trị của thông báo (khoá chống trùng, link, tham số), để bên gọi gom với lỗi khác.
pub(crate) fn notification_problems(
    links: &crate::link::Links,
    notification: &Notification,
) -> Vec<FieldError> {
    let mut problems = Vec::new();
    if notification.dedupe_key.trim().is_empty() || notification.dedupe_key.len() > 160 {
        problems.push(FieldError::new("dedupe_key", "length", "must be 1 to 160 characters"));
    }
    // `~…`: khoá máy chủ tự dựng (tin từng người của lần gửi theo nhóm), người gọi không được đặt.
    if notification.dedupe_key.starts_with('~') {
        problems.push(FieldError::new(
            "dedupe_key",
            "reserved",
            "must not start with `~` (kept for keys the server makes)",
        ));
    }
    if let Some(link) = &notification.link
        && !links.valid(link)
    {
        problems.push(link_invalid("link".to_owned()));
    }
    if let Recipient::HoldersAcross(to) = &notification.recipient {
        problems.extend(to.problems(&notification.params));
        for (index, share) in to.units.iter().enumerate().take(crate::api::MAX_UNITS) {
            if share.link.as_deref().is_some_and(|link| !links.valid(link)) {
                problems.push(link_invalid(format!("recipient.units[{index}].link")));
            }
        }
    }
    if !(notification.params.is_object() || notification.params.is_null())
        || notification.params.to_string().len() > 10_000
    {
        problems.push(FieldError::new(
            "params",
            "invalid",
            "must be an object of at most 10000 bytes",
        ));
    }
    problems
}

fn link_invalid(field: String) -> FieldError {
    FieldError::new(
        field,
        "invalid",
        "must be a path starting with `/`, or an https URL on this site's host or a host in AUTOXIDE_NOTIFICATIONS_LINK_HOSTS, at most 2000 characters",
    )
}

/// Lý do bỏ qua từ cột `skip_reason`.
pub(crate) fn parse_skip_reason(raw: &str) -> Option<SkipReason> {
    [
        SkipReason::PreferenceOff,
        SkipReason::NoAddress,
        SkipReason::ChannelDisabled,
        SkipReason::Throttled,
        SkipReason::NoConsent,
    ]
    .into_iter()
    .find(|reason| reason.as_str() == raw)
}
