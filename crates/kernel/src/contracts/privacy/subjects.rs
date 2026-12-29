//! People without an account: who they are ([`Subject`]), their consent ([`SubjectConsents`]), and the data modules
//! hold about them by email address or phone number ([`SubjectData`]).

use std::fmt;

use serde_json::Value;
use uuid::Uuid;

use crate::error::{Error, FieldError};
use crate::tenancy::TenantContext;

/// A person whose data is processed, with or without an account. Its `Debug` output hides the email address and the
/// phone number.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Subject {
    /// A user account of the tenant, by id: one the module knows to be an account, never an id only typed by a caller, which may
    /// be a stranger's. What is recorded under the id of an account that was deleted is deleted the next night.
    User(Uuid),
    /// A person known by email address.
    Email(String),
    /// A person known by phone number, in international format (`+84912345678`).
    Phone(String),
    /// A person record kept by a module (a customer entered by staff), by its id.
    Contact(Uuid),
}

// Tự viết thay vì derive: `{:?}` trong một dòng log không được in địa chỉ hay số điện thoại.
impl fmt::Debug for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Subject::User(id) => f.debug_tuple("User").field(id).finish(),
            Subject::Email(_) => f.write_str("Email(…)"),
            Subject::Phone(_) => f.write_str("Phone(…)"),
            Subject::Contact(id) => f.debug_tuple("Contact").field(id).finish(),
        }
    }
}

impl Subject {
    /// The same person in the one form every module compares: an email address trimmed and lowercased, a phone number
    /// as `+` and 8 to 15 digits (spaces, dots, dashes and parentheses removed, a leading `00` read as `+`). Store
    /// that form, so the value [`SubjectData`] receives finds your rows. An email address the server's email rule
    /// refuses, or a phone number without its country code, is a validation error on the field `value`.
    ///
    /// ```
    /// use autoxide_kernel::privacy::Subject;
    ///
    /// let typed = Subject::Email(" Ada@Example.com ".to_owned());
    /// assert_eq!(typed.normalized()?, Subject::Email("ada@example.com".to_owned()));
    /// let typed = Subject::Phone("0084 912-345-678".to_owned());
    /// assert_eq!(typed.normalized()?, Subject::Phone("+84912345678".to_owned()));
    /// # Ok::<(), autoxide_kernel::error::Error>(())
    /// ```
    pub fn normalized(&self) -> Result<Subject, Error> {
        match self {
            Subject::User(_) | Subject::Contact(_) => Ok(self.clone()),
            // Luật email chung của kernel: lỗi nói rõ phải sửa gì (`email`, `email_mixed_scripts`, `email_confusable`).
            Subject::Email(email) => {
                let mut problems = Vec::new();
                crate::values::email::checked(email, "value", &mut problems)
                    .map(Subject::Email)
                    .ok_or_else(|| Error::validation(problems))
            }
            Subject::Phone(phone) => normalize_phone(phone).map(Subject::Phone).ok_or_else(|| {
                Error::validation(vec![FieldError::new(
                    "value",
                    "format",
                    "must be a phone number in international format: `+`, then the country code and number (8 to 15 \
                     digits)",
                )])
            }),
        }
    }
}

// Số có mã nước ở dạng E.164. Số nội địa (không `+` hay `00`) bị từ chối: một số có thể thuộc nhiều nước.
fn normalize_phone(raw: &str) -> Option<String> {
    let compact: String =
        raw.chars().filter(|c| !matches!(c, ' ' | '.' | '-' | '(' | ')' | '\t')).collect();
    let compact = compact.trim();
    let digits = compact.strip_prefix('+').or_else(|| compact.strip_prefix("00"))?;
    let valid = (8..=15).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !digits.starts_with('0');
    valid.then(|| format!("+{digits}"))
}

