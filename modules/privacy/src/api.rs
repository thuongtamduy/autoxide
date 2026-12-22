//! Contract of the `privacy` module for other modules: only what is here may be used from outside
//! (`autoxide_privacy::api::…`). Another module asks whether a person consents to a purpose before processing their
//! data for it:
//!
//! ```text
//! let consents = context.require::<dyn autoxide_privacy::api::Consents>()?;
//! if consents.has_consent(&tenant, user_id, "marketing.email").await? { … }
//! ```
//!
//! That module must be registered AFTER `privacy` in `crates/app/src/modules.rs`. A module that keeps processing
//! running (a mailing list, a recurring export) also subscribes to [`CONSENT_RECORDED`] and stops when
//! [`withdrawal`] returns the person and purpose; consent also stops counting for everyone at once when a purpose is
//! turned off or a notice requiring consent again is published (`privacy.purpose_updated`), so it asks
//! [`Consents::has_consent`] again before each run.
//!
//! A person may also ask to restrict, or object to, the processing of their data for a purpose (a data subject request
//! of kind `restrict` or `object`). From the moment it is recorded, [`Consents::has_consent`] answers `false` for that
//! purpose and [`Consents::is_restricted`] `true` — ask the latter before processing that does not rest on consent.
//! [`PROCESSING_RESTRICTED`] is recorded then; [`restriction`] reads it. When such a request is rejected, or cancelled
//! because the account was deleted, [`PROCESSING_RESUMED`] is recorded.
//!
//! People without an account (a guest buyer, a newsletter reader, a customer entered by staff) are data subjects too.
//! [`SubjectConsents`] records and answers their consent by [`Subject`] (an email address, a phone number, a person
//! record of another module, or a user), and issues the token of a withdrawal link to put in the mails sent to them.
//!
//! Before asking for consent, show the person the notice in use ([`SubjectConsents::current_notice`], or without
//! sign-in `GET /api/v1/privacy/notices/{key}`) and record its version with their answer.
//!
//! A child's consent counts only with the consent of a parent or guardian, and also their own from the age the law
//! sets (both thresholds are data with effective dates, `GET /api/v1/privacy/rules`): record the person's birth date
//! (`PUT /api/v1/privacy/subjects/{id}/birth-date` for staff, [`SubjectConsents::record_birth_date`] for a module,
//! `PUT /api/v1/privacy/me/birth-date` for the user themselves) when they may be a child. With no birth date the person counts as
//! an adult: checking a person's age before processing their data is the tenant's duty (Decree 330/2026/ND-CP Article
//! 60), the module only applies the birth date it is given.
//!
//! An adult with a legal representative recorded (`PUT /api/v1/privacy/subjects/{id}/representative`: lacking, or with
//! limited, legal capacity) counts like a young child: only the representative's consent counts. Recording, clearing
//! or changing it withdraws every answer held (a [`CONSENT_RECORDED`] withdrawal, channel `voided`): ask again.

use autoxide_kernel::error::Error;
use autoxide_kernel::event::Delivered;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Name of the event recorded each time a person, or their parent or guardian, gives or withdraws consent to a
/// purpose. `payload.after` has `subject_id`, `subject_kind`, `user_id` (`null` for a person without an account),
/// `purpose_key`, `granted`, `party`, `notice_version` and `channel`.
pub const CONSENT_RECORDED: &str = "privacy.consent_recorded";

/// `(user id, purpose key)` of a [`CONSENT_RECORDED`] event that withdraws the consent of a user; `None` for a grant,
/// a person without an account (see [`subject_withdrawal`]), another event or a wrong shape.
pub fn withdrawal(event: &Delivered) -> Option<(Uuid, String)> {
    if event.name != CONSENT_RECORDED {
        return None;
    }
    let after = event.payload.get("after")?;
    if after.get("granted")?.as_bool()? {
        return None;
    }
    let user = after.get("user_id")?.as_str()?.parse().ok()?;
    let purpose = after.get("purpose_key")?.as_str()?.to_owned();
    Some((user, purpose))
}

