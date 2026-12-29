//! Điều kiện theo ngữ cảnh trên một membership (như Conditional Access của Entra): role ở nút đó chỉ
//! có hiệu lực khi request đến từ dải IP được phép và / hoặc trong khung giờ làm việc. Permission CẤM của role
//! (`effect = deny`) luôn có hiệu lực, không theo điều kiện: điều kiện chỉ thu hẹp, không mở rộng.
//!
//! Kiểm lúc xác thực mỗi request (địa chỉ của request, giờ hiện tại), nên ra khỏi mạng hay hết giờ thì mất quyền
//! ở request kế. Ngoài request (job, kiểm "người này có quyền bao trùm người kia") không có địa chỉ: quyền có
//! điều kiện được TÍNH LÀ CÓ — tức là người dùng có thể có quyền đó; chỗ nào cần "quyền lúc này" thì đi qua
//! request.

use std::net::IpAddr;

use autoxide_kernel::db::{Handle, InTenant, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::config::IpRange;
use uuid::Uuid;

use super::entity::UserRoleRow;
use autoxide_kernel::error::FieldError;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::{TimeOfDay, TimeZone, Timestamp};
use serde::{Deserialize, Serialize};

/// Số dải IP tối đa của một membership (như API key).
const MAX_NETWORKS: usize = 50;

/// When the roles of a membership take effect. Every condition given must hold; leave a field out for no limit.
/// Banned permissions of the roles (`effect = deny`) always apply.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Conditions {
    /// Only requests from these IP addresses or CIDR ranges (at most 50). Empty or absent: any address.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schema(example = json!(["203.0.113.0/24"]))]
    pub allowed_ips: Vec<String>,
    /// Only during these working hours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(inline)]
    pub hours: Option<WorkingHours>,
}

/// Working hours in a time zone: the days and the time of day the roles take effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkingHours {
    /// Days of the week, `1` = Monday … `7` = Sunday (ISO 8601).
    #[schema(example = json!([1, 2, 3, 4, 5]))]
    pub days: Vec<u8>,
    /// Start, `HH:MM`, inclusive.
    #[schema(example = "08:00")]
    pub from: String,
    /// End, `HH:MM`, exclusive; `24:00` is the end of the day. Must be after `from` (a shift past midnight is
    /// not supported).
    #[schema(example = "18:00")]
    pub to: String,
    // Múi giờ ghi ngay trong điều kiện, không đọc `organizations.timezone` của nút: xác thực mỗi request không đọc
    // cài đặt nút (thêm một câu mỗi request), và điều kiện giữ nguyên nghĩa khi nút bị dời / gộp sang khách khác.
    /// IANA time zone the hours are in.
    #[schema(example = "Asia/Ho_Chi_Minh")]
    pub time_zone: String,
}

/// `to` cho "hết ngày".
const END_OF_DAY: &str = "24:00";

/// Đọc `to`: `Some(None)` là hết ngày (`24:00`), `Some(Some(giờ))`, `None` khi sai dạng.
fn end_of(raw: &str) -> Option<Option<TimeOfDay>> {
    if raw.trim() == END_OF_DAY {
        return Some(None);
    }
    TimeOfDay::parse_hm(raw).map(Some)
}

/// Địa chỉ và thời điểm của request đang xác thực.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RequestFacts {
    pub client: Option<IpAddr>,
    pub now: Timestamp,
    // `false`: việc chạy ngầm thay người dùng (luật tự động), không có địa chỉ máy khách — điều kiện IP không xét
    // (không có nơi gửi để so), khung giờ vẫn xét theo lúc chạy.
    pub from_client: bool,
}

impl RequestFacts {
    pub(crate) fn new(client: Option<IpAddr>) -> Self {
        RequestFacts { client, now: Timestamp::now(), from_client: true }
    }

    /// Việc chạy ngầm thay người dùng lúc này (xem `Authenticator::acting_principal_of`).
    pub(crate) fn background() -> Self {
        RequestFacts { client: None, now: Timestamp::now(), from_client: false }
    }
}

impl Conditions {
    /// Không điều kiện nào.
    pub(crate) fn is_empty(&self) -> bool {
        self.allowed_ips.is_empty() && self.hours.is_none()
    }

