//! Thời hạn theo luật là DỮ LIỆU có ngày hiệu lực (luật số hai của repo), không viết cứng trong code: bảng ở
//! `rules/vn.json`, mỗi phiên bản một ngày hiệu lực. Yêu cầu / sự cố dùng phiên bản đang hiệu lực vào NGÀY NHẬN
//! (giờ Việt Nam), và lưu ngày hiệu lực đó (`rule_version`) để biết hạn đã tính theo bản nào. Luật đổi thì thêm một
//! phiên bản mới vào cuối file — không sửa phiên bản cũ (yêu cầu cũ vẫn tính theo nó).

use std::collections::BTreeMap;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::{Date, Duration, Timestamp, Weekday};
use serde::{Deserialize, Serialize};

/// Bảng của Việt Nam, nạp lúc khởi động (hỏng thì module không khởi động — test bắt trước).
const VN: &str = include_str!("../rules/vn.json");

/// Mọi loại yêu cầu của chủ thể dữ liệu (Luật 91/2025/QH15 Điều 4 khoản 1).
pub(crate) const KINDS: [&str; 8] =
    ["access", "provide", "rectify", "delete", "restrict", "object", "withdraw_consent", "protect"];

/// The deadlines of one kind of data subject request.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestRule {
    /// Working days (Monday to Friday) from receipt to the first answer telling the subject how the request is handled.
    pub respond_working_days: i64,
    /// Days from receipt to carry out the request.
    pub complete_days: i64,
    /// Days from receipt when a processor or third party must act too.
    pub third_party_days: i64,
    /// The one extension allowed, at most this many days, with a reason told to the subject.
    pub max_extension_days: i64,
    /// The legal basis (Vietnamese citation).
    pub basis: String,
}

/// The deadlines of a personal data breach.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BreachRule {
    /// Hours from detection to notify the personal data protection authority.
    pub authority_hours: i64,
    /// Hours from detection to notify the affected subjects when location or biometric data is involved.
    pub special_data_subjects_hours: i64,
    /// Years the breach record is kept after it is closed.
    pub keep_years_after_closed: i64,
    /// The legal basis (Vietnamese citation).
    pub basis: String,
}

/// How long before a deadline the reminder event is sent.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reminders {
    pub request_hours_before: i64,
    pub breach_hours_before: i64,
}

/// One version of the rules, in force from `effective_from`.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RuleVersion {
    /// First day (Vietnam time, `YYYY-MM-DD`) this version applies to.
    #[schema(example = "2026-01-01")]
    pub effective_from: String,
    /// The legal texts this version follows.
    pub sources: Vec<String>,
    /// Deadlines by request kind.
    pub requests: BTreeMap<String, RequestRule>,
    pub breach: BreachRule,
    pub reminders: Reminders,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleFile {
    #[allow(dead_code)]
    country: String,
    versions: Vec<RuleVersion>,
}

/// Mọi phiên bản, cũ tới mới (đã kiểm: ngày tăng dần, đủ mọi loại yêu cầu, số dương). Bản cũ nhất giữ riêng: bảng
/// không bao giờ rỗng, nên `at` luôn có bản để trả mà không cần nhánh lỗi.
#[derive(Debug, Clone)]
pub(crate) struct Rules {
    oldest: RuleVersion,
    later: Vec<(Date, RuleVersion)>,
}

impl Rules {
    /// Bảng của Việt Nam.
    pub(crate) fn vietnam() -> Result<Self, Error> {
        Self::parse(VN)
    }

    fn parse(text: &str) -> Result<Self, Error> {
        let file: RuleFile = serde_json::from_str(text)
            .map_err(|error| Error::internal(format!("privacy rules: {error}")))?;
        let mut versions: Vec<(Date, RuleVersion)> = Vec::new();
        for version in file.versions {
            let date = Date::parse_from_str(&version.effective_from, "%Y-%m-%d").map_err(|_| {
                Error::internal(format!(
                    "privacy rules: `{}` is not a date (YYYY-MM-DD)",
                    version.effective_from
                ))
            })?;
            check(&version)?;
            if versions.last().is_some_and(|(last, _)| *last >= date) {
                return Err(Error::internal("privacy rules: versions must be in date order"));
            }
            versions.push((date, version));
        }
        let mut versions = versions.into_iter();
        let Some((_, oldest)) = versions.next() else {
            return Err(Error::internal("privacy rules: no version"));
        };
        Ok(Rules { oldest, later: versions.collect() })
    }

    /// Phiên bản áp cho việc xảy ra lúc `at`: bản mới nhất có ngày hiệu lực ≤ ngày đó (giờ Việt Nam); trước bản đầu
    /// tiên thì bản đầu tiên.
    pub(crate) fn at(&self, at: Timestamp) -> &RuleVersion {
        let day = vietnam_date(at);
        self.later
            .iter()
            .rev()
            .find(|(from, _)| *from <= day)
            .map_or(&self.oldest, |(_, version)| version)
    }

    /// Mọi phiên bản, cũ tới mới (cho `GET /privacy/rules`).
    pub(crate) fn all(&self) -> Vec<RuleVersion> {
        std::iter::once(&self.oldest)
            .chain(self.later.iter().map(|(_, version)| version))
            .cloned()
            .collect()
    }
}