/// `(subject id, purpose key)` of a [`CONSENT_RECORDED`] event that withdraws consent, for every kind of subject (the
/// subject id of a user is the user id; [`SubjectConsents::subject_id`] gives the others). `None` for a grant, another
/// event or a wrong shape.
pub fn subject_withdrawal(event: &Delivered) -> Option<(Uuid, String)> {
    if event.name != CONSENT_RECORDED {
        return None;
    }
    let after = event.payload.get("after")?;
    if after.get("granted")?.as_bool()? {
        return None;
    }
    let subject = after.get("subject_id")?.as_str()?.parse().ok()?;
    let purpose = after.get("purpose_key")?.as_str()?.to_owned();
    Some((subject, purpose))
}

/// Name of the event recorded when a person without an account was erased (`DELETE /api/v1/privacy/subjects/{id}`):
/// their identifier and birth date are gone; the consent history stays as proof under the bare id. `payload` has
/// `subject_id`, `kind` and `contact_id` (the person record of another module for kind `contact`, else `null`). A
/// module keeping data about that contact deletes it.
pub const SUBJECT_ERASED: &str = autoxide_kernel::privacy::SUBJECT_ERASED;

/// Name of the event recorded when a person asks to restrict, or objects to, the processing of their data. `payload`
/// has `request_id`, `user_id`, `kind` (`restrict` or `object`), `purpose_id` and `purpose_key` (both `null`: every
/// purpose).
pub const PROCESSING_RESTRICTED: &str = "privacy.processing_restricted";

/// Name of the event recorded when a request to restrict, or objection to, processing stops applying (rejected, or
/// cancelled because the account was deleted). Same payload as [`PROCESSING_RESTRICTED`]. Ask again before resuming:
/// another request, or the lack of consent, may still stop the processing.
pub const PROCESSING_RESUMED: &str = "privacy.processing_resumed";

/// `(user id, purpose key)` of a [`PROCESSING_RESTRICTED`] or [`PROCESSING_RESUMED`] event; the key is `None` when
/// every purpose is concerned. `None` for another event or a wrong shape.
pub fn restriction(event: &Delivered) -> Option<(Uuid, Option<String>)> {
    if event.name != PROCESSING_RESTRICTED && event.name != PROCESSING_RESUMED {
        return None;
    }
    let user = event.payload.get("user_id")?.as_str()?.parse().ok()?;
    let purpose = match event.payload.get("purpose_key")? {
        serde_json::Value::Null => None,
        key => Some(key.as_str()?.to_owned()),
    };
    Some((user, purpose))
}

/// Name of the event recorded when a data subject must be told how their request stands: it was extended once, or
/// closed as completed or rejected. `payload` has `request_id`, `subject_id`, `user_id` (`null` for a person without an
/// account), `kind`, `outcome` (`extended`, `completed` or `rejected`), `due_at`, `closed_at` and `guardian_relation`
/// (set when a parent, guardian or legal representative made the request: tell them too); never the reason, which the
/// person reads with the request. A module that sends notifications tells the user, once per `request_id` and
/// `outcome`; [`request_outcome`] reads it, and [`OutcomeRecipients`] gives the address of a person without an
/// account or of the parent or guardian.
pub const REQUEST_OUTCOME: &str = "privacy.request_outcome";

/// What a [`REQUEST_OUTCOME`] event says, read by [`request_outcome`]. Never has the reason, the grounds or an address.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RequestOutcome {
    /// The request.
    pub request_id: Uuid,
    /// The data subject.
    pub subject_id: Uuid,
    /// The user to tell; `None` for a person without an account (use [`OutcomeRecipients`]).
    pub user_id: Option<Uuid>,
    /// `extended`, `completed` or `rejected`.
    pub outcome: String,
    /// Deadline to carry it out, extension included.
    pub due_at: Timestamp,
    /// When it was closed; `None` for `extended`.
    pub closed_at: Option<Timestamp>,
    /// `parent`, `guardian` or `court_appointed` when a parent or guardian made the request: tell them too
    /// ([`OutcomeRecipients`]); `None`: the person themselves.
    pub guardian_relation: Option<String>,
}

