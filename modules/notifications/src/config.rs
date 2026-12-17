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

pub(crate) const GROUP_MAX_RECIPIENTS: Setting = Setting::new(
    "AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS",
    "Most people one notification to a group (everyone holding a permission at a unit) may reach (1 to 100000). A \
     larger group is refused when the send is asked for (`notifications.group_too_large`); people who join the group \
     while it is sent past this number are not reached.",
)
.with_default("1000");

pub(crate) const LINK_HOSTS: Setting = Setting::new(
    "AUTOXIDE_NOTIFICATIONS_LINK_HOSTS",
    "Extra hosts a notification link may point to, comma-separated (`host` or `host:port`, https only), besides \
     the host of AUTOXIDE_HTTP_PUBLIC_URL. Links are otherwise a path starting with `/` (joined with the site \
     address in email, digest, SMS and push). A link to any other host is rejected.",
)
.with_example("shop.example.com,pay.example.com");

pub(crate) const PHONE_COUNTRY_CODE: Setting = Setting::new(
    "AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE",
    "Country calling code (1 to 3 digits, without `+`) for phone numbers written in national form (`0912 345 678`). \
     Unset: phone recipients must be international (`+84912345678` or `0084912345678`); a national number is \
     refused.",
)
.with_example("84");

/// Cấu hình đã đọc.
#[derive(Debug, Clone)]
pub(crate) struct NotificationsConfig {
    pub retention_days: i64,
    pub inbox_retention_days: i64,
    pub per_recipient_per_hour: u32,
    /// Trần số người nhận một lần gửi theo nhóm.
    pub group_max_recipients: u32,
    /// Host (ngoài host của site) mà link tuyệt đối trong thông báo được trỏ tới.
    pub link_hosts: Vec<String>,
    /// Mã nước gọi (không `+`) cho số điện thoại viết dạng trong nước; `None`: chỉ nhận số quốc tế.
    pub phone_country_code: Option<String>,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        NotificationsConfig {
            retention_days: 90,
            inbox_retention_days: 180,
            per_recipient_per_hour: 20,
            group_max_recipients: 1000,
            link_hosts: Vec::new(),
            phone_country_code: None,
        }
    }
}

pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<NotificationsConfig, Invalid> {
    let retention = reader.get_with(&RETENTION_DAYS, |raw| parse_in_range(raw, 1i64, 3650));
    let inbox = reader.get_with(&INBOX_RETENTION_DAYS, |raw| parse_in_range(raw, 1i64, 3650));
    let per_hour =
        reader.get_with(&PER_RECIPIENT_PER_HOUR, |raw| parse_in_range(raw, 1u32, 10_000));
    let group_max =
        reader.get_with(&GROUP_MAX_RECIPIENTS, |raw| parse_in_range(raw, 1u32, 100_000));
    let link_hosts = reader.optional_with(&LINK_HOSTS, |raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|host| !host.is_empty())
            .map(crate::link::parse_host)
            .collect::<Result<Vec<_>, _>>()
    });
    let country = reader.optional_with(&PHONE_COUNTRY_CODE, |raw| {
        let code = raw.trim().trim_start_matches('+');
        if (1..=3).contains(&code.len())
            && code.bytes().all(|byte| byte.is_ascii_digit())
            && !code.starts_with('0')
        {
            Ok(code.to_owned())
        } else {
            Err("must be a country calling code of 1 to 3 digits, like `84`".to_owned())
        }
    });
    Ok(NotificationsConfig {
        retention_days: retention?,
        inbox_retention_days: inbox?,
        per_recipient_per_hour: per_hour?,
        group_max_recipients: group_max?,
        link_hosts: link_hosts?.unwrap_or_default(),
        phone_country_code: country?,
    })
}