    /// Kiểm điều kiện người gán nhập; gom mọi lỗi, tên ô bắt đầu bằng `field` (vd `memberships[0].conditions.`).
    /// Trả dạng chuẩn hoá (dải IP viết lại, không trùng).
    pub(crate) fn checked(mut self, field: &str) -> Result<Conditions, Vec<FieldError>> {
        let mut problems = Vec::new();
        if self.allowed_ips.len() > MAX_NETWORKS {
            problems.push(
                FieldError::new(
                    format!("{field}allowed_ips"),
                    "length",
                    "must list at most {max_networks} entries",
                )
                .with_param("max_networks", MAX_NETWORKS),
            );
        }
        let mut ranges: Vec<IpRange> = Vec::with_capacity(self.allowed_ips.len());
        for (index, text) in self.allowed_ips.iter().enumerate() {
            match IpRange::parse(text) {
                Ok(range) if !ranges.contains(&range) => ranges.push(range),
                Ok(_) => {}
                Err(_) => problems.push(FieldError::new(
                    format!("{field}allowed_ips[{index}]"),
                    "invalid",
                    "must be an IP address or a range like `203.0.113.0/24`",
                )),
            }
        }
        self.allowed_ips = ranges.iter().map(ToString::to_string).collect();
        if let Some(hours) = &mut self.hours {
            let field = format!("{field}hours.");
            if hours.days.is_empty() || hours.days.iter().any(|day| !(1..=7).contains(day)) {
                problems.push(FieldError::new(
                    format!("{field}days"),
                    "invalid",
                    "must list days from 1 (Monday) to 7 (Sunday)",
                ));
            }
            hours.days.sort_unstable();
            hours.days.dedup();
            let from = TimeOfDay::parse_hm(&hours.from);
            let to = end_of(&hours.to);
            if from.is_none() {
                problems.push(FieldError::new(
                    format!("{field}from"),
                    "invalid",
                    "must be `HH:MM`",
                ));
            }
            if to.is_none() {
                problems.push(FieldError::new(format!("{field}to"), "invalid", "must be `HH:MM`"));
            }
            if let (Some(from), Some(to)) = (from, to) {
                if to.is_some_and(|to| from >= to) {
                    problems.push(FieldError::new(
                        format!("{field}to"),
                        "invalid",
                        "must be after `from`",
                    ));
                }
                hours.from = from.to_hm();
                hours.to = to.map_or_else(|| END_OF_DAY.to_owned(), TimeOfDay::to_hm);
            }
            if TimeZone::get(&hours.time_zone).is_none() {
                problems.push(FieldError::new(
                    format!("{field}time_zone"),
                    "invalid",
                    "must be an IANA time zone like `Asia/Ho_Chi_Minh`",
                ));
            }
        }
        if problems.is_empty() { Ok(self) } else { Err(problems) }
    }

    /// Dạng lưu ở cột `conditions`; `None` khi không có điều kiện.
    pub(crate) fn stored(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        serde_json::to_string(self).ok()
    }

    /// Đọc lại cột `conditions`. Cột có chữ mà không đọc được (không thể có qua API) thì trả điều kiện không bao
    /// giờ thoả: thà mất quyền còn hơn mở quyền vô điều kiện.
    pub(crate) fn from_stored(column: Option<&str>) -> Option<Conditions> {
        let text = column.filter(|text| !text.trim().is_empty())?;
        match serde_json::from_str::<Conditions>(text) {
            Ok(conditions) => Some(conditions),
            Err(_) => {
                tracing::warn!("a membership has unreadable conditions; it takes no effect");
                Some(Conditions { allowed_ips: vec!["0.0.0.0/32".to_owned()], hours: None })
            }
        }
    }

    /// Request có địa chỉ và thời điểm `facts` thoả mọi điều kiện. Không biết địa chỉ mà có điều kiện IP: không
    /// thoả (không đoán). Việc chạy ngầm (`RequestFacts::background`): chỉ xét khung giờ.
    pub(crate) fn hold(&self, facts: &RequestFacts) -> bool {
        if !self.allowed_ips.is_empty() && facts.from_client {
            let inside = facts.client.is_some_and(|ip| {
                self.allowed_ips
                    .iter()
                    .filter_map(|text| IpRange::parse(text).ok())
                    .any(|range| range.contains(ip))
            });
            if !inside {
                return false;
            }
        }
        if let Some(hours) = &self.hours {
            let (Some(zone), Some(from), Some(to)) = (
                TimeZone::get(&hours.time_zone),
                TimeOfDay::parse_hm(&hours.from),
                end_of(&hours.to),
            ) else {
                return false;
            };
            let local = facts.now.to_local(&zone);
            let day = u8::try_from(local.day_of_week().number_from_monday()).unwrap_or(0);
            let time = local.time();
            if !hours.days.contains(&day) || time < from || to.is_some_and(|to| time >= to) {
                return false;
            }
        }
        true
    }
}