/// The [`RequestOutcome`] of a [`REQUEST_OUTCOME`] event; `None` for another event, an unknown `outcome` or a wrong
/// shape.
pub fn request_outcome(event: &Delivered) -> Option<RequestOutcome> {
    if event.name != REQUEST_OUTCOME {
        return None;
    }
    let payload = &event.payload;
    let id = |key: &str| payload.get(key)?.as_str()?.parse::<Uuid>().ok();
    let time =
        |key: &str| payload.get(key)?.as_str().and_then(|raw| Timestamp::parse_rfc3339(raw).ok());
    let outcome = payload.get("outcome")?.as_str()?;
    if !["extended", "completed", "rejected"].contains(&outcome) {
        return None;
    }
    Some(RequestOutcome {
        request_id: id("request_id")?,
        subject_id: id("subject_id")?,
        user_id: id("user_id"),
        outcome: outcome.to_owned(),
        due_at: time("due_at")?,
        closed_at: time("closed_at"),
        guardian_relation: payload
            .get("guardian_relation")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
    })
}

/// Where to tell a person without an account, or the parent or guardian who made a request, how it stands.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutcomeRecipient {
    /// The address given with the request, normalized. Send only there; never log it.
    pub email: String,
    /// `vi` or `en`; `None`: the sender's default.
    pub locale: Option<String>,
}

impl std::fmt::Debug for OutcomeRecipient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutcomeRecipient").field("locale", &self.locale).finish_non_exhaustive()
    }
}

impl OutcomeRecipient {
    /// An address in `locale` (`None`: default).
    pub fn new(email: impl Into<String>, locale: Option<String>) -> Self {
        OutcomeRecipient { email: email.into(), locale }
    }
}

/// The address to tell about a [`REQUEST_OUTCOME`] when [`RequestOutcome::user_id`] is `None` or a parent or guardian
/// made the request. The module providing [`Consents`] provides this too.
#[autoxide_kernel::async_trait]
pub trait OutcomeRecipients: Send + Sync {
    /// Any module can ask for any request of the tenant, so ask only from the listener of [`REQUEST_OUTCOME`], once
    /// per event. The address given with request `request_id` (by the person, the parent or guardian, or the staff who
    /// recorded it), if one was given for someone who needs it, it is the subject's own address on record or its owner
    /// confirmed it (see [`ContactConfirmations`]), and it is still kept: it is deleted a day after the request closes,
    /// when it was not confirmed in time, and when the subject is erased. `None` otherwise: nothing to send.
    async fn outcome_recipient(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<Option<OutcomeRecipient>, Error>;
}

/// Name of the event recorded when a data subject request was made with an email address to tell how it stands that is
/// not the subject's own address on record (a parent or guardian, staff recording it, a user making it for a child).
/// `payload` has `request_id` only: never the address or a token. The module that sends mails subscribes to it, calls
/// [`ContactConfirmations::contact_confirmation`] with [`request_contact_id`], and sends the mail it returns, once per
/// `request_id`. Until the owner confirms, [`OutcomeRecipients`] gives `None` for that request.
pub const REQUEST_CONTACT_ADDED: &str = "privacy.request_contact_added";

/// `request_id` of a [`REQUEST_CONTACT_ADDED`] event; `None` for another event or a wrong shape.
pub fn request_contact_id(event: &Delivered) -> Option<Uuid> {
    if event.name != REQUEST_CONTACT_ADDED {
        return None;
    }
    event.payload["request_id"].as_str()?.parse().ok()
}

/// The mail asking the owner of an address to confirm it, for one [`REQUEST_CONTACT_ADDED`] event. Its `Debug` output
/// hides the address, the token and the link, so logging it leaks nothing.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContactConfirmationMail {
    /// The address left with the request, normalized. Send only there.
    pub email: String,
    /// Language of the mail: `vi` or `en`; `None`: default.
    pub locale: Option<String>,
    /// Id of the request, to quote in the mail.
    pub request_id: Uuid,
    /// A fresh confirmation token: whoever holds it confirms the address at
    /// `POST /api/v1/privacy/request-contacts/confirm`. Put it in the mail only; never log it or put it in an event.
    pub token: String,
    /// When the token stops working; an address not confirmed by then is deleted.
    pub expires_at: Timestamp,
    /// The page of the tenant's app that takes the token (the tenant setting `privacy.link.contact_confirmation`,
    /// `{token}` already filled); `None` when the tenant set none: put the token itself in the mail.
    pub link: Option<String>,
}