/// The data a module holds about people without an account, found by email address, phone number or person record: form
/// submissions, newsletter subscribers, guest orders. Contribute it with
/// `context.contribute::<dyn SubjectData>(…)` ([`StartContext::contribute`](crate::module::StartContext::contribute)),
/// and in `Module::dormant` with
/// [`DormantContext::subject_data`](crate::module::DormantContext::subject_data), so a turned-off module still answers.
///
/// Called when staff answer a request of that person. `subject` is always [normalized](Subject::normalized) and never
/// a [`Subject::User`] (those are [`PersonalData`](super::PersonalData) and [`USER_DELETED`](super::USER_DELETED)).
/// Answer kinds you do not keep, and kinds added later, with nothing. Look only in `tenant`, and never put the email
/// address or phone number in a log, an event or an error message. An error of one module is answered as
/// `kernel.subject_data_failed` with the module's name; log its cause yourself.
///
/// ```
/// use autoxide_kernel::error::Error;
/// use autoxide_kernel::privacy::{Subject, SubjectData};
/// use autoxide_kernel::tenancy::TenantContext;
/// use serde_json::{Value, json};
///
/// # async fn submissions(_: &TenantContext, _: &str) -> Result<Vec<String>, Error> { Ok(Vec::new()) }
/// # async fn delete_submissions(_: &TenantContext, _: &str) -> Result<(), Error> { Ok(()) }
/// struct Submissions;
///
/// #[autoxide_kernel::async_trait]
/// impl SubjectData for Submissions {
///     async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
///         match subject {
///             Subject::Email(email) => Ok(json!({"submissions": submissions(tenant, email).await?})),
///             _ => Ok(Value::Null),
///         }
///     }
///
///     async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
///         match subject {
///             Subject::Email(email) => delete_submissions(tenant, email).await,
///             _ => Ok(()),
///         }
///     }
/// }
/// ```
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`. Hai hàm đều bắt buộc: module giữ dữ liệu
// mà quên phần xoá thì không biên dịch, thay vì lặng lẽ không xoá gì.
#[async_trait::async_trait]
pub trait SubjectData: Send + Sync {
    /// All data about `subject` the module holds in `tenant`, as human-readable JSON (no secrets, hashes or tokens);
    /// `null` when it holds none.
    async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error>;

    /// Deletes or anonymizes everything the module holds about `subject` in `tenant`, except what the law makes it
    /// keep. Called again after a failure of this module or of another one, so it must succeed when nothing is left.
    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error>;
}

/// Consent of any data subject, with or without an account, to the purposes the tenant declared, published by the
/// `privacy` module. Get it with `context.require::<dyn SubjectConsents>()`, or `Manifest::optional` and
/// `StartContext::optional` for a module that also runs without `privacy`.
///
/// Show the person the notice in use, record their answer with its version, and ask again before each processing: a
/// withdrawal, a purpose turned off or a notice requiring consent again counts at once.
///
/// ```
/// use autoxide_kernel::error::Error;
/// use autoxide_kernel::privacy::{ConsentChannel, Subject, SubjectConsent, SubjectConsents};
/// use autoxide_kernel::tenancy::TenantContext;
///
/// async fn subscribe(
///     consents: &dyn SubjectConsents,
///     tenant: &TenantContext,
///     email: &str,
///     notice_version: i32,
/// ) -> Result<bool, Error> {
///     let guest = Subject::Email(email.to_owned());
///     let answer = SubjectConsent::grant("newsletter", notice_version, ConsentChannel::Web)
///         .evidence("signup form, address confirmed by mail");
///     consents.record_subject_consent(tenant, &guest, answer).await
/// }
/// ```
#[async_trait::async_trait]
pub trait SubjectConsents: Send + Sync {
    /// The notice in use of the purpose with key `purpose`, to show the person before recording their consent.
    /// `privacy.purpose_not_found` when the purpose does not exist, is turned off, or its notice cannot take consent
    /// yet (published by a tenant that a 0.9 release merged into this one, or the key changed since it was published).
    async fn current_notice(
        &self,
        tenant: &TenantContext,
        purpose: &str,
    ) -> Result<CurrentNotice, Error>;

    /// Whether `subject` may be processed for the purpose with key `purpose` NOW: their latest answer is a consent to
    /// a notice version still in force, the purpose is on, and no request to restrict or object to it is in force. For
    /// a child (by the birth date recorded) or a person with a legal representative, the parent's, guardian's or
    /// representative's consent is needed. A person never seen has no consent: `false`. For a purpose that does not
    /// rest on consent: whether the purpose is on and not restricted. `privacy.purpose_not_found` for a purpose the
    /// tenant never declared; an invalid email address or phone number is a validation error. Reads the latest
    /// committed state.
    async fn has_subject_consent(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        purpose: &str,
    ) -> Result<bool, Error>;

