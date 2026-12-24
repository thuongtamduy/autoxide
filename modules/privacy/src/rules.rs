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

/// How long the proof kept with a person's consents stays once their data is erased.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConsentRule {
    /// Years, from the erasure, the name of the parent or guardian who consented and the evidence recorded by staff are
    /// kept to prove the consent; then only the bare entry of the history stays.
    #[schema(example = 3)]
    pub proof_years_after_erasure: i64,
    /// The legal basis (Vietnamese citation).
    pub basis: String,
}

/// Mọi loại hồ sơ theo luật của bên kiểm soát.
pub(crate) const DOSSIER_KINDS: [&str; 3] =
    ["processing_activities", "processing_impact", "transfer_impact"];

/// Nguồn dữ liệu core để điền sẵn một trường hồ sơ (`prefill` trong `rules/vn.json`).
pub(crate) const PREFILL_SOURCES: [&str; 11] = [
    "legal_bases",
    "purposes",
    "data_kinds",
    "sensitive_data",
    "recipients",
    "processors_abroad",
    "destination_countries",
    "retention",
    "controller_and_recipients",
    "controller_and_processors_abroad",
    "protection_contacts",
];

/// One item a dossier must (or may) contain.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DossierField {
    /// Key of the item in `content`, e.g. `purposes`.
    #[schema(example = "purposes")]
    pub key: String,
    /// The item as the legal text names it (Vietnamese).
    pub label: String,
    /// What to write, in English.
    pub description: String,
    /// `true`: the dossier cannot be completed (`final`) without it.
    pub required: bool,
    /// `true`: a list of lines; `false`: one text.
    pub list: bool,
    /// Where `prefill: true` takes a first draft of it from: `purposes` (the tenant's declared purposes),
    /// `data_kinds` (kinds of personal data in the purposes' notices and the processors register), `sensitive_data`,
    /// `recipients` (the processors register), `processors_abroad`, `destination_countries` (processors outside
    /// Vietnam), `retention` (the retention periods of every module), `controller_and_recipients` and
    /// `controller_and_processors_abroad` (the tenant's own line from its legal-entity profile, then `recipients` or
    /// `processors_abroad`), `protection_contacts` (the data protection unit or staff of that profile); `null`:
    /// written by hand.
    pub prefill: Option<String>,
    /// The legal basis (Vietnamese citation).
    pub basis: String,
}

/// What one kind of dossier must contain and when it is made, updated and filed.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DossierRule {
    /// The dossier as the legal text names it (Vietnamese).
    pub name: String,
    /// Who must make it, when, when it is updated and where it is filed (Vietnamese, from the legal text).
    pub obligations: String,
    /// Days, from the start of the processing or transfer, to file it with the authority; `null`: kept, not filed.
    pub submit_within_days: Option<i64>,
    /// Once filed, months between updates (counted from the first filing) when a new purpose or a new party appears;
    /// `null`: not filed, no update duty.
    pub update_months: Option<i64>,
    /// Once filed, days to update it after a reorganisation, a change of the party providing data protection services,
    /// or of the business lines; `null`: no update duty.
    pub update_days: Option<i64>,
    /// The items, in the order of the legal form.
    pub fields: Vec<DossierField>,
    /// The legal basis (Vietnamese citation).
    pub basis: String,
}

impl DossierRule {
    pub(crate) fn field(&self, key: &str) -> Option<&DossierField> {
        self.fields.iter().find(|field| field.key == key)
    }
}

/// Who must consent to the processing of a child's personal data, by age in full years on the day (Vietnam time).
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChildrenRule {
    /// A person younger than this is a child: their consent counts only with the consent of a parent or guardian.
    #[schema(example = 16)]
    pub child_under_age: i64,
    /// From this age a child must consent too, besides the parent or guardian.
    #[schema(example = 7)]
    pub own_consent_from_age: i64,
    /// The legal basis (Vietnamese citation).
    pub basis: String,
}