impl std::fmt::Debug for ContactConfirmationMail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContactConfirmationMail")
            .field("locale", &self.locale)
            .field("request_id", &self.request_id)
            .field("expires_at", &self.expires_at)
            .field("link", &self.link.as_ref().map(|_| "…"))
            .finish_non_exhaustive()
    }
}

impl ContactConfirmationMail {
    /// A mail to `email` in `locale` for request `request_id`, carrying `token` (valid until `expires_at`), and the
    /// page `link` when the tenant set one.
    pub fn new(
        email: impl Into<String>,
        locale: Option<String>,
        request_id: Uuid,
        token: impl Into<String>,
        expires_at: Timestamp,
        link: Option<String>,
    ) -> Self {
        ContactConfirmationMail {
            email: email.into(),
            locale,
            request_id,
            token: token.into(),
            expires_at,
            link,
        }
    }
}

/// Mails asking the owner of an address left with a data subject request to confirm it. The module providing
/// [`Consents`] provides this too.
#[autoxide_kernel::async_trait]
pub trait ContactConfirmations: Send + Sync {
    /// The mail for request `request_id` of a [`REQUEST_CONTACT_ADDED`] event, with a token issued now. `None` when
    /// there is nothing to send: the address was confirmed, deleted or not confirmed in time, the subject was erased,
    /// or, for a request not recorded by staff, the address already got 3 confirmation mails today.
    async fn contact_confirmation(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<Option<ContactConfirmationMail>, Error>;
}

/// Consent of data subjects to the purposes the tenant declared.
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Consents: Send + Sync {
    /// Whether the consent of user `user_id` of tenant `tenant` to the purpose with key `purpose` counts NOW: their
    /// latest answer is a consent, the purpose is on, its notice in use was published by this tenant, and the
    /// consent was given to a notice version not replaced by a change that requires consent again
    /// (`consent_from_version`), and no request to restrict or object to it is in force (see [`is_restricted`]).
    /// Anything else is `false`: no answer (silence is not consent), a withdrawal, a purpose turned off, a consent to a
    /// replaced notice, a restriction or objection. The same rule as `effective` in the REST and MCP answers.
    /// A purpose the tenant never declared is the error `privacy.purpose_not_found`, so a typo fails loudly. Reads
    /// the latest committed state, never a lagging replica: a withdrawal counts at once.
    ///
    /// [`is_restricted`]: Consents::is_restricted
    async fn has_consent(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error>;

    /// [`has_consent`](Consents::has_consent) for many users at once: the ids among `user_ids` whose consent to the
    /// purpose with key `purpose` counts NOW, in input order, without repeats. The same rule and errors; a few queries
    /// per thousand ids instead of a few per user — ask it before a run over many people (a mailing, an export).
    /// The default asks [`has_consent`](Consents::has_consent) for each id.
    async fn has_consent_many(
        &self,
        tenant: &TenantContext,
        user_ids: &[Uuid],
        purpose: &str,
    ) -> Result<Vec<Uuid>, Error> {
        let mut counted = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for id in user_ids {
            if seen.insert(*id) && self.has_consent(tenant, *id, purpose).await? {
                counted.push(*id);
            }
        }
        Ok(counted)
    }

    /// Whether user `user_id` of tenant `tenant` asked to restrict, or objected to, the processing of their data for
    /// the purpose with key `purpose`, and that request is in force NOW: a request of kind `restrict` or `object` for
    /// this purpose (or for every purpose) that is open or was completed — not rejected, not cancelled — and that was
    /// recorded after the person's latest consent to the purpose (consenting again afterwards lifts it for that
    /// purpose). Ask it before processing that does not rest on consent; [`has_consent`](Consents::has_consent)
    /// already includes it. A purpose the tenant never declared is the error `privacy.purpose_not_found`. Reads the
    /// latest committed state.
    async fn is_restricted(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error>;
}

/// Who a consent is about.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Subject {
    /// A user account of the tenant, by id: the same subject as in [`Consents`].
    User(Uuid),
    /// A person known by email address. Compared trimmed and lowercased; kept only as a keyed hash, never in clear.
    Email(String),
    /// A person known by phone number, in international format (`+84912345678`; spaces, dots, dashes and parentheses
    /// are ignored). Kept only as a keyed hash.
    Phone(String),
    /// A person record kept by another module (a customer entered by staff, a CRM contact), by its id.
    Contact(Uuid),
}

/// A parent or guardian answering on behalf of a child.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Guardian {
    /// `parent`, `guardian` or `court_appointed` (a representative appointed by a court).
    pub relation: String,
    /// Name of the person answering, 1 to 200 characters: who gave the consent.
    pub name: String,
}

impl Guardian {
    pub fn new(relation: impl Into<String>, name: impl Into<String>) -> Self {
        Guardian { relation: relation.into(), name: name.into() }
    }
}

/// The notice in use of a purpose: what a person reads before consenting (Law 91/2025/QH15 Article 9).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CurrentNotice {
    /// The version to name in [`SubjectConsent::new`].
    pub version: i32,
    /// The text to show.
    pub text: String,
    /// Sensitive personal data is processed; the person must be told.
    pub sensitive: bool,
    /// What the processing rests on: ask for consent only when it is `consent`; for another basis show the notice for
    /// information — recording a consent is refused (`privacy.consent_not_basis`).
    pub legal_basis: String,
}

