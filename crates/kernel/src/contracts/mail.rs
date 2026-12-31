//! Sending mail: a shared trait so any module can send mail without depending on how it is sent.
//!
//! One module (`mail`) publishes `dyn Mailer`; a module that sends mail takes it in `start` with
//! `context.require::<dyn Mailer>()` (registered AFTER module `mail`). Both ways to send only put the mail into the
//! queue and return at once; sending runs in the background, and temporary errors are retried:
//!
//! - [`Mailer::send_in`]: in the module's own write transaction. The mail exists exactly when the change it is about
//!   is committed. Use it for mail that follows from a write.
//! - [`Mailer::send`]: on its own, outside any transaction.
//!
//! A mail can wait in the queue for hours (sending limits, a mail server that is down). [`Mail::recheck`] makes the mail
//! module ask the sending module, right before it is sent, whether it is still wanted ([`MailRecheck`]).
//!
//! When the receiving server flatly rejects the RECIPIENT ADDRESS ITSELF (SMTP 5xx with extended code `5.1.x` /
//! `5.2.x`: no mailbox…) the mail is not retried and the event [`DELIVERY_FAILED`] is emitted. Any other permanent
//! error is a sender-side error: it is retried and then goes to the dead-letter queue.

use uuid::Uuid;

use crate::access::{Principal, PrincipalSnapshot};
use crate::db::TenantTx;
use crate::error::{Error, FieldError};
use crate::i18n::{Language, Translations};
use crate::tenancy::TenantContext;

/// Event emitted when the receiving server flatly rejects a mail for one recipient. Payload:
///
/// - `message_id`: the row of the mail log (`GET /api/v1/mail/messages/{id}`, masked recipient);
/// - `user_id`: the account the mail went to ([`Mail::to_user`]), or `null`;
/// - `dedupe_key`: the sender's own key ([`Mail::dedupe_key`]), or `null`;
/// - `code`, `enhanced`: the SMTP code and the enhanced status (or `null`);
/// - `hard`: `true` only when the address itself does not work (enhanced status 5.1.1, 5.1.2, 5.1.3, 5.1.6 or 5.1.10):
///   stop mailing it only then, otherwise mark that one mail failed;
/// - `copy`: `to`, `cc` or `bcc`, which recipient of the mail it was.
///
/// The address is never in the payload (events are kept and sent to webhooks after a person's data is deleted). A module
/// that must know which of its recipients bounced gives each mail a `dedupe_key` it can look up, such as the ID of its
/// own row for that send, never the address, and finds the recipient from the key it gets back. A mail with a private
/// recipient emits no event.
pub const DELIVERY_FAILED: &str = "mail.delivery_failed";

// Header bên gửi được đặt thêm (so không phân biệt hoa thường); header khác do bộ gửi tự đặt.
pub(crate) const ALLOWED_HEADERS: [&str; 4] =
    ["List-Unsubscribe", "List-Unsubscribe-Post", "List-Id", "Auto-Submitted"];

