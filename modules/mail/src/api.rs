//! Contract of the `mail` module for other modules.
//!
//! Sending mail goes through the shared trait `autoxide_kernel::mail::Mailer`. This module adds
//! [`MailFeedback`]: how a provider connector (a module in your own repository that receives a mail provider's
//! bounce and complaint webhooks and checks their signature) tells the core what happened to a mail, in a shape
//! that names no provider. Get it in `start` with `context.require::<dyn MailFeedback>()`, registering your
//! module after `mail`. [`MailCheck`] checks a mail against the sending rules without queuing it.

use autoxide_kernel::error::Error;
use autoxide_kernel::mail::Mail;
use autoxide_kernel::tenancy::TenantContext;

/// What a mail provider reported about one recipient address.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FeedbackKind {
    /// The receiving side refused the address itself for good (no such mailbox, no such domain). Counted like a
    /// hard bounce seen while sending: the address is suppressed after `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` of
    /// them, at least 24 hours apart. Report soft bounces (full mailbox, greylisting) as nothing at all.
    HardBounce,
    /// The recipient reported a mail as spam (a feedback-loop complaint). The address is suppressed at once.
    Complaint,
}

/// One report from a mail provider about one recipient address of one tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Feedback {
    /// The recipient address (`ada@example.com` or `Ada <ada@example.com>`).
    pub email: String,
    /// What happened.
    pub kind: FeedbackKind,
    /// The status the provider gave, kept on the record for people to read, e.g. `550 5.1.1`; at most 20
    /// characters are kept. `None`: the record shows `provider`.
    pub code: Option<String>,
    /// The `Message-ID` header of the mail the report is about (`<…@…>`, brackets optional), as the provider's
    /// webhook or the bounce message (RFC 3464, with the original headers) gives it. Mail sent by this server names
    /// its tenant and mail in it, so the report reaches exactly that mail. `None`: the most recent mail delivered to
    /// `email` in the tenant.
    pub message_id: Option<String>,
}

impl Feedback {
    /// A report of `kind` for `email`, without a status code.
    pub fn new(email: impl Into<String>, kind: FeedbackKind) -> Self {
        Feedback { email: email.into(), kind, code: None, message_id: None }
    }

    /// Sets the `Message-ID` of the mail the report is about.
    pub fn message_id(mut self, message_id: impl Into<String>) -> Self {
        self.message_id = Some(message_id.into());
        self
    }

    /// Sets the status the provider gave.
    pub fn code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }
}

/// What recording one [`Feedback`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FeedbackOutcome {
    /// Whether this report made the address suppressed (it was not before). A hard bounce that is not recorded in
    /// the list — one naming a mail with a private recipient, or naming a mail no longer in the log (see
    /// [`MailFeedback::record`]) — answers as a first hard bounce of an address would: `true` only when one hard bounce
    /// suppresses.
    pub suppressed: bool,
}

/// Records what a mail provider reported (bounces, complaints) into the tenant's bounce and suppression list.
///
/// Safe to call again with the same report: a resent complaint suppresses nothing more, and a resent hard bounce
/// within 24 hours does not count towards suppression again; each call recorded in the list still adds to the
/// address's report counts.
#[autoxide_kernel::async_trait]
pub trait MailFeedback: Send + Sync {
    /// Records `feedback` for `tenant`. Errors with `validation_failed` (field `email`) when the address is
    /// malformed, with `validation_failed` (field `message_id`) when [`Feedback::message_id`] is not a `Message-ID`,
    /// and with `mail.message_not_found` when it names another tenant or is not of the form this server writes: nothing
    /// is recorded then. When it names `tenant` but no mail of `tenant` to `email` sent under it is in the log
    /// (deleted after its retention, sent to another address, or not marked sent yet): a complaint is recorded in the
    /// bounce list by address, changing no mail's status; a hard bounce is ignored (it may be about a mail whose
    /// recipient must not show), and the outcome is the one of a first hard bounce of an address. A hard bounce naming
    /// a mail with a private recipient ([`Mail::private_recipient`](Mail::private_recipient)) is counted
    /// on a hidden block instead of the list, with the same outcome; a complaint about one enters the list.
    async fn record(
        &self,
        tenant: &TenantContext,
        feedback: Feedback,
    ) -> Result<FeedbackOutcome, Error>;

    /// Records `feedback` in the tenant that sent the mail named by [`Feedback::message_id`] (required): for a
    /// connector of the server's own SMTP provider, shared by every tenant, which cannot tell the tenant. `Ok(None)`
    /// when the `Message-ID` names no mail of this server to `email` (unknown form, unknown or unavailable tenant,
    /// a mail to another address, a mail no longer in the log): nothing is recorded in any tenant. Errors with
    /// `validation_failed` (fields `email`, `message_id`) when the address is malformed or the `Message-ID` is missing.
    ///
    /// Only for the server's own SMTP provider: it trusts the caller to have checked the report came from that
    /// provider. A connector of a provider that belongs to one tenant (its webhook secret held by that tenant) calls
    /// [`record`](MailFeedback::record) with that tenant instead, so the tenant cannot report on another's mail.
    async fn record_for_message(
        &self,
        feedback: Feedback,
    ) -> Result<Option<FeedbackOutcome>, Error>;
}

/// Checks a mail exactly as `Mailer::send` would before queuing it, without queuing anything: addresses, extra
/// headers, the limits on recipients and attachments (`AUTOXIDE_MAIL_MAX_*`), and that every attachment exists and
/// [`Mail::on_behalf_of`] may view it, within the total size limit. An image is attached without its metadata, which may tell
/// where it was taken; one it cannot be removed from is refused, naming its `attachments[i]`. A module that queues a mail for later (a
/// background job sends it) uses it to report these errors when the request comes in. Get it in `start` with
/// `context.require::<dyn MailCheck>()`, registering your module after `mail`.
///
/// File storage that cannot be read right now is no reason to refuse: the size limit then counts the files as uploaded, and
/// the mail is sent, or fails, once they can be read.
///
/// Passing the check does not reserve anything: the mail is checked again when sent (rights revoked or files deleted
/// meanwhile fail it), and a file not yet cleared by the virus scan is only refused when sent.
#[autoxide_kernel::async_trait]
pub trait MailCheck: Send + Sync {
    /// The same errors as `Mailer::send` for `mail` of `tenant` (`validation_failed` with every field problem,
    /// `mail.attachment_not_found`, `mail.attachment_location_not_removable`…); `Ok` when `send` would queue it.
    async fn check(&self, tenant: &TenantContext, mail: &Mail) -> Result<(), Error>;
}