    /// Records an answer of `subject`, on behalf of the calling module, which answers for who gave it: a consent of a signed-in
    /// person belongs in `PUT /api/v1/privacy/me/consents/{purpose_id}`, which refuses one whose session was cut meanwhile. For
    /// example a newsletter form after the address
    /// was confirmed. A withdrawal, by anyone, ends both the person's and the guardian's consent. Returns whether the
    /// consent counts now, as [`has_subject_consent`](Self::has_subject_consent) would. A consent is refused with
    /// `privacy.notice_outdated` when it names another version than the one in use, `privacy.purpose_inactive` when the
    /// purpose is off, `privacy.consent_not_basis` when the purpose does not rest on consent, and
    /// `privacy.not_a_child` when a guardian answers for a person who needs none. A person seen for the first time is
    /// registered even when the answer is refused. `privacy.subject_not_found`: the person was erased at that very
    /// moment; call again, and they are registered anew.
    ///
    /// The answer must be the person's own. An endpoint that records a consent someone else reports (staff typing in a
    /// paper form) declares `approval = "agent"`, so an AI agent does not give consent for people on its own; one that
    /// records a withdrawal does not wait (`approval_unless`).
    async fn record_subject_consent(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        consent: SubjectConsent,
    ) -> Result<bool, Error>;

    /// A token that withdraws the consent of `subject` (registered the first time) to the purpose with key `purpose`, to
    /// put in a link of the mails sent to them. Whoever holds it can only withdraw, never consent, at `POST /api/v1/privacy/withdrawals`. It does
    /// not expire (withdrawing must stay as easy as consenting) and survives key rotation while the old key is kept.
    async fn withdrawal_token(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        purpose: &str,
    ) -> Result<String, Error>;
}

/// The notice in use of a purpose: what a person reads before consenting (Law 91/2025/QH15 Article 9).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CurrentNotice {
    /// The version to name in [`SubjectConsent::grant`].
    pub version: i32,
    /// The text to show.
    pub text: String,
    /// Sensitive personal data is processed; the person must be told.
    pub sensitive: bool,
    /// The processing rests on consent: ask for it. `false`: it rests on another legal basis, so show the notice for
    /// information only — recording a consent is refused (`privacy.consent_not_basis`).
    pub needs_consent: bool,
}

impl CurrentNotice {
    /// Version `version` of a notice with `text`, for a purpose that rests on consent and processes no sensitive data.
    /// For providers and test fakes.
    pub fn new(version: i32, text: impl Into<String>) -> Self {
        CurrentNotice { version, text: text.into(), sensitive: false, needs_consent: true }
    }

    /// Whether sensitive personal data is processed.
    #[must_use]
    pub fn sensitive(mut self, sensitive: bool) -> Self {
        self.sensitive = sensitive;
        self
    }

    /// Whether the processing rests on consent.
    #[must_use]
    pub fn needs_consent(mut self, needs_consent: bool) -> Self {
        self.needs_consent = needs_consent;
        self
    }
}

/// Where an answer was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConsentChannel {
    /// A web page.
    Web,
    /// A mobile or desktop app.
    App,
    /// A program calling an API for the person.
    Api,
    /// A paper form.
    Paper,
    /// A phone call.
    Call,
    /// A text message.
    Sms,
    /// An email.
    Email,
    /// Anything else.
    Other,
}

impl ConsentChannel {
    /// The name in the consent history: `web`, `app`, `api`, `paper`, `call`, `sms`, `email` or `other`.
    pub fn as_str(self) -> &'static str {
        match self {
            ConsentChannel::Web => "web",
            ConsentChannel::App => "app",
            ConsentChannel::Api => "api",
            ConsentChannel::Paper => "paper",
            ConsentChannel::Call => "call",
            ConsentChannel::Sms => "sms",
            ConsentChannel::Email => "email",
            ConsentChannel::Other => "other",
        }
    }
}

/// Who a [`Guardian`] is to the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GuardianRelation {
    /// The father or mother.
    Parent,
    /// The guardian.
    Guardian,
    /// A representative appointed by a court.
    CourtAppointed,
}

impl GuardianRelation {
    /// The name in the consent history: `parent`, `guardian` or `court_appointed`.
    pub fn as_str(self) -> &'static str {
        match self {
            GuardianRelation::Parent => "parent",
            GuardianRelation::Guardian => "guardian",
            GuardianRelation::CourtAppointed => "court_appointed",
        }
    }
}

/// A parent, guardian or legal representative answering for a person who cannot answer alone (a child).
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Guardian {
    /// Who they are to the person.
    pub relation: GuardianRelation,
    /// Their name, 1 to 200 characters: who gave the consent.
    pub name: String,
}

impl Guardian {
    /// A guardian named `name`.
    pub fn new(relation: GuardianRelation, name: impl Into<String>) -> Self {
        Guardian { relation, name: name.into() }
    }
}

// Tên người thật: không in ra log qua `{:?}`.
impl fmt::Debug for Guardian {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Guardian").field("relation", &self.relation).finish_non_exhaustive()
    }
}