/// A mail to send. Built with [`Mail::new`] followed by the setters for each field.
///
/// Every recipient (`to`, `cc`, `bcc`) is checked, counted against the sending limits and matched against the
/// suppression list. `bcc` addresses are never written into the sent message's headers. Attachments are files of the
/// `files` module, named by id and read with the rights of [`on_behalf_of`](Self::on_behalf_of), when the mail is
/// queued and again when it is sent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Mail {
    /// Recipient address (`ada@example.com` or `Ada <ada@example.com>`).
    pub to: String,
    /// Copy recipients, shown to every recipient.
    pub cc: Vec<String>,
    /// Blind copy recipients: they receive the mail, but no recipient sees their addresses.
    pub bcc: Vec<String>,
    pub subject: String,
    /// Plain-text body (always present: every mail app can read it).
    pub text: String,
    /// HTML body, if any.
    pub html: Option<String>,
    /// Replies go to this address (e.g. the form submitter) instead of the sending address.
    pub reply_to: Option<String>,
    /// Extra headers (name, value): only `List-Unsubscribe`, `List-Unsubscribe-Post`, `List-Id` and `Auto-Submitted`;
    /// the sender sets the others itself. `List-Unsubscribe…` goes to the `to` recipient only, not to copies.
    pub headers: Vec<(String, String)>,
    /// Dedupe key: a later mail of the tenant with the same key as one already queued is dropped (e.g. the ID of the
    /// module's row for this send, so a rerun does not send twice). The key is taken while the mail waits, and after it was
    /// sent. A mail that ends without being sent at its first try (`failed`, `bounced` or `skipped` in the mail log) gives it
    /// back, so the same mail can be sent again once the cause is put right. One that was tried before keeps it: an earlier
    /// try may have reached the recipient although the answer was lost. Write it `<module>.<kind of mail>:<id>`: the part
    /// before the first `:` names the kind of mail in the mail log. Included in the [`DELIVERY_FAILED`] event, so it
    /// must hold no address or other personal data.
    pub dedupe_key: Option<String>,
    /// Ids of files of the `files` module to attach. Requires [`on_behalf_of`](Self::on_behalf_of).
    pub attachments: Vec<Uuid>,
    /// Whose rights the attachments are read with: a file the person may not view is an error as if it did not
    /// exist, when the mail is queued and when it is sent. When sent, the snapshot is checked again
    /// (`PrincipalSnapshot::recheck`): rights revoked meanwhile fail the mail, and so does an account deleted or locked
    /// meanwhile (failure `actor_revoked`), or an API key or OAuth grant revoked meanwhile (`credential_revoked`).
    pub on_behalf_of: Option<PrincipalSnapshot>,
    /// Which sending budget of the tenant the mail uses. Set by module code only ([`account`](Self::account)); an
    /// endpoint that sends mail for a caller never copies it from the request.
    pub priority: MailPriority,
    /// The user account the mail goes to, when the sender knows it: the account's own address, or one it entered and
    /// is verifying (e.g. a password-reset or verification mail). The mail log entry and bounce record of the `to`
    /// recipient are linked to the account, exported with its personal data and deleted when the account is deleted
    /// ([`USER_DELETED`](crate::privacy::USER_DELETED)); `cc` / `bcc` copies never are. Set with the `to_user` method;
    /// without it the mail is linked to no account, as before.
    pub to_user: Option<Uuid>,
    /// Ask the module that sends the mail, right before it is sent, whether it is still wanted; see [`MailRecheck`]. For
    /// mail a person may refuse, or that may no longer be true when it leaves the queue (a newsletter, a reminder). Set
    /// with the `recheck` method.
    pub recheck: bool,
    /// The `to` recipient must not be identifiable by the tenant's administrators, e.g. a mail to a raw address of a
    /// person without an account about a request on their personal data. This hides it in the mail module only: the
    /// module that sends it hides its own records. The mail has no row in the mail log (its
    /// API, the tenant data export, the personal data export), records no use of the mail connection, emits no
    /// `mail.delivery_failed`; a
    /// hard bounce reported with the mail (at sending, or with its `Message-ID`) does not enter the bounce list (it
    /// counts toward a hidden block of later private mail to that address only, with the bounce list's rule), while a
    /// spam complaint does, like any complaint. With [`to_user`](Self::to_user) too, the mail is left out of that user's
    /// personal data export (its hidden record is still deleted with the account). It goes
    /// through the server's shared SMTP server when one is configured, even if the tenant set its own, and then does
    /// not count toward the tenant's sending limit. Recipient, subject and bodies are kept apart from the job queue and
    /// deleted once the mail is sent or given up on. Such a mail takes no `cc` / `bcc` (`validation_failed`). Set with
    /// the `private_recipient` method.
    pub private_recipient: bool,
}

/// Which sending budget of the tenant a mail uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum MailPriority {
    /// Ordinary mail (notifications, newsletters, mail an API caller asked for).
    #[default]
    Normal,
    /// Mail a person needs to get into their account (verification, password reset, sign-in link): a
    /// budget of its own, so a burst of ordinary mail does not delay it past the expiry of the link it carries.
    Account,
}

impl Mail {
    /// A plain-text mail to `to`, without HTML, reply address, extra headers or dedupe key.
    pub fn new(to: impl Into<String>, subject: impl Into<String>, text: impl Into<String>) -> Self {
        Mail {
            to: to.into(),
            subject: subject.into(),
            text: text.into(),
            html: None,
            reply_to: None,
            headers: Vec::new(),
            dedupe_key: None,
            cc: Vec::new(),
            bcc: Vec::new(),
            attachments: Vec::new(),
            on_behalf_of: None,
            priority: MailPriority::Normal,
            to_user: None,
            recheck: false,
            private_recipient: false,
        }
    }