/// One consent or withdrawal to record for a [`Subject`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubjectConsent {
    /// Key of the purpose.
    pub purpose: String,
    /// `true`: consent; `false`: refuse or withdraw.
    pub granted: bool,
    /// The notice version the person read; a consent must name the version in use.
    pub notice_version: i32,
    /// Where it was given: `web`, `app`, `api`, `paper`, `call`, `sms`, `email` or `other`.
    pub channel: String,
    /// Proof of the answer (a form submission id, a confirmation mail id), up to 500 characters. Required when a guardian
    /// consents.
    pub evidence: Option<String>,
    /// A parent or guardian answering for a child; `None`: the person themselves.
    pub guardian: Option<Guardian>,
}

impl SubjectConsent {
    /// The person's own answer to the purpose with key `purpose`, given on `channel` after reading `notice_version`.
    pub fn new(
        purpose: impl Into<String>,
        granted: bool,
        notice_version: i32,
        channel: impl Into<String>,
    ) -> Self {
        SubjectConsent {
            purpose: purpose.into(),
            granted,
            notice_version,
            channel: channel.into(),
            evidence: None,
            guardian: None,
        }
    }

    /// With proof of the answer.
    pub fn evidence(mut self, evidence: impl Into<String>) -> Self {
        self.evidence = Some(evidence.into());
        self
    }

    /// Given by a parent or guardian on behalf of a child.
    pub fn by_guardian(mut self, guardian: Guardian) -> Self {
        self.guardian = Some(guardian);
        self
    }
}