/// A legal basis to process personal data for a purpose, or a ground to refuse a data subject request.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LegalBasis {
    /// Key to name it by (`legal_basis` of a purpose, `refusal_basis` of a closed request).
    #[schema(example = "contract")]
    pub key: String,
    /// The basis as the legal text names it (Vietnamese).
    pub label: String,
    /// What it covers, in English.
    pub description: String,
    /// `true`: a purpose may rest on it. Every basis but `consent` processes data without consent.
    pub purpose: bool,
    /// The request kinds it is a ground to refuse (`delete`, `withdraw_consent`, `restrict`, `object`); empty: none.
    pub refuses: Vec<String>,
    /// The legal basis (Vietnamese citation).
    pub basis: String,
}

/// How long before a deadline the reminder event is sent.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reminders {
    pub request_hours_before: i64,
    pub breach_hours_before: i64,
    /// Before the deadline to update a filed dossier.
    pub dossier_hours_before: i64,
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
    pub consents: ConsentRule,
    pub reminders: Reminders,
    /// Who must consent for a child.
    pub children: ChildrenRule,
    /// The bases a purpose may rest on (`consent`, or a case where the law needs no consent), and the grounds to refuse
    /// a request.
    pub legal_bases: Vec<LegalBasis>,
    /// What each dossier kind (`processing_activities`, `processing_impact`, `transfer_impact`) must contain.
    pub dossiers: BTreeMap<String, DossierRule>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleFile {
    country: String,
    versions: Vec<RuleVersion>,
}

/// Mọi phiên bản, cũ tới mới (đã kiểm: ngày tăng dần, đủ mọi loại yêu cầu, số dương). Bản cũ nhất giữ riêng: bảng
/// không bao giờ rỗng, nên `at` luôn có bản để trả mà không cần nhánh lỗi.
#[derive(Debug, Clone)]
pub(crate) struct Rules {
    /// Nước của bộ quy định (ISO 3166-1 alpha-2): bên nhận ở nước khác là chuyển dữ liệu ra nước ngoài.
    country: String,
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
        if file.country.len() != 2 || !file.country.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(Error::internal(
                "privacy rules: `country` must be an ISO 3166-1 alpha-2 code",
            ));
        }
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
        Ok(Rules { country: file.country, oldest, later: versions.collect() })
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

    /// Nước của bộ quy định, vd `VN`.
    pub(crate) fn country(&self) -> &str {
        &self.country
    }

    /// Căn cứ `key` (đang hiệu lực lúc `at`) nếu có và dùng được theo `usable`.
    pub(crate) fn legal_basis(
        &self,
        at: Timestamp,
        key: &str,
        usable: impl Fn(&LegalBasis) -> bool,
    ) -> Option<&LegalBasis> {
        self.at(at).legal_bases.iter().find(|basis| basis.key == key && usable(basis))
    }

    /// Số ngày giữ hồ sơ sự cố sau khi đóng: số năm dài nhất của mọi phiên bản, mỗi năm 366 ngày — không bao giờ xoá
    /// sớm.
    pub(crate) fn breach_keep_days(&self) -> u32 {
        let years = std::iter::once(&self.oldest)
            .chain(self.later.iter().map(|(_, version)| version))
            .map(|version| version.breach.keep_years_after_closed)
            .max()
            .unwrap_or(self.oldest.breach.keep_years_after_closed);
        u32::try_from(years * 366).unwrap_or(u32::MAX)
    }

    /// Số ngày giữ bằng chứng đồng ý sau khi người đó bị xoá: như [`Self::breach_keep_days`], số năm dài nhất.
    fn consent_proof_days(&self) -> u32 {
        let years = std::iter::once(&self.oldest)
            .chain(self.later.iter().map(|(_, version)| version))
            .map(|version| version.consents.proof_years_after_erasure)
            .max()
            .unwrap_or(self.oldest.consents.proof_years_after_erasure);
        u32::try_from(years * 366).unwrap_or(u32::MAX)
    }

    /// Phiên bản có ngày hiệu lực `effective_from` (`YYYY-MM-DD`), nếu có.
    pub(crate) fn version(&self, effective_from: &str) -> Option<&RuleVersion> {
        std::iter::once(&self.oldest)
            .chain(self.later.iter().map(|(_, version)| version))
            .find(|version| version.effective_from == effective_from)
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
    check_dossiers(version)?;
    check_legal_bases(version)?;
    let children = &version.children;
    if !(1..=25).contains(&children.own_consent_from_age)
        || children.own_consent_from_age >= children.child_under_age
        || children.child_under_age > 25
    {
        return Err(Error::internal(format!(
            "privacy rules {}: children ages must satisfy 1 <= own_consent_from_age < child_under_age <= 25",
            version.effective_from
        )));
    }
    let breach = &version.breach;
    let reminders = &version.reminders;
    let numbers = [
        breach.authority_hours,
        breach.special_data_subjects_hours,
        breach.keep_years_after_closed,
        version.consents.proof_years_after_erasure,
        reminders.request_hours_before,
        reminders.breach_hours_before,
        reminders.dossier_hours_before,
    ];
    if numbers.iter().any(|number| !(1..=10_000).contains(number)) {
        return Err(Error::internal(format!(
            "privacy rules {}: breach, consent and reminder numbers must be positive",
            version.effective_from
        )));
    }
    Ok(())
}