    /// Asks the sending module's [`MailRecheck`] right before the mail is sent (the field `recheck`).
    pub fn recheck(mut self) -> Self {
        self.recheck = true;
        self
    }

    /// The module whose [`MailRecheck`] is asked about this mail: the part of the dedupe key before its first `.`.
    /// `Ok(None)` without [`recheck`](Self::recheck). `Err` (`internal_error`, a programming mistake) for a mail with
    /// `recheck` that has no key of the form `<module>.<kind>:<id>`, or that is an account mail.
    pub fn recheck_module(&self) -> Result<Option<&str>, Error> {
        if !self.recheck {
            return Ok(None);
        }
        if self.priority == MailPriority::Account {
            return Err(Error::internal(
                "an account mail is always sent: do not ask for a recheck (`Mail::recheck`) on it",
            ));
        }
        let kind = self.dedupe_key.as_deref().and_then(|key| key.split_once(':'));
        match kind.and_then(|(kind, _)| kind.split_once('.')) {
            Some((module, name)) if !module.is_empty() && !name.is_empty() => Ok(Some(module)),
            _ => Err(Error::internal(
                "a mail with `Mail::recheck` needs a dedupe key `<module>.<kind>:<id>` naming the module to ask",
            )),
        }
    }

    /// Hides the `to` recipient from the mail log (the field `private_recipient`).
    pub fn private_recipient(mut self) -> Self {
        self.private_recipient = true;
        self
    }

    /// Says that the `to` address belongs to user account `user_id` (the field `to_user`).
    pub fn to_user(mut self, user_id: Uuid) -> Self {
        self.to_user = Some(user_id);
        self
    }

    /// Marks the mail as an account mail ([`MailPriority::Account`]).
    pub fn account(mut self) -> Self {
        self.priority = MailPriority::Account;
        self
    }

    /// Adds a copy recipient.
    pub fn cc(mut self, address: impl Into<String>) -> Self {
        self.cc.push(address.into());
        self
    }

    /// Adds a blind copy recipient.
    pub fn bcc(mut self, address: impl Into<String>) -> Self {
        self.bcc.push(address.into());
        self
    }

    /// Attaches file `file` of the `files` module; set [`on_behalf_of`](Self::on_behalf_of) too.
    pub fn attach(mut self, file: Uuid) -> Self {
        self.attachments.push(file);
        self
    }

    /// Reads the attachments with the rights of `principal` (the caller who asked for the mail).
    pub fn on_behalf_of(mut self, principal: &Principal) -> Self {
        self.on_behalf_of = Some(principal.snapshot());
        self
    }

    /// Every recipient: `to`, then `cc`, then `bcc`.
    pub fn recipients(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.to.as_str())
            .chain(self.cc.iter().map(String::as_str))
            .chain(self.bcc.iter().map(String::as_str))
    }

    /// Sets the HTML body.
    pub fn html(mut self, html: impl Into<String>) -> Self {
        self.html = Some(html.into());
        self
    }

    /// Sets the address replies go to.
    pub fn reply_to(mut self, reply_to: impl Into<String>) -> Self {
        self.reply_to = Some(reply_to.into());
        self
    }

    /// Adds one extra header; any other name than those of the field [`headers`](Self::headers) is refused when the
    /// mail is sent.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Sets the key that keeps the same mail from being queued twice.
    pub fn dedupe_key(mut self, dedupe_key: impl Into<String>) -> Self {
        self.dedupe_key = Some(dedupe_key.into());
        self
    }

    /// Errors of extra headers: a name that is not allowed, a value containing a line break
    /// (header injection) or longer than 998 characters (the RFC 5322 single-line limit).
    #[autoxide_macros::unstable_pub]
    pub fn header_problems(&self) -> Vec<FieldError> {
        let mut problems = Vec::new();
        for (index, (name, value)) in self.headers.iter().enumerate() {
            if !ALLOWED_HEADERS.iter().any(|allowed| allowed.eq_ignore_ascii_case(name)) {
                problems.push(
                    FieldError::new(
                        format!("headers[{index}].name"),
                        "not_allowed",
                        "must be one of {allowed}",
                    )
                    .with_param("allowed", ALLOWED_HEADERS.join(", ")),
                );
            }
            if value.chars().any(|c| c == '\r' || c == '\n' || c == '\0') || value.len() > 998 {
                problems.push(FieldError::new(
                    format!("headers[{index}].value"),
                    "invalid",
                    "must be one line of at most 998 characters",
                ));
            }
        }
        problems
    }
}

