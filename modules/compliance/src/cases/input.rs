//! Đầu vào của vụ việc: người báo, vụ mới, bộ lọc, kiểm đầu vào, dạng đích.

use super::*;

/// Người báo.
#[derive(Debug, Clone, Default)]
pub(crate) struct Reporter {
    pub kind: String,
    pub user_id: Option<Uuid>,
    pub name: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
}

/// Một vụ việc mới.
#[derive(Debug, Clone, Default)]
pub(crate) struct NewCase {
    pub kind: String,
    pub target: Option<String>,
    pub respondent_org_id: Option<Uuid>,
    pub reporter: Reporter,
    pub claim: String,
    pub rights: Vec<Value>,
}

/// Bài gửi qua kênh công khai (kèm các lớp chống spam).
#[derive(Debug, Clone, Default)]
pub(crate) struct PublicCase {
    pub case: NewCase,
    pub form_token: Option<String>,
    pub trap: Option<String>,
    pub challenge: Option<String>,
}

/// Kết quả tiếp nhận: vụ việc và mã tra cứu (chỉ trả lần này).
#[derive(Debug, Clone)]
pub(crate) struct Opened {
    pub case: case::Model,
    pub token: String,
}

/// Vụ việc kèm lưu vết và bên bị phản ánh.
#[derive(Debug, Clone)]
pub(crate) struct CaseDetail {
    pub case: case::Model,
    pub entries: Vec<case_entry::Model>,
    pub respondents: Vec<Uuid>,
}

/// Bộ lọc danh sách.
#[derive(Debug, Clone, Default)]
pub(crate) struct CaseFilter {
    pub status: Option<String>,
    pub kind: Option<String>,
    pub target: Option<String>,
    pub overdue: bool,
    /// `true`: chỉ vụ lớp chống spam giữ lại; `false` (mặc định): bỏ chúng.
    pub held: bool,
}

pub(crate) fn check_case(input: &NewCase, problems: &mut Vec<FieldError>) {
    if !KINDS.contains(&input.kind.as_str()) {
        problems.push(FieldError::new(
            "kind",
            "invalid",
            "must be `ip_infringement`, `counterfeit`, `prohibited_goods`, `consumer_complaint` or `other`",
        ));
    }
    if !REPORTER_KINDS.contains(&input.reporter.kind.as_str()) {
        problems.push(FieldError::new(
            "reporter_kind",
            "invalid",
            "must be `guest`, `user`, `rights_holder` or `authority`",
        ));
    }
    let claim = input.claim.trim().chars().count();
    if !(10..=CLAIM_MAX).contains(&claim) {
        problems.push(
            FieldError::new("claim", "length", "must be {min} to {max} characters")
                .with_param("min", 10)
                .with_param("max", CLAIM_MAX),
        );
    }
    if input.reporter.name.as_deref().is_some_and(|name| name.trim().chars().count() > 200) {
        problems.push(FieldError::new("name", "length", "must be at most 200 characters"));
    }
    if input
        .reporter
        .email
        .as_deref()
        .is_some_and(|email| !autoxide_kernel::unstable::email::is_valid(email))
    {
        problems.push(FieldError::new("email", "email", "must be an email address"));
    }
    if input.reporter.phone.as_deref().is_some_and(|phone| phone.trim().chars().count() > 32) {
        problems.push(FieldError::new("phone", "length", "must be at most 32 characters"));
    }
    // Người lạ phải để lại cách liên lạc: không thì không báo kết quả được.
    if matches!(input.reporter.kind.as_str(), "guest" | "rights_holder" | "authority")
        && input.reporter.user_id.is_none()
    {
        if input.reporter.name.as_deref().is_none_or(|name| name.trim().is_empty()) {
            problems.push(FieldError::new("name", "required", "is required"));
        }
        if input.reporter.email.is_none() && input.reporter.phone.is_none() {
            problems.push(FieldError::new(
                "email",
                "required",
                "give an email address or a phone number to be told the outcome",
            ));
        }
    }
    if input.rights.len() > RIGHTS_MAX
        || input.rights.iter().any(|item| !item.is_object())
        || json!(input.rights).to_string().len() > 20_000
    {
        problems.push(
            FieldError::new(
                "rights",
                "invalid",
                "must be at most {max} objects (certificates, links), 20000 bytes in all",
            )
            .with_param("max", RIGHTS_MAX),
        );
    }
    if input.kind == "consumer_complaint" && input.reporter.kind == "authority" {
        problems.push(FieldError::new(
            "kind",
            "invalid",
            "a consumer complaint comes from a consumer, not an authority",
        ));
    }
    match input.target.as_deref() {
        None => {
            if input.kind != "consumer_complaint" && input.kind != "other" {
                problems.push(FieldError::new(
                    "target",
                    "required",
                    "is required: the reported object, as `<module>.<type>:<id>`",
                ));
            }
        }
        Some(target) => {
            if parse_target(target).is_none() {
                problems.push(FieldError::new(
                    "target",
                    "invalid",
                    "must be `<module>.<type>:<id>`, at most 200 characters",
                ));
            }
        }
    }
}

/// (`<module>.<loại>`, `id`) của một đích.
pub(crate) fn parse_target(target: &str) -> Option<(&str, &str)> {
    if target.len() > 200 {
        return None;
    }
    let (kind, id) = target.split_once(':')?;
    let (module, name) = kind.split_once('.')?;
    let word = |text: &str| {
        !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'_')
    };
    let id_ok = !id.is_empty()
        && id.len() <= 100
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte));
    (word(module) && word(name) && id_ok).then_some((kind, id))
}
