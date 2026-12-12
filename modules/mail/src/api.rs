//! Contract of the `mail` module for other modules.
//!
//! Sending mail goes through the shared trait `autoxide_kernel::unstable::mail::Mailer`. This module adds
//! [`MailFeedback`]: how a provider connector (a module in your own repository that receives a mail provider's
//! bounce and complaint webhooks and checks their signature) tells the core what happened to a mail, in a shape
//! that names no provider. Get it in `start` with `context.require::<dyn MailFeedback>()`, registering your
//! module after `mail`. [`MailCheck`] checks a mail against the sending rules without queuing it.

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::mail::Mail;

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
}

impl Feedback {
    /// A report of `kind` for `email`, without a status code.
    pub fn new(email: impl Into<String>, kind: FeedbackKind) -> Self {
        Feedback { email: email.into(), kind, code: None }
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
    /// Whether this report made the address suppressed (it was not before).
    pub suppressed: bool,
}

/// Records what a mail provider reported (bounces, complaints) into the tenant's bounce and suppression list.
///
/// Safe to call again with the same report: a resent complaint changes nothing more, and a resent hard bounce
/// within 24 hours does not count towards suppression again.
#[autoxide_kernel::async_trait]
pub trait MailFeedback: Send + Sync {
    /// Records `feedback` for `tenant`. Errors with `validation_failed` (field `email`) when the address is
    /// malformed.
    async fn record(
        &self,
        tenant: &TenantContext,
        feedback: Feedback,
    ) -> Result<FeedbackOutcome, Error>;
}

/// Checks a mail exactly as `Mailer::send` would before queuing it, without queuing anything: addresses, extra
/// headers, the limits on recipients and attachments (`AUTOXIDE_MAIL_MAX_*`), and that every attachment exists and
/// [`Mail::on_behalf_of`] may view it, within the total size limit. A module that queues a mail for later (a
/// background job sends it) uses it to report these errors when the request comes in. Get it in `start` with
/// `context.require::<dyn MailCheck>()`, registering your module after `mail`.
///
/// Passing the check does not reserve anything: the mail is checked again when sent (rights revoked or files deleted
/// meanwhile fail it), and a file not yet cleared by the virus scan is only refused when sent.
#[autoxide_kernel::async_trait]
pub trait MailCheck: Send + Sync {
    /// The same errors as `Mailer::send` for `mail` of `tenant` (`validation_failed` with every field problem,
    /// `mail.attachment_not_found`…); `Ok` when `send` would queue it.
    async fn check(&self, tenant: &TenantContext, mail: &Mail) -> Result<(), Error>;
}