/// Says whether a mail of the module, already queued, is still wanted. The mail module asks right before it sends each mail
/// queued with [`Mail::recheck`], whatever kept it waiting (sending limits, retries). "No" drops the mail for good: status
/// `withdrawn` in the mail log, no event.
///
/// So nothing has to be withdrawn: the module commits its own change (the person unsubscribed, the order was cancelled) and
/// from then on the answer is "no". A mail being handed to the mail server at that very moment still goes; if that attempt
/// fails, the next one asks again.
///
/// - A module contributes one, `context.contribute::<dyn MailRecheck>(…)` in `start`, and is only asked about mail whose
///   [`Mail::dedupe_key`] starts with its own name (`<module>.<kind>:<id>`).
/// - Read with `read_latest()`: a lagging copy may miss the refusal. Write nothing: the question may be asked more than
///   once per mail, and once for each recipient (`cc`, `bcc`).
/// - A record that is gone (deleted) means `Ok(false)`. After an
///   error, or no answer within 10 seconds, the attempt is retried like one the mail server refused for now. While the
///   module is turned off its mail is held, without using up attempts, for at most 30 days.
/// - Mail without `recheck` is never asked about, and an account mail ([`MailPriority::Account`]) cannot have it.
///
/// ```
/// use autoxide_kernel::error::Error;
/// use autoxide_kernel::mail::{Mail, MailRecheck};
/// use autoxide_kernel::tenancy::TenantContext;
///
/// struct Newsletter;
///
/// # async fn subscribed(_: &TenantContext, _: &str) -> Result<bool, Error> { Ok(true) }
/// #[autoxide_kernel::async_trait]
/// impl MailRecheck for Newsletter {
///     async fn still_wanted(&self, tenant: &TenantContext, dedupe_key: &str) -> Result<bool, Error> {
///         let Some(delivery) = dedupe_key.strip_prefix("news.issue:") else { return Ok(false) };
///         // The row of this delivery in `tenant.db().read_latest()`, its subscriber still subscribed.
///         subscribed(tenant, delivery).await
///     }
/// }
///
/// let mail = Mail::new("ada@example.com", "News", "…").dedupe_key("news.issue:0199").recheck();
/// assert_eq!(mail.recheck_module().unwrap(), Some("news"));
/// ```
#[async_trait::async_trait]
pub trait MailRecheck: Send + Sync {
    /// Whether the mail of `tenant` queued with `dedupe_key` is still to be sent.
    async fn still_wanted(&self, tenant: &TenantContext, dedupe_key: &str) -> Result<bool, Error>;
}

/// How fast the ordinary mail of a tenant leaves the queue at most ([`Mailer::rate`]). `None`: no limit; `Some(0)`: every
/// mail is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct MailRate {
    /// Mails per minute.
    pub per_minute: Option<u32>,
    /// Mails per hour.
    pub per_hour: Option<u32>,
}

impl MailRate {
    /// At most `per_minute` mails a minute and `per_hour` an hour.
    pub const fn new(per_minute: Option<u32>, per_hour: Option<u32>) -> Self {
        MailRate { per_minute, per_hour }
    }
}

/// The program's mail sender: `context.require::<dyn Mailer>()` in `start`.
#[async_trait::async_trait]
pub trait Mailer: Send + Sync {
    /// Queues `mail` of tenant `tenant` for sending (the mail server is chosen by the tenant's configuration).
    /// Errors when a recipient address is malformed (`validation_failed`, field `to`, `cc[i]` or `bcc[i]`), when an
    /// attachment cannot be read by [`Mail::on_behalf_of`], or when the queue cannot be written. A sender that cannot
    /// deliver copies or attachments must refuse such a mail, never drop them silently.
    ///
    /// Opens a write transaction of its own: never call it while holding one (SQLite has a single writer, so it would
    /// wait for itself). Mail that follows from a write goes through [`send_in`](Self::send_in).
    async fn send(&self, tenant: &TenantContext, mail: Mail) -> Result<(), Error>;