/// One answer to record for a [`Subject`]: [`grant`](Self::grant) or [`withdraw`](Self::withdraw). Its `Debug` output
/// hides the evidence.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubjectConsent {
    /// Key of the purpose.
    pub purpose: String,
    /// The notice version the person read and consents to; `None`: they refuse or withdraw.
    pub granted_version: Option<i32>,
    /// Where it was given.
    pub channel: ConsentChannel,
    /// Proof of the answer (a form submission id, a confirmation mail id), up to 500 characters; never the email
    /// address or phone number. Required when a guardian consents.
    pub evidence: Option<String>,
    /// A parent or guardian answering for the person; `None`: the person themselves.
    pub guardian: Option<Guardian>,
}

// Bằng chứng là chữ tự do của module: có thể lỡ mang địa chỉ hay tên người.
impl fmt::Debug for SubjectConsent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubjectConsent")
            .field("purpose", &self.purpose)
            .field("granted_version", &self.granted_version)
            .field("channel", &self.channel)
            .field("guardian", &self.guardian)
            .finish_non_exhaustive()
    }
}

impl SubjectConsent {
    /// The person consents to the purpose with key `purpose`, after reading version `notice_version` of its notice
    /// ([`CurrentNotice::version`]).
    pub fn grant(purpose: impl Into<String>, notice_version: i32, channel: ConsentChannel) -> Self {
        SubjectConsent {
            purpose: purpose.into(),
            granted_version: Some(notice_version),
            channel,
            evidence: None,
            guardian: None,
        }
    }

    /// The person refuses the purpose with key `purpose`, or withdraws their consent to it.
    pub fn withdraw(purpose: impl Into<String>, channel: ConsentChannel) -> Self {
        SubjectConsent {
            purpose: purpose.into(),
            granted_version: None,
            channel,
            evidence: None,
            guardian: None,
        }
    }

    /// With proof of the answer.
    #[must_use]
    pub fn evidence(mut self, evidence: impl Into<String>) -> Self {
        self.evidence = Some(evidence.into());
        self
    }

    /// Given by a parent or guardian on the person's behalf.
    #[must_use]
    pub fn guardian(mut self, guardian: Guardian) -> Self {
        self.guardian = Some(guardian);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Email theo luật chung của kernel: chuẩn hoá chữ thường, bỏ khoảng trắng; địa chỉ kernel từ chối (sai dạng, tên
    // miền một nhãn, trộn hệ chữ, chữ trông như Latin như `КОТ`) là lỗi kiểm với mã nói rõ phải sửa gì.
    #[test]
    fn email_theo_luat_chung_cua_kernel() {
        let normalized = Subject::Email("  Ada.Lovelace@Example.COM \n".to_owned()).normalized();
        assert_eq!(normalized.unwrap(), Subject::Email("ada.lovelace@example.com".to_owned()));
        for (bad, code) in [
            ("", "email"),
            ("ada", "email"),
            ("ada@", "email"),
            ("@example.com", "email"),
            ("ada@example", "email"),
            ("a da@example.com", "email"),
            ("a@b@c.com", "email"),
            ("a@.com", "email"),
            ("\u{41a}\u{41e}\u{422}@example.com", "email_confusable"),
        ] {
            let error = Subject::Email(bad.to_owned()).normalized().unwrap_err();
            let codes: Vec<&str> = error.fields().iter().map(|field| field.code.as_str()).collect();
            assert_eq!(codes, [code], "{bad}");
        }
    }

    #[test]
    fn so_dien_thoai_theo_e164() {
        for good in ["+84 912.345-678", "0084 (912) 345 678", "(+84) 912 345 678\n"] {
            let normalized = Subject::Phone(good.to_owned()).normalized().unwrap();
            assert_eq!(normalized, Subject::Phone("+84912345678".to_owned()), "{good}");
        }
        for bad in ["0912345678", "+0912345678", "+84 abc", "+1234567", "+1234567890123456"] {
            assert!(Subject::Phone(bad.to_owned()).normalized().is_err(), "{bad}");
        }
    }

    #[test]
    fn debug_khong_in_dia_chi_so_dien_thoai_hay_ten() {
        let shown = format!(
            "{:?} {:?} {:?}",
            Subject::Email("ada@example.com".to_owned()),
            Subject::Phone("+84912345678".to_owned()),
            SubjectConsent::grant("newsletter", 1, ConsentChannel::Web)
                .evidence("call with ada")
                .guardian(Guardian::new(GuardianRelation::Parent, "Grace Hopper")),
        );
        for hidden in ["ada", "912", "Grace"] {
            assert!(!shown.contains(hidden), "{shown}");
        }
    }
}