/// Consent of any data subject, with or without an account. The module providing [`Consents`] provides this too.
//
// Trait riêng thay vì thêm hàm vào `Consents`: module khác có bản giả của `Consents` trong test — thêm hàm bắt buộc
// làm hỏng chúng, còn hàm mặc định thì không có câu trả lời đúng nào để viết.
#[autoxide_kernel::async_trait]
pub trait SubjectConsents: Send + Sync {
    /// Id of `subject` in tenant `tenant`, registering it the first time (the same id each time after). The id of a
    /// [`Subject::User`] is the user id. An email or phone number that is not valid is a validation error.
    async fn subject_id(&self, tenant: &TenantContext, subject: &Subject) -> Result<Uuid, Error>;

    /// Whether the consent of `subject` to the purpose with key `purpose` counts NOW — the rule of
    /// [`Consents::has_consent`], plus, for a child (by the birth date recorded), the consent of a parent or guardian,
    /// and also the child's own from the age the law sets; for a person with a legal representative recorded, only the
    /// representative's. A subject never registered has no consent: `false`. An email or phone number that is not
    /// valid (the server's email rule, international phone format) is a validation error, even for a subject registered
    /// before the rule refused it.
    async fn has_subject_consent(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        purpose: &str,
    ) -> Result<bool, Error>;

    /// The notice in use of the purpose with key `purpose`, to show the person before recording their consent.
    /// `privacy.purpose_not_found` when the purpose does not exist, is turned off, or its notice cannot take consent yet
    /// (published by a merged tenant, or the key changed since it was published).
    async fn current_notice(
        &self,
        tenant: &TenantContext,
        purpose: &str,
    ) -> Result<CurrentNotice, Error>;

    /// Records a consent or withdrawal of `subject` (registering it the first time), on behalf of the calling module:
    /// for example a newsletter form after the address was confirmed. A withdrawal, by anyone, ends both the person's
    /// and the guardian's consent. Returns whether the consent counts now. The errors of the REST endpoint
    /// `PUT /api/v1/privacy/subjects/{id}/consents/{purpose_id}`.
    async fn record_subject_consent(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        consent: SubjectConsent,
    ) -> Result<bool, Error>;

    /// A token that withdraws the consent of `subject` to the purpose with key `purpose`, to put in a link of the mails
    /// sent to them. Whoever holds it can only withdraw, never consent, at `POST /api/v1/privacy/withdrawals`. It does
    /// not expire (withdrawing must stay as easy as consenting) and survives key rotation while the old key is kept.
    async fn withdrawal_token(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        purpose: &str,
    ) -> Result<String, Error>;

    /// A token that lets `subject` (registering it the first time) make a data subject request without an account,
    /// at `POST /api/v1/privacy/subject-requests`, to put in a link of a mail sent to them. Valid for 30 days. A
    /// [`Subject::User`] is refused with `privacy.subject_is_user`: users sign in to make requests.
    async fn request_token(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<String, Error>;

    /// Records the birth date of `subject` (registering it the first time), replacing one recorded before: for example
    /// the sign-up form of the tenant's app after checking the person's age (Decree 330/2026/ND-CP Article 60). From
    /// then on a child needs the consent of a parent or guardian. A date in the future or before 1900 is a validation
    /// error on `birth_date`. A signed-in user may also give their own once, at `PUT /api/v1/privacy/me/birth-date`.
    async fn record_birth_date(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        birth_date: autoxide_kernel::time::Date,
    ) -> Result<(), Error>;
}

/// Name of the event recorded when someone asked for a new request link by email
/// (`POST /api/v1/privacy/subject-requests/links`), for every ask whether or not the address matched a data subject:
/// the audit log and webhooks cannot tell who is in the records. `payload` has `link_id` only: never the address, a
/// subject or a token. The module that sends mails subscribes to it, calls [`RequestLinks::request_link_mail`] with
/// [`request_link_id`], and sends the mail it returns (`None`: nothing to send), once per `link_id`, the same way for
/// both kinds of [`RequestLinkReply`].
pub const REQUEST_LINK_REQUESTED: &str = "privacy.request_link_requested";

/// `link_id` of a [`REQUEST_LINK_REQUESTED`] event; `None` for another event or a wrong shape.
pub fn request_link_id(event: &Delivered) -> Option<Uuid> {
    if event.name != REQUEST_LINK_REQUESTED {
        return None;
    }
    event.payload["link_id"].as_str()?.parse().ok()
}

/// What to mail for one [`REQUEST_LINK_REQUESTED`] event: exactly one mail to the address the person typed, whether or
/// not it matched a data subject, so the two cases leave the same traces (mail log, job queue, sent marks).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestLinkReply {
    /// The address matched a data subject: a link with a fresh token.
    Link(RequestLinkMail),
    /// The address matched no data subject: tell the person this address cannot be used to get a link (not that nothing
    /// is held about them: the tenant may hold data elsewhere).
    NoRecords(RequestLinkNoRecords),
}