    /// Like [`send`](Self::send), as part of `transaction`, a write transaction of `tenant`: the mail is queued once the
    /// transaction commits, and never when it rolls back.
    ///
    /// Malformed addresses, headers and too many recipients or attachments are errors here, as in `send`. What needs
    /// more than the mail itself is checked after the commit, in the background: attachments that do not
    /// exist, that the sender may not view or that are over the size limit then put the mail in the dead-letter queue (file
    /// storage that cannot be read right now does not), and mail to an account ([`Mail::to_user`]) deleted meanwhile is
    /// dropped. A mail with a private recipient
    /// ([`Mail::private_recipient`]) and a transaction of another tenant are refused as programming mistakes
    /// (`internal_error`); the content of a private mail may not wait in the job queue, so use `send` for it.
    ///
    /// ```
    /// use autoxide_kernel::error::Error;
    /// use autoxide_kernel::mail::{Mail, Mailer};
    /// use autoxide_kernel::tenancy::TenantContext;
    ///
    /// async fn subscribe(mailer: &dyn Mailer, tenant: &TenantContext, email: &str) -> Result<(), Error> {
    ///     let transaction = tenant.db().begin_write().await?;
    ///     // …insert the subscriber with `transaction`…
    ///     let mail = Mail::new(email, "Confirm your address", "Open the link to confirm.");
    ///     mailer.send_in(&transaction, tenant, mail).await?;
    ///     transaction.commit().await
    /// }
    /// ```
    async fn send_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        mail: Mail,
    ) -> Result<(), Error>;

    /// The sending limits in force for the ordinary mail of `tenant` right now: a module that sends to many people hands
    /// over about as much as leaves the queue, instead of filling it for hours. The result only: not whether a limit, the
    /// tenant's settings or the server set it. Every module of the tenant shares these limits, and they can change at any
    /// time, so read them again for each batch. Mail beyond them waits; nothing is lost. A sender without limits keeps this
    /// default answer, no limit.
    async fn rate(&self, _tenant: &TenantContext) -> Result<MailRate, Error> {
        Ok(MailRate::default())
    }
}

/// Mail template: the English subject and body live in code (with `{name}` placeholders), the
/// translations live in the crate's `locales/<language>.json` under the keys `<key>.subject` and
/// `<key>.text` (`cargo xtask check` verifies they are complete).
///
/// ```
/// use autoxide_kernel::mail::MailTemplate;
///
/// const WELCOME: MailTemplate = MailTemplate::new(
///     "notes.mail.welcome",
///     "Welcome, {name}",
///     "Hello {name}, your notebook is ready.",
/// );
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailTemplate {
    key: &'static str,
    subject: &'static str,
    text: &'static str,
}

/// Subject and body of a [`MailTemplate`] after filling in, in one language.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Rendered {
    pub subject: String,
    pub text: String,
}

impl MailTemplate {
    /// The template with key `key` (`<module>.mail.<name>`) and its English subject and body.
    pub const fn new(key: &'static str, subject: &'static str, text: &'static str) -> Self {
        MailTemplate { key, subject, text }
    }