/// Có căn cứ `consent` (chỉ cho mục đích); khoá không trùng, chữ thường / `_`; mỗi căn cứ dùng được vào việc gì đó,
/// và chỉ từ chối các loại yêu cầu luật bắt nêu căn cứ.
fn check_legal_bases(version: &RuleVersion) -> Result<(), Error> {
    let mut seen = std::collections::BTreeSet::new();
    for basis in &version.legal_bases {
        let valid = (1..=50).contains(&basis.key.len())
            && basis.key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
        let kinds_known = basis
            .refuses
            .iter()
            .all(|kind| crate::requests::REFUSAL_NEEDS_BASIS.contains(&kind.as_str()));
        if !valid
            || !seen.insert(basis.key.as_str())
            || !(basis.purpose || !basis.refuses.is_empty())
            || !kinds_known
        {
            return Err(Error::internal(format!(
                "privacy rules {}: legal basis `{}` is invalid, repeated or used for nothing",
                version.effective_from, basis.key
            )));
        }
    }
    let consent = version.legal_bases.iter().find(|basis| basis.key == CONSENT_BASIS);
    if !consent.is_some_and(|basis| basis.purpose && basis.refuses.is_empty()) {
        return Err(Error::internal(format!(
            "privacy rules {}: legal basis `consent` must exist, for purposes only",
            version.effective_from
        )));
    }
    Ok(())
}

/// `months` tháng sau `at` theo lịch Việt Nam, cùng giờ trong ngày (tháng ngắn hơn: ngày cuối tháng).
pub(crate) fn add_months(at: Timestamp, months: i32) -> Timestamp {
    let day = vietnam_date(at);
    day.checked_add_months(months)
        .map_or(at, |target| at + Duration::from_days(target.days_since(day)))
}

/// Số ngày giữ hồ sơ sự cố sau khi đóng, cho hạn lưu khai trong manifest (xem [`Rules::breach_keep_days`]). Bảng hỏng
/// (module không khởi động được): 5 năm.
pub(crate) fn breach_keep_days() -> u32 {
    Rules::vietnam().map_or(5 * 366, |rules| rules.breach_keep_days())
}

/// Số ngày giữ bằng chứng đồng ý sau khi người đó bị xoá: cho hạn lưu khai trong manifest và cho việc xoá, kể cả khi
/// module đang tắt (không có service). Bảng hỏng (module không khởi động được): 3 năm.
pub(crate) fn consent_proof_days() -> u32 {
    Rules::vietnam().map_or(3 * 366, |rules| rules.consent_proof_days())
}

/// Căn cứ "đồng ý": mục đích dựa trên nó mới cần sổ đồng ý.
pub(crate) const CONSENT_BASIS: &str = "consent";

