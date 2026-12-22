//! What a module hands to [`SpamGuard::check`](super::SpamGuard::check): the [`Submission`] and its [`Limits`].

use crate::access::Principal;
use crate::http::ClientInfo;
use crate::throttle::Throttle;

/// One submission of a public form, to evaluate with [`SpamGuard::check`](super::SpamGuard::check). Built with
/// [`Submission::new`] and the setters.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Submission<'a> {
    /// The form, `<module>:<form>` (e.g. `forms:contact`).
    pub scope: &'a str,
    /// The signed-in caller (the website's API key), if any.
    pub principal: Option<&'a Principal>,
    /// Where the request came from.
    pub client: &'a ClientInfo,
    /// Value of the honeypot field: people do not see it, so it should be empty.
    pub honeypot: Option<&'a str>,
    /// The form token from `GET /api/v1/antispam/token`.
    pub form_token: Option<&'a str>,
    /// The solution of the challenge that came with the form token.
    pub challenge: Option<&'a str>,
    /// Email the sender gave themselves (limit per email).
    pub email: Option<&'a str>,
    /// Text content (for a classifier).
    pub content: Option<&'a str>,
    /// Whether the module has seen this same content recently, by its own table.
    pub duplicate: bool,
}

impl<'a> Submission<'a> {
    /// A submission to the form `scope` from `client`, with nothing else filled in yet. `scope` is
    /// `<module>:<form>`, 1 to 64 lower-case letters, digits, `_`, `-`, `.` or `:`, such as `forms:contact`: the
    /// part before the first `:` is the name of the calling module and says which `<module>_antispam_nonces` table
    /// remembers used tokens. The website asks for its form token with the same scope.
    pub const fn new(scope: &'a str, client: &'a ClientInfo) -> Self {
        Submission {
            scope,
            principal: None,
            client,
            honeypot: None,
            form_token: None,
            challenge: None,
            email: None,
            content: None,
            duplicate: false,
        }
    }

    /// Sets the signed-in caller, if any (`Option<Principal>` in the handler). A signed-in caller needs no form token
    /// and no challenge, and is limited by [`Limits::user`].
    pub const fn principal(mut self, principal: Option<&'a Principal>) -> Self {
        self.principal = principal;
        self
    }

    /// Sets the value of the honeypot: a field the page hides from people. Anything in it means a bot.
    pub const fn honeypot(mut self, honeypot: Option<&'a str>) -> Self {
        self.honeypot = honeypot;
        self
    }

    /// Sets the form token.
    pub const fn form_token(mut self, form_token: Option<&'a str>) -> Self {
        self.form_token = form_token;
        self
    }

    /// Sets the solution of the challenge. Always pass what the form sent, even when no challenge is configured.
    pub const fn challenge(mut self, challenge: Option<&'a str>) -> Self {
        self.challenge = challenge;
        self
    }

    /// Sets the email the sender gave.
    pub const fn email(mut self, email: Option<&'a str>) -> Self {
        self.email = email;
        self
    }

    /// Sets the text content.
    pub const fn content(mut self, content: Option<&'a str>) -> Self {
        self.content = content;
        self
    }

    /// Sets whether the module saw the same content recently.
    pub const fn duplicate(mut self, duplicate: bool) -> Self {
        self.duplicate = duplicate;
        self
    }
}

/// Rate limits of a public form, counted in the module's table `<module>_throttle`. A limit that is not set does not
/// apply. Built with `Limits::default()` and the setters.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Limits {
    /// Per address block of a stranger (IPv4 /24, IPv6 /64, hashed). A request whose client address is unknown is not
    /// counted.
    pub ip: Option<Throttle>,
    /// Per email the sender gave themselves.
    pub email: Option<Throttle>,
    /// Per signed-in user of this form. Required when the submission carries a `principal` (`SpamGuard::check` is an
    /// error without it): a signed-in caller skips the other checks, so nothing else stops one account from flooding
    /// the form.
    pub user: Option<Throttle>,
}

impl Limits {
    /// Sets the limit per hashed IP block.
    pub fn ip(mut self, ip: Option<Throttle>) -> Self {
        self.ip = ip;
        self
    }

    /// Sets the limit per email the sender gave.
    pub fn email(mut self, email: Option<Throttle>) -> Self {
        self.email = email;
        self
    }

    /// Sets the limit per signed-in user.
    pub fn user(mut self, user: Option<Throttle>) -> Self {
        self.user = user;
        self
    }
}