    /// The key, `<module>.mail.<name>`.
    pub fn key(&self) -> &'static str {
        self.key
    }

    /// Fills `params` into the template using `language`. Any part without a translation (or whose translation
    /// uses a placeholder with no value) falls back to English.
    pub fn render(
        &self,
        translations: &Translations,
        language: Language,
        params: &[(&str, &str)],
    ) -> Rendered {
        let pick = |part: &str, english: &str| {
            let key = format!("{}.{part}", self.key);
            translations
                .text(&key, language)
                .and_then(|template| crate::i18n::fill_all(template, params))
                .or_else(|| crate::i18n::fill_all(english, params))
                .unwrap_or_else(|| english.to_owned())
        };
        Rendered { subject: pick("subject", self.subject), text: pick("text", self.text) }
    }

    /// Builds a [`Mail`] addressed to `to`, filled in like [`render`](Self::render).
    pub fn mail(
        &self,
        to: &str,
        translations: &Translations,
        language: Language,
        params: &[(&str, &str)],
    ) -> Mail {
        let rendered = self.render(translations, language, params);
        Mail::new(to, rendered.subject, rendered.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_rieng_chi_trong_danh_sach_va_mot_dong() {
        let mut mail = Mail { to: "a@example.com".to_owned(), ..Mail::default() };
        mail.headers = vec![
            ("list-unsubscribe".to_owned(), "<https://x/u>".to_owned()),
            ("Bcc".to_owned(), "eve@example.com".to_owned()),
            ("List-Id".to_owned(), "News\r\nBcc: eve@example.com".to_owned()),
        ];
        let problems: Vec<String> = mail.header_problems().into_iter().map(|p| p.field).collect();
        assert_eq!(problems, ["headers[1].name", "headers[2].value"]);
    }

    #[test]
    fn nguoi_nhan_theo_thu_tu_to_cc_bcc() {
        let file = Uuid::now_v7();
        let mail = Mail::new("a@example.com", "s", "t")
            .cc("b@example.com")
            .bcc("c@example.com")
            .attach(file);
        let all: Vec<&str> = mail.recipients().collect();
        assert_eq!(all, ["a@example.com", "b@example.com", "c@example.com"]);
        assert_eq!(mail.attachments, [file]);
        assert!(mail.on_behalf_of.is_none());
        assert_eq!(mail.clone().to_user(Uuid::from_u128(7)).to_user, Some(Uuid::from_u128(7)));
        let caller = Principal::new(Uuid::from_u128(1), Vec::<String>::new());
        assert_eq!(
            mail.on_behalf_of(&caller).on_behalf_of.map(|s| s.user_id()),
            Some(Uuid::from_u128(1))
        );
    }

    #[test]
    fn hoi_lai_chi_module_neu_trong_khoa() {
        let mail = |key: &str| Mail::new("a@example.com", "s", "t").dedupe_key(key);
        assert_eq!(mail("news.issue:1").recheck_module().unwrap(), None);
        assert_eq!(mail("news.issue:1").recheck().recheck_module().unwrap(), Some("news"));
        // Khoá thiếu module, thiếu loại hay thiếu mã: không biết hỏi ai.
        for wrong in ["", "news", "news:1", "news.issue", ".issue:1", "news.:1", "1:news.issue"] {
            assert!(mail(wrong).recheck().recheck_module().is_err(), "{wrong}");
        }
        assert!(Mail::new("a@example.com", "s", "t").recheck().recheck_module().is_err());
        // Thư tài khoản (đặt lại mật khẩu, xác minh) luôn đi.
        assert!(mail("auth.reset:1").account().recheck().recheck_module().is_err());
    }

    const RESET: MailTemplate = MailTemplate::new(
        "auth.mail.reset",
        "Reset your password",
        "Open {link} within {minutes} minutes.",
    );

    fn translations() -> Translations {
        Translations::new(vec![(
            "auth",
            vec![(
                "vi",
                r#"{"auth.mail.reset.subject": "Đặt lại mật khẩu",
                    "auth.mail.reset.text": "Mở {link} trong {minutes} phút."}"#,
            )],
        )])
        .unwrap()
    }

    #[test]
    fn dien_mau_theo_ngon_ngu() {
        let params = [("link", "https://x/reset?t=1"), ("minutes", "30")];

        let vi = RESET.render(&translations(), Language::Vi, &params);
        let en = RESET.render(&translations(), Language::En, &params);

        assert_eq!(vi.subject, "Đặt lại mật khẩu");
        assert_eq!(vi.text, "Mở https://x/reset?t=1 trong 30 phút.");
        assert_eq!(en.subject, "Reset your password");
        assert_eq!(en.text, "Open https://x/reset?t=1 within 30 minutes.");
        let mail = RESET.mail("ada@example.com", &translations(), Language::Vi, &params);
        assert_eq!(mail.to, "ada@example.com");
    }

    #[test]
    fn thieu_ban_dich_hay_thieu_gia_tri_thi_dung_tieng_anh() {
        let empty = Translations::new(Vec::new()).unwrap();
        let only_link = [("link", "L")];

        assert_eq!(
            RESET.render(&empty, Language::Vi, &[("link", "L"), ("minutes", "5")]).subject,
            "Reset your password"
        );
        // Thiếu giá trị `minutes`: bản dịch không dùng được, bản tiếng Anh cũng thiếu —
        // trả nguyên mẫu tiếng Anh thay vì bịa.
        assert_eq!(
            RESET.render(&translations(), Language::Vi, &only_link).text,
            "Open {link} within {minutes} minutes."
        );
    }
}