/// Lỗi khi người đang có membership có điều kiện tự cấp role hay tự đổi điều kiện của mình.
pub(crate) fn own_conditions() -> Error {
    Error::forbidden(
        "auth.own_conditions",
        "Your memberships have conditions (IP ranges, working hours) or roles you are only eligible \
         for, so you cannot give yourself roles or change those limits. Ask another administrator.",
    )
}

/// Người dùng `user_id` giữ ít nhất một membership có giới hạn: có điều kiện hay chỉ đủ điều kiện —
/// người như vậy không tự cấp role cho mình (đường vòng qua giới hạn, hay qua lần kích hoạt có hạn).
pub(crate) async fn holds_conditions<H: Handle<Access = InTenant>>(
    connection: &H,
    user_id: Uuid,
) -> Result<bool, Error> {
    connection
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(
            autoxide_kernel::db::Cond::any()
                .with(UserRoleRow::CONDITIONS.is_not_null())
                .with(UserRoleRow::ELIGIBLE.eq(true)),
        )
        .exists()
        .await
}

/// Có membership nào của người dùng `user_id` mang điều kiện mà request `facts` không thoả. Cho đường cấp quyền không
/// đi qua membership (nhân sự nền tảng vào khách bằng lần cấp hỗ trợ): người bị giới hạn nơi / lúc làm việc ở khách nhà
/// thì ngoài giới hạn đó không vào khách khác được — phía chặt: một membership nào đó không thoả là không vào.
pub(crate) async fn any_unmet<H: Handle<Access = InTenant>>(
    connection: &H,
    user_id: Uuid,
    facts: &RequestFacts,
) -> Result<bool, Error> {
    let rows = connection
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::CONDITIONS.is_not_null())
        .all()
        .await?;
    Ok(rows
        .iter()
        .filter_map(|row| Conditions::from_stored(row.conditions.as_deref()))
        .any(|conditions| !conditions.hold(facts)))
}

/// Điều kiện (cột `conditions`) đang áp cho membership của người dùng `user_id` ở nút `org_id`: mọi dòng ở một
/// nút mang cùng điều kiện, nên role thêm vào nút đó (lời mời, SCIM, `PUT /users/{id}/roles`) nhận đúng điều kiện
/// ấy — thêm role không âm thầm bỏ điều kiện của nút.
pub(crate) async fn unit_conditions<H: Handle<Access = InTenant>>(
    connection: &H,
    user_id: Uuid,
    org_id: Uuid,
) -> Result<Option<String>, Error> {
    let row = connection
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::ORG_ID.eq(Some(org_id)))
        .filter(UserRoleRow::CONDITIONS.is_not_null())
        .one()
        .await?;
    Ok(row.and_then(|row| row.conditions))
}

/// Lần gán `wanted` (nút → role, kèm điều kiện đã lưu `conditions_of` theo cùng thứ tự) cho CHÍNH người đang giữ
/// `held` có nới điều kiện của họ không. Người đang giữ membership có điều kiện thì không tự cấp thêm role ở đâu cả
/// (cấp ở nút khác không điều kiện là đường vòng) và không tự đổi điều kiện nào — kể cả thu hẹp: nhờ quản trị viên
/// khác. Tự gỡ role vẫn được. `root`: nút gốc (dòng cũ có `org_id` NULL).
pub(crate) fn self_loosens(
    held: &[UserRoleRow],
    wanted: &[(Uuid, std::collections::BTreeSet<Uuid>)],
    conditions_of: &[Option<String>],
    root: Uuid,
) -> bool {
    if !held.iter().any(|row| row.conditions.is_some() || row.eligible) {
        return false;
    }
    wanted.iter().zip(conditions_of).any(|((org, roles), conditions)| {
        let at_unit: Vec<&UserRoleRow> =
            held.iter().filter(|row| row.org_id.unwrap_or(root) == *org).collect();
        let gives = roles.iter().any(|role| !at_unit.iter().any(|row| row.role_id == *role));
        let before = at_unit.first().and_then(|row| row.conditions.clone());
        gives || (!at_unit.is_empty() && before != *conditions)
    })
}