fn check(version: &RuleVersion) -> Result<(), Error> {
    for kind in KINDS {
        let Some(rule) = version.requests.get(kind) else {
            return Err(Error::internal(format!(
                "privacy rules {}: request kind `{kind}` has no deadlines",
                version.effective_from
            )));
        };
        let numbers = [
            rule.respond_working_days,
            rule.complete_days,
            rule.third_party_days,
            rule.max_extension_days,
        ];
        if numbers.iter().any(|number| !(1..=365).contains(number)) {
            return Err(Error::internal(format!(
                "privacy rules {}: deadlines of `{kind}` must be 1 to 365",
                version.effective_from
            )));
        }
    }
    if let Some(unknown) = version.requests.keys().find(|kind| !KINDS.contains(&kind.as_str())) {
        return Err(Error::internal(format!(
            "privacy rules {}: unknown request kind `{unknown}`",
            version.effective_from
        )));
    }
    let breach = &version.breach;
    let reminders = &version.reminders;
    let numbers = [
        breach.authority_hours,
        breach.special_data_subjects_hours,
        breach.keep_years_after_closed,
        reminders.request_hours_before,
        reminders.breach_hours_before,
    ];
    if numbers.iter().any(|number| !(1..=10_000).contains(number)) {
        return Err(Error::internal(format!(
            "privacy rules {}: breach and reminder numbers must be positive",
            version.effective_from
        )));
    }
    Ok(())
}

/// Ngày theo giờ Việt Nam (UTC+7, không có giờ mùa hè).
fn vietnam_date(at: Timestamp) -> Date {
    (at + Duration::from_hours(7)).date_utc()
}

/// `days` ngày làm việc sau `from`: bỏ thứ Bảy, Chủ nhật theo giờ Việt Nam. Không biết lịch nghỉ lễ, nên hạn tính ra
/// có thể SỚM hơn hạn thật (ngày lễ chỉ đẩy hạn thật ra sau) — không bao giờ muộn hơn.
pub(crate) fn add_working_days(from: Timestamp, days: i64) -> Timestamp {
    let mut at = from;
    let mut counted = 0;
    while counted < days {
        at = at + Duration::from_days(1);
        let weekday = vietnam_date(at).day_of_week();
        if !matches!(weekday, Weekday::Saturday | Weekday::Sunday) {
            counted += 1;
        }
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bang_viet_nam_hop_le_va_du_moi_loai() {
        let rules = Rules::vietnam().unwrap();
        let version = rules.at(Timestamp::parse_rfc3339("2026-06-01T00:00:00Z").unwrap());
        assert_eq!(version.effective_from, "2026-01-01");
        assert_eq!(version.requests["delete"].complete_days, 20);
        assert_eq!(version.requests["withdraw_consent"].third_party_days, 20);
        assert_eq!(version.breach.authority_hours, 72);
        // Trước ngày hiệu lực đầu tiên: dùng bản đầu tiên.
        let early = rules.at(Timestamp::parse_rfc3339("2024-01-01T00:00:00Z").unwrap());
        assert_eq!(early.effective_from, "2026-01-01");
    }

    #[test]
    fn chon_phien_ban_theo_ngay_gio_viet_nam() {
        let text = VN.replacen(
            "\"versions\": [",
            &format!("\"versions\": [{},", first_version_with_date("2025-01-01")),
            1,
        );
        let rules = Rules::parse(&text).unwrap();
        // 31/12/2025 17:30 UTC = 01/01/2026 00:30 giờ Việt Nam: bản 2026.
        let new_year = Timestamp::parse_rfc3339("2025-12-31T17:30:00Z").unwrap();
        assert_eq!(rules.at(new_year).effective_from, "2026-01-01");
        let before = Timestamp::parse_rfc3339("2025-12-31T16:30:00Z").unwrap();
        assert_eq!(rules.at(before).effective_from, "2025-01-01");
    }

    fn first_version_with_date(date: &str) -> String {
        let file: serde_json::Value = serde_json::from_str(VN).unwrap();
        let mut version = file["versions"][0].clone();
        version["effective_from"] = serde_json::Value::from(date);
        version.to_string()
    }

    #[test]
    fn bang_hong_bi_tu_choi() {
        let missing = VN.replacen("\"protect\"", "\"protekt\"", 1);
        assert!(Rules::parse(&missing).is_err());
        let zero = VN.replacen("\"authority_hours\": 72", "\"authority_hours\": 0", 1);
        assert!(Rules::parse(&zero).is_err());
        let unordered = VN.replacen(
            "\"versions\": [",
            &format!("\"versions\": [{},", first_version_with_date("2027-01-01")),
            1,
        );
        assert!(Rules::parse(&unordered).is_err());
    }

    #[test]
    fn ngay_lam_viec_bo_cuoi_tuan() {
        // Thứ Sáu 05/06/2026 10:00 giờ Việt Nam → 2 ngày làm việc = thứ Ba 09/06.
        let friday = Timestamp::parse_rfc3339("2026-06-05T03:00:00Z").unwrap();
        let due = add_working_days(friday, 2);
        assert_eq!(due, Timestamp::parse_rfc3339("2026-06-09T03:00:00Z").unwrap());
        // Thứ Hai → thứ Tư.
        let monday = Timestamp::parse_rfc3339("2026-06-08T03:00:00Z").unwrap();
        assert_eq!(
            add_working_days(monday, 2),
            Timestamp::parse_rfc3339("2026-06-10T03:00:00Z").unwrap()
        );
    }
}