/// The "this address cannot be used to get a link" mail of a [`RequestLinkReply`]. Its `Debug` output hides the address.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RequestLinkNoRecords {
    /// The address the person typed, normalized. Send only there.
    pub email: String,
    /// Language of the mail: `vi` or `en`.
    pub locale: String,
}

impl std::fmt::Debug for RequestLinkNoRecords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestLinkNoRecords").field("locale", &self.locale).finish_non_exhaustive()
    }
}

impl RequestLinkNoRecords {
    /// A mail to `email` in `locale`.
    pub fn new(email: impl Into<String>, locale: impl Into<String>) -> Self {
        RequestLinkNoRecords { email: email.into(), locale: locale.into() }
    }
}

/// The link mail of a [`RequestLinkReply`]. Its `Debug` output hides the address, the token and the link, so logging it
/// leaks nothing.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RequestLinkMail {
    /// The address the person typed, normalized. Send only there.
    pub email: String,
    /// Language of the mail: `vi` or `en`.
    pub locale: String,
    /// A fresh request token (see [`SubjectConsents::request_token`]): it lets whoever holds it make requests and see
    /// their status. Put it in the mail only; never log it or put it in an event.
    pub token: String,
    /// When the token stops working.
    pub expires_at: Timestamp,
    /// The page of the tenant's app that takes the token (the tenant setting `privacy.link.subject_request`, `{token}`
    /// already filled); `None` when the tenant set none: put the token itself in the mail.
    pub link: Option<String>,
}

impl std::fmt::Debug for RequestLinkMail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestLinkMail")
            .field("locale", &self.locale)
            .field("expires_at", &self.expires_at)
            .field("link", &self.link.as_ref().map(|_| "…"))
            .finish_non_exhaustive()
    }
}

impl RequestLinkMail {
    /// A mail to `email` in `locale` carrying `token` (valid until `expires_at`), and the page `link` when the tenant
    /// set one.
    pub fn new(
        email: impl Into<String>,
        locale: impl Into<String>,
        token: impl Into<String>,
        expires_at: Timestamp,
        link: Option<String>,
    ) -> Self {
        RequestLinkMail {
            email: email.into(),
            locale: locale.into(),
            token: token.into(),
            expires_at,
            link,
        }
    }
}

/// Mails with request links for people without an account. The module providing [`Consents`] provides this too.
#[autoxide_kernel::async_trait]
pub trait RequestLinks: Send + Sync {
    /// The mail for the ask `link_id` of a [`REQUEST_LINK_REQUESTED`] event: a link with a token issued now, or the
    /// "cannot be used to get a link" mail when the address matched no data subject. Send it, whichever it is. `None`
    /// when the ask is older than a day or was cleaned up (erasing the matched subject cleans up its asks).
    async fn request_link_mail(
        &self,
        tenant: &TenantContext,
        link_id: Uuid,
    ) -> Result<Option<RequestLinkReply>, Error>;
}