/// Đủ ba loại hồ sơ, khoá trường không trùng, chữ thường / số / `_`, nguồn điền sẵn đúng tên.
fn check_dossiers(version: &RuleVersion) -> Result<(), Error> {
    let fail = |message: String| {
        Err(Error::internal(format!("privacy rules {}: {message}", version.effective_from)))
    };
    for kind in DOSSIER_KINDS {
        let Some(rule) = version.dossiers.get(kind) else {
            return fail(format!("dossier kind `{kind}` is missing"));
        };
        if rule.fields.is_empty()
            || rule.submit_within_days.is_some_and(|days| !(1..=365).contains(&days))
            || rule.update_months.is_some_and(|months| !(1..=120).contains(&months))
            || rule.update_days.is_some_and(|days| !(1..=365).contains(&days))
        {
            return fail(format!(
                "dossier `{kind}` needs fields, a filing period of 1 to 365 days, update periods of 1 to 120 months \
                 and 1 to 365 days"
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for field in &rule.fields {
            let valid = (1..=50).contains(&field.key.len())
                && field
                    .key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !valid || !seen.insert(field.key.as_str()) {
                return fail(format!(
                    "dossier `{kind}`: field key `{}` is invalid or repeated",
                    field.key
                ));
            }
            if let Some(source) = &field.prefill
                && !PREFILL_SOURCES.contains(&source.as_str())
            {
                return fail(format!("dossier `{kind}`: unknown prefill source `{source}`"));
            }
        }
    }
    if let Some(unknown) =
        version.dossiers.keys().find(|kind| !DOSSIER_KINDS.contains(&kind.as_str()))
    {
        return fail(format!("unknown dossier kind `{unknown}`"));
    }
    Ok(())
}

/// Ngày theo giờ Việt Nam (UTC+7, không có giờ mùa hè).
pub(crate) fn vietnam_date(at: Timestamp) -> Date {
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

    /// Ngưỡng tuổi trẻ em là dữ liệu có ngày hiệu lực: một bản mới đổi ngưỡng thì cùng một người được tính theo bản đang
    /// hiệu lực vào ngày hỏi.
    #[test]
    fn nguong_tuoi_tre_em_doi_theo_ngay_hieu_luc() {
        use crate::children::{Requires, requires_at};
        let file: serde_json::Value = serde_json::from_str(VN).unwrap();
        let mut later = file["versions"].as_array().unwrap().last().unwrap().clone();
        later["effective_from"] = serde_json::Value::from("2030-01-01");
        later["children"]["child_under_age"] = serde_json::Value::from(18);
        later["children"]["own_consent_from_age"] = serde_json::Value::from(13);
        let text = VN.replacen("\n  ]\n}", &format!(",{later}\n  ]\n}}"), 1);
        let rules = Rules::parse(&text).unwrap();
        let born = Some(Date::parse_from_str("2013-06-01", "%Y-%m-%d").unwrap());
        // 2029-12-01: 16 tuổi, bản 2026 (dưới 16 là trẻ em) — thành niên với luật dữ liệu.
        let before = Timestamp::parse_rfc3339("2029-12-01T00:00:00Z").unwrap();
        assert_eq!(requires_at(&rules, born, before), Requires::Subject);
        // 2030-02-01: vẫn 16 tuổi, bản 2030 (dưới 18) — trẻ em, cần cả hai.
        let after = Timestamp::parse_rfc3339("2030-02-01T00:00:00Z").unwrap();
        assert_eq!(requires_at(&rules, born, after), Requires::GuardianAndSubject);
        // 2026: 12 tuổi → cả hai; 2030 với 6 tuổi (sinh 2023) → chỉ người giám hộ.
        let now = Timestamp::parse_rfc3339("2026-12-15T00:00:00Z").unwrap();
        assert_eq!(requires_at(&rules, born, now), Requires::GuardianAndSubject);
        let small = Some(Date::parse_from_str("2023-06-01", "%Y-%m-%d").unwrap());
        assert_eq!(requires_at(&rules, small, after), Requires::Guardian);
        assert_eq!(requires_at(&rules, None, after), Requires::Subject);
        // Ngưỡng sai bị từ chối.
        let broken = VN.replacen("\"own_consent_from_age\": 7", "\"own_consent_from_age\": 16", 1);
        assert!(Rules::parse(&broken).is_err());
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