/// Một trong `users` có membership giới hạn (điều kiện, role đủ điều kiện) VÀ đang giữ role `role_id`: người
/// đó không sửa role này — nới nó là giữ lại quyền của lần kích hoạt có hạn sau khi hết hạn, hay ra ngoài điều kiện.
pub(crate) async fn restricted_holder<H: Handle<Access = InTenant>>(
    connection: &H,
    users: &std::collections::BTreeSet<Uuid>,
    role_id: Uuid,
) -> Result<Option<Uuid>, Error> {
    for user_id in users {
        let holds = holds_conditions(connection, *user_id).await?
            && connection
                .find::<UserRoleRow>()
                .filter(UserRoleRow::USER_ID.eq(*user_id))
                .filter(UserRoleRow::ROLE_ID.eq(role_id))
                .exists()
                .await?;
        if holds {
            return Ok(Some(*user_id));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(rfc3339: &str, client: &str) -> RequestFacts {
        RequestFacts {
            client: Some(client.parse().unwrap()),
            now: Timestamp::parse_rfc3339(rfc3339).unwrap(),
            from_client: true,
        }
    }

    fn office() -> Conditions {
        Conditions {
            allowed_ips: vec!["203.0.113.0/24".to_owned()],
            hours: Some(WorkingHours {
                days: vec![5, 1, 2, 3, 4, 4],
                from: "8:00".to_owned(),
                to: "18:00".to_owned(),
                time_zone: "Asia/Ho_Chi_Minh".to_owned(),
            }),
        }
        .checked("")
        .unwrap()
    }

    #[test]
    fn dieu_kien_ip_va_gio_theo_mui_gio() {
        let office = office();
        assert_eq!(office.hours.as_ref().unwrap().days, vec![1, 2, 3, 4, 5]);
        assert_eq!(office.hours.as_ref().unwrap().from, "08:00");
        // Thứ Tư 2026-12-02 02:00 UTC = 09:00 giờ Việt Nam.
        assert!(office.hold(&at("2026-12-02T02:00:00Z", "203.0.113.7")));
        assert!(!office.hold(&at("2026-12-02T02:00:00Z", "198.51.100.1")), "ngoài dải");
        // 11:00 UTC = 18:00 giờ Việt Nam: đã hết giờ (`to` không tính).
        assert!(!office.hold(&at("2026-12-02T11:00:00Z", "203.0.113.7")));
        // Thứ Bảy.
        assert!(!office.hold(&at("2026-12-05T02:00:00Z", "203.0.113.7")));
        // Không biết địa chỉ: không đoán.
        let unknown = RequestFacts { client: None, now: Timestamp::now(), from_client: true };
        assert!(!office.hold(&unknown));
        // Việc chạy ngầm (luật tự động): không có địa chỉ để so nên dải IP không xét, khung giờ vẫn xét.
        let run = |rfc3339: &str| RequestFacts {
            client: None,
            now: Timestamp::parse_rfc3339(rfc3339).unwrap(),
            from_client: false,
        };
        assert!(office.hold(&run("2026-12-02T02:00:00Z")), "trong giờ");
        assert!(!office.hold(&run("2026-12-02T11:00:00Z")), "ngoài giờ");
        // Lưu rồi đọc lại.
        let stored = office.stored().unwrap();
        assert_eq!(Conditions::from_stored(Some(&stored)), Some(office));
        assert_eq!(Conditions::default().stored(), None);
        // Tới hết ngày.
        let late = Conditions {
            allowed_ips: Vec::new(),
            hours: Some(WorkingHours {
                days: vec![3],
                from: "20:00".to_owned(),
                to: "24:00".to_owned(),
                time_zone: "UTC".to_owned(),
            }),
        }
        .checked("")
        .unwrap();
        assert!(late.hold(&at("2026-12-02T23:59:30Z", "203.0.113.7")));
        assert!(!late.hold(&at("2026-12-03T00:00:30Z", "203.0.113.7")));
        // Cột hỏng: không bao giờ thoả.
        let broken = Conditions::from_stored(Some("{oops")).unwrap();
        assert!(!broken.hold(&at("2026-12-02T02:00:00Z", "203.0.113.7")));
    }

    #[test]
    fn gom_moi_loi_dieu_kien_mot_lan() {
        let bad = Conditions {
            allowed_ips: vec!["x".to_owned()],
            hours: Some(WorkingHours {
                days: vec![0, 8],
                from: "18:00".to_owned(),
                to: "08:00".to_owned(),
                time_zone: "Mars/Base".to_owned(),
            }),
        };
        let problems = bad.checked("memberships[0].conditions.").unwrap_err();
        let fields: Vec<&str> = problems.iter().map(|problem| problem.field.as_str()).collect();
        assert_eq!(
            fields,
            vec![
                "memberships[0].conditions.allowed_ips[0]",
                "memberships[0].conditions.hours.days",
                "memberships[0].conditions.hours.to",
                "memberships[0].conditions.hours.time_zone",
            ]
        );
    }
}
