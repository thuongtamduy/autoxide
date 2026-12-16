//! Dữ liệu cá nhân của trẻ em: ai phải đồng ý, theo tuổi tính từ ngày sinh đã ghi của chủ thể và ngưỡng tuổi của bộ
//! quy định đang hiệu lực (`rules/vn.json`, mục `children` — dữ liệu có ngày hiệu lực, không viết cứng). Căn cứ ở
//! `docs/DECISIONS.md`, mục `privacy`.
//!
//! Không ghi ngày sinh thì tính như người thành niên (chỉ cần đồng ý của chính người đó): module không tự biết tuổi;
//! khách ghi ngày sinh khi người đó có thể là trẻ em.
//!
//! Người thành niên có người đại diện theo pháp luật (mất / hạn chế năng lực hành vi dân sự, khó khăn trong nhận thức,
//! làm chủ hành vi — Luật 91/2025/QH15 Điều 24 khoản 2, 3; Bộ luật Dân sự 2015 Điều 22–24, 136): tuổi không cho biết
//! điều đó, nên nhân sự ghi căn cứ (`Subject::representative_basis`, vd. số quyết định của Toà án); có căn cứ thì tính như
//! trẻ em dưới tuổi tự đồng ý — chỉ người đại diện.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::db::TenantLatest;
use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use crate::entity::Subject;
use crate::rules::{Rules, vietnam_date};
use crate::service::PrivacyService;

/// Đồng ý cần có để xử lý dữ liệu của một người, lúc này.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Requires {
    /// Người thành niên, hay chưa ghi ngày sinh: chính người đó.
    Subject,
    /// Trẻ em dưới tuổi tự đồng ý, hay người có người đại diện theo pháp luật đã ghi: cha, mẹ, người giám hộ hay người
    /// đại diện.
    Guardian,
    /// Trẻ em từ tuổi tự đồng ý: cha, mẹ hay người giám hộ VÀ chính trẻ.
    GuardianAndSubject,
}

impl Requires {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Requires::Subject => "subject",
            Requires::Guardian => "guardian",
            Requires::GuardianAndSubject => "guardian_and_subject",
        }
    }
}

/// Đồng ý cần có lúc `at` với người sinh ngày `birth_date`, theo bộ quy định hiệu lực lúc đó.
pub(crate) fn requires_at(rules: &Rules, birth_date: Option<Date>, at: Timestamp) -> Requires {
    let Some(born) = birth_date else {
        return Requires::Subject;
    };
    let rule = &rules.at(at).children;
    let age = full_years(born, vietnam_date(at));
    if age >= rule.child_under_age {
        Requires::Subject
    } else if age >= rule.own_consent_from_age {
        Requires::GuardianAndSubject
    } else {
        Requires::Guardian
    }
}

/// Đồng ý cần có lúc `at` với chủ thể `subject` (`None`: người dùng chưa có dòng — tính như người thành niên): có
/// người đại diện theo pháp luật đã ghi thì chỉ người đại diện, không thì theo tuổi.
pub(crate) fn requires_for(rules: &Rules, subject: Option<&Subject>, at: Timestamp) -> Requires {
    match subject {
        Some(subject) if subject.representative_basis.is_some() => Requires::Guardian,
        _ => requires_at(rules, subject.and_then(|subject| subject.birth_date), at),
    }
}

/// Số năm tròn từ `born` tới `today` (sinh ngày 29/02: đủ tuổi vào 01/03 của năm không nhuận).
pub(crate) fn full_years(born: Date, today: Date) -> i64 {
    let years = i64::from(today.year()) - i64::from(born.year());
    if (today.month(), today.day()) < (born.month(), born.day()) { years - 1 } else { years }
}

impl PrivacyService {
    /// Đồng ý cần có bây giờ với chủ thể `subject` (`None`: chưa có dòng).
    pub(crate) fn requires(&self, subject: Option<&Subject>) -> Requires {
        requires_for(&self.rules, subject, crate::service::now())
    }

    /// Đồng ý cần có bây giờ với chủ thể `subject_id` (ID người dùng hay ID chủ thể): đọc ngày sinh và người đại diện
    /// đã ghi (một câu theo khoá chính; không có dòng thì chưa ghi).
    pub(crate) async fn requires_of(
        &self,
        read: &TenantLatest<'_>,
        subject_id: Uuid,
    ) -> Result<Requires, Error> {
        let subject =
            read.find::<Subject>().filter(Subject::SUBJECT_ID.eq(subject_id)).one().await?;
        Ok(self.requires(subject.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> Date {
        Date::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn tuoi_tron_tinh_theo_ngay_sinh() {
        assert_eq!(full_years(date("2010-06-15"), date("2026-06-14")), 15);
        assert_eq!(full_years(date("2010-06-15"), date("2026-06-15")), 16);
        assert_eq!(full_years(date("2012-02-29"), date("2026-02-28")), 13);
        assert_eq!(full_years(date("2012-02-29"), date("2026-03-01")), 14);
    }
}
