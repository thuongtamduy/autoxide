//! Cấu hình của module `notifications`, tiền tố `AUTOXIDE_NOTIFICATIONS_`. Mọi biến có mặc định chạy
//! được ngay.

use autoxide_kernel::config::{ConfigReader, Invalid, Setting, parse_in_range};

pub(crate) const RETENTION_DAYS: Setting = Setting::new(
    "AUTOXIDE_NOTIFICATIONS_RETENTION_DAYS",
    "Days the address and the filled-in values of a sent notification are kept in the send log; a \
     daily job blanks them after that (1 to 3650). The log row itself stays for statistics.",
)
.with_default("90");

pub(crate) const INBOX_RETENTION_DAYS: Setting = Setting::new(
    "AUTOXIDE_NOTIFICATIONS_INBOX_RETENTION_DAYS",
    "Days a notification stays in the in-app inbox before a daily job deletes it (1 to 3650).",
)
.with_default("180");

pub(crate) const PER_RECIPIENT_PER_HOUR: Setting = Setting::new(
    "AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR",
    "Transactional notifications one recipient may get per hour (1 to 10000); more \
     are skipped with reason `throttled`. Security notifications are never limited.",
)
.with_default("20");

pub(crate) const LINK_HOSTS: Setting = Setting::new(
    "AUTOXIDE_NOTIFICATIONS_LINK_HOSTS",
    "Extra hosts a notification link may point to, comma-separated (`host` or `host:port`, https only), besides \
     the host of AUTOXIDE_HTTP_PUBLIC_URL. Links are otherwise a path starting with `/` (joined with the site \
     address in email, digest, SMS and push). A link to any other host is rejected.",
)
.with_example("shop.example.com,pay.example.com");

/// Cấu hình đã đọc.
#[derive(Debug, Clone)]
pub(crate) struct NotificationsConfig {
    pub retention_days: i64,
    pub inbox_retention_days: i64,
    pub per_recipient_per_hour: u32,
    /// Host (ngoài host của site) mà link tuyệt đối trong thông báo được trỏ tới.
    pub link_hosts: Vec<String>,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        NotificationsConfig {
            retention_days: 90,
            inbox_retention_days: 180,
            per_recipient_per_hour: 20,
            link_hosts: Vec::new(),
        }
    }
}

pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<NotificationsConfig, Invalid> {
    let retention = reader.get_with(&RETENTION_DAYS, |raw| parse_in_range(raw, 1i64, 3650));
    let inbox = reader.get_with(&INBOX_RETENTION_DAYS, |raw| parse_in_range(raw, 1i64, 3650));
    let per_hour =
        reader.get_with(&PER_RECIPIENT_PER_HOUR, |raw| parse_in_range(raw, 1u32, 10_000));
    let link_hosts = reader.optional_with(&LINK_HOSTS, |raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|host| !host.is_empty())
            .map(crate::link::parse_host)
            .collect::<Result<Vec<_>, _>>()
    });
    Ok(NotificationsConfig {
        retention_days: retention?,
        inbox_retention_days: inbox?,
        per_recipient_per_hour: per_hour?,
        link_hosts: link_hosts?.unwrap_or_default(),
    })
}
