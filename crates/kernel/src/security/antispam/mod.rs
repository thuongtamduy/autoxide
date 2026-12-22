//! Spam protection for data submitted by strangers: contact requests, sign-ups, any public form of a module.
//!
//! The website gets a form token when it SHOWS the form (`GET /api/v1/antispam/token?scope=<module>:<form>`, never put
//! in cached HTML) and sends it with the form, together with the solution of the challenge that came with it, if any
//! (`AUTOXIDE_ANTISPAM_CHALLENGE=altcha`: a proof-of-work the ALTCHA widget solves). The module takes the
//! [`SpamGuard`] in `Module::start` (`context.require::<SpamGuard>()`) and calls it in **two phases**:
//!
//! 1. **Before** the write transaction, [`SpamGuard::check`]: signed form token (right form, right tenant, not expired,
//!    not sent too fast), challenge, honeypot field, limits per address block, per email and per signed-in user
//!    ([`Limits`]). Do nothing costly between this and phase two: a used token gets through phase one.
//! 2. **Inside** the write transaction, [`Checked::claim`] stores the token's nonce with the record.
//!    [`Claim::Replay`] means this token was already used (a double click, a resend): roll back and answer with the
//!    result of the first time. Of two requests with one token at the same moment, exactly one gets [`Claim::New`].
//!
//! A bot never learns the [`Verdict`]: honeypot filled or too many attempts is `Discard` (answer as if received, store
//! nothing); too fast or a duplicate is `Quarantine` (store it, hold it for review, answer as usual). Only what a real
//! person can act on is an error: a missing, wrong or expired token (`400 antispam.token_…`, reload the form) and a
//! missing or wrong challenge (`400 antispam.challenge_…`).
//!
//! A caller with a `Principal` (the website's server calling with an API key) skips honeypot, token and challenge; it
//! is limited per user (`429 antispam.rate_limited`) and uses `Idempotency-Key` instead of the nonce.
//!
//! The module's migration creates `<module>_antispam_nonces` and, for the limits, `<module>_throttle`:
//! [`helper_tables`](crate::migration::helper_tables) with `HelperTable::AntispamNonces` and `HelperTable::Throttle`.
//! The kernel deletes old rows of both by itself.
//!
//! ```
//! use std::sync::Arc;
//!
//! use autoxide_kernel::access::Principal;
//! use autoxide_kernel::antispam::{Claim, Limits, SpamGuard, Submission, Verdict};
//! use autoxide_kernel::error::Error;
//! use autoxide_kernel::http::ClientInfo;
//! use autoxide_kernel::tenancy::TenantContext;
//!
//! struct Contact {
//!     email: String,
//!     message: String,
//!     website: Option<String>, // the honeypot: hidden from people
//!     form_token: Option<String>,
//!     challenge: Option<String>,
//! }
//!
//! struct Contacts {
//!     guard: Arc<SpamGuard>,
//!     limits: Limits,
//! }
//!
//! impl Contacts {
//!     async fn receive(
//!         &self,
//!         tenant: &TenantContext,
//!         principal: Option<&Principal>,
//!         client: &ClientInfo,
//!         input: &Contact,
//!     ) -> Result<(), Error> {
//!         let submission = Submission::new("forms:contact", client)
//!             .principal(principal)
//!             .honeypot(input.website.as_deref())
//!             .form_token(input.form_token.as_deref())
//!             .challenge(input.challenge.as_deref())
//!             .email(Some(&input.email))
//!             .content(Some(&input.message));
//!         let checked = self.guard.check(tenant, &submission, &self.limits).await?;
//!         let held = match &checked.verdict {
//!             Verdict::Accept => false,
//!             Verdict::Quarantine { .. } => true,
//!             Verdict::Discard { .. } => return Ok(()), // answered as if received
//!         };
//!         let transaction = tenant.db().begin_write().await?;
//!         // … insert the message, `held` for review or not …
//!         # let _ = held;
//!         match checked.claim(&transaction, None).await? {
//!             Claim::New => transaction.commit().await,
//!             Claim::Replay { .. } => transaction.rollback().await, // already received
//!         }
//!     }
//! }
//! ```

mod altcha;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) mod config;
mod errors;
pub(crate) mod module;
mod nonce;
mod submission;
mod token;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
pub(crate) mod verifier;

use std::sync::Arc;

use jiff::SignedDuration;

use crate::db::{Access as _, Handle as _, TenantTx};
use crate::error::{Error, FieldError};
use crate::secret::SecretKey;
use crate::tenancy::{TenantContext, TenantId};
use crate::throttle::Outcome;
use crate::time::Timestamp;

use altcha::Altcha;
use config::{AntispamConfig, ChallengeKind, FailMode};
use errors::{
    challenge_failed, challenge_required, rate_limited, token_expired, token_invalid,
    token_missing, verifier_unavailable,
};
pub use nonce::Claim;
use nonce::RESULT_MAX;
pub(crate) use nonce::{create_table, drop_table, purge_all};
pub use submission::{Limits, Submission};
use verifier::{
    ChallengeOutcome, ChallengeVerifier, Classification, ContentClassifier, IssuedToken,
    NoChallenge, NoClassifier,
};

/// How long a used nonce is kept after its token was issued: the longest age the configuration allows a token
/// (`AUTOXIDE_ANTISPAM_TOKEN_MAX_AGE_MINUTES`, one day) plus an hour — not the age configured now, or raising the setting
/// later would make a used token valid again.
const NONCE_KEPT: SignedDuration = SignedDuration::from_hours(25);

/// The conclusion on a submission. Never tell the sender which one it was.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "a submission is stored, held or dropped by its verdict"]
pub enum Verdict {
    /// Accept.
    Accept,
    /// Store it, held for review; answer as for an accepted submission.
    Quarantine {
        /// Why, for the reviewer and the log (`too_fast`, `duplicate`, `challenge_unavailable`, `classifier`…).
        reasons: Vec<&'static str>,
    },
    /// Store nothing; answer as for an accepted submission.
    Discard {
        /// Why, for the log (`honeypot`, `rate_limited`).
        reason: &'static str,
    },
}

/// Result of phase one ([`SpamGuard::check`]): the verdict, and what phase two ([`claim`](Self::claim)) stores.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "read the `verdict`, then `claim` inside the write transaction"]
#[non_exhaustive]
pub struct Checked {
    /// What to do with the submission.
    pub verdict: Verdict,
    tenant: TenantId,
    // Module sở hữu bảng nonce (phần trước `:` của scope).
    module: String,
    nonce: Option<String>,
    expires_at: Timestamp,
    /// Seconds until the limit that discarded this submission lets the sender through again.
    retry_after: Option<u64>,
}

impl Checked {
    /// When a rate limit ([`Limits`]) discarded the submission: the seconds until it lets the sender through again.
    /// A module whose form already answers people who wait (an account form, unlike a comment box a bot fills) may
    /// tell them so instead of acting as if it was received.
    pub fn retry_after(&self) -> Option<u64> {
        self.retry_after
    }

    /// Phase two, INSIDE the module's write transaction, together with the record: stores the token's nonce with
    /// `result` (at most 255 characters, e.g. the id of the record), which a later [`Claim::Replay`] gives back. On
    /// [`Claim::Replay`] roll the transaction back. A signed-in caller has no nonce (it sends `Idempotency-Key`):
    /// always [`Claim::New`]. An error when `transaction` belongs to another tenant than the submission was checked for,
    /// or the verdict was [`Verdict::Discard`] (nothing is stored then).
    pub async fn claim(
        &self,
        transaction: &TenantTx,
        result: Option<&str>,
    ) -> Result<Claim, Error> {
        if matches!(self.verdict, Verdict::Discard { .. }) {
            return Err(Error::internal("a discarded submission is not stored"));
        }
        // SQLite không ép độ dài cột, Postgres thì có: kiểm ở đây để hai bên như nhau.
        if result.is_some_and(|result| result.chars().count() > RESULT_MAX) {
            return Err(Error::internal(format!(
                "the `result` stored with a form token has at most {RESULT_MAX} characters"
            )));
        }
        // Token đã kiểm bằng khoá của khách này: giữ nonce ở khách khác thì cùng token dùng lại được ở khách đúng.
        if transaction.access().tenant() != Some(self.tenant.as_uuid()) {
            return Err(Error::internal(
                "a form token is claimed in a transaction of the tenant it was checked for",
            ));
        }
        let Some(nonce) = &self.nonce else { return Ok(Claim::New) };
        let connection = &crate::db::Via::of(transaction);
        nonce::claim(connection, self.tenant, &self.module, nonce, result, self.expires_at).await
    }
}

/// The spam protection shared by every public form (`context.require::<SpamGuard>()` in `Module::start`), configured by
/// the installation (`AUTOXIDE_ANTISPAM_…`). Cheap to clone. How to use it: the top of [this module](self).
#[derive(Clone)]
pub struct SpamGuard {
    secret: SecretKey,
    config: AntispamConfig,
    challenge: Arc<dyn ChallengeVerifier>,
    classifier: Arc<dyn ContentClassifier>,
}

impl std::fmt::Debug for SpamGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpamGuard").field("config", &self.config).finish_non_exhaustive()
    }
}

impl SpamGuard {
    /// A guard of its own, outside the one the kernel publishes.
    #[autoxide_macros::unstable_pub]
    pub fn new(secret: SecretKey, config: AntispamConfig) -> Self {
        // Đề theo cấu hình.
        let challenge: Arc<dyn ChallengeVerifier> = match config.challenge {
            ChallengeKind::None => Arc::new(NoChallenge),
            ChallengeKind::Altcha { cost } => Arc::new(Altcha::new(secret.clone(), cost)),
        };
        SpamGuard { secret, config, challenge, classifier: Arc::new(NoClassifier) }
    }

    /// Replaces the challenge.
    #[autoxide_macros::unstable_pub]
    pub fn with_challenge(mut self, challenge: Arc<dyn ChallengeVerifier>) -> Self {
        self.challenge = challenge;
        self
    }

    /// Replaces the content classifier.
    ///
    /// With `AUTOXIDE_ANTISPAM_FAIL_MODE=reject` a classifier that cannot be reached answers 503, which submissions already
    /// discarded or recognized as a resend never get: while it is down, a sender can tell those apart.
    #[autoxide_macros::unstable_pub]
    pub fn with_classifier(mut self, classifier: Arc<dyn ContentClassifier>) -> Self {
        self.classifier = classifier;
        self
    }

    /// Issues a form token for `scope` of tenant `tenant` (signed with the tenant's key: used with another
    /// tenant it is like a wrong token).
    #[autoxide_macros::unstable_pub]
    pub async fn issue(&self, tenant: &TenantContext, scope: &str) -> Result<IssuedToken, Error> {
        check_scope(scope)?;
        let now = Timestamp::now().truncate(jiff::Unit::Second);
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce)
            .map_err(|error| Error::internal(format!("random number generator: {error}")))?;
        let key = self.secret.derive_for(tenant.id(), token::PURPOSE).await?;
        let binding = token::encode_nonce(&nonce);
        Ok(IssuedToken {
            token: token::sign(&key, scope, now, &nonce)?,
            expires_at: now + self.max_age(),
            submit_after: now + self.min_fill(),
            challenge: self.challenge.challenge(scope, &binding).await?,
        })
    }

    /// Phase one: evaluates `submission`, sent to `tenant`, BEFORE the write transaction (it counts the limits on a
    /// connection of its own, and may compute or call out). An error is for the sender: a bad token or challenge
    /// (400), a signed-in caller over [`Limits::user`] (429), or 503 when a check cannot run and
    /// `AUTOXIDE_ANTISPAM_FAIL_MODE=reject`. Everything else is in [`Checked::verdict`]. A `principal` without
    /// [`Limits::user`] is an error of the module.
    ///
    /// A token that was already used passes as [`Verdict::Accept`] without being counted (only [`Checked::claim`] tells
    /// it is a replay): between the two calls do nothing costly and nothing that leaves the transaction (a mail, a call
    /// to another system) — record an event or enqueue a job in the transaction instead.
    pub async fn check(
        &self,
        tenant: &TenantContext,
        submission: &Submission<'_>,
        limits: &Limits,
    ) -> Result<Checked, Error> {
        let now = Timestamp::now();
        let module = module_of(submission.scope)?;
        // Chưa kết luận, chưa có nonce: điền dần bên dưới.
        let undecided = Checked {
            verdict: Verdict::Accept,
            tenant: tenant.id(),
            module: module.to_owned(),
            nonce: None,
            expires_at: now + self.max_age(),
            retry_after: None,
        };
        let mut reasons = Vec::new();
        let mut nonce = None;
        let mut expires_at = undecided.expires_at;
        match submission.principal {
            Some(principal) => {
                // Người đã đăng nhập bỏ qua bẫy, token và đề: thiếu giới hạn này thì không còn gì chặn họ.
                let throttle = limits.user.as_ref().ok_or_else(|| {
                    Error::internal(
                        "a submission with a `principal` needs a limit per user: set `Limits::user`",
                    )
                })?;
                let key = format!("user:{}:{}", submission.scope, principal.user_id());
                if let Outcome::Limited { retry_after } = throttle.hit(tenant, &key).await? {
                    return Err(rate_limited(retry_after));
                }
            }
            None => {
                // Thứ tự: mọi thứ trả LỖI cho người gửi (token, đề) xét trước, mọi kết luận giấu sau. Đảo lại thì câu trả
                // lời lộ kết luận: bẫy xét trước token thì bot dò được trường nào là bẫy; token đã dùng nhận ra trước
                // đề thì gửi lại không kèm lời giải cho biết lần đầu được lưu hay bị bỏ.
                let raw = submission
                    .form_token
                    .filter(|token| !token.trim().is_empty())
                    .ok_or_else(token_missing)?;
                // Mọi khoá còn kiểm được: form mở ngay trước khi xoay khoá gốc vẫn gửi được.
                let keys = self.secret.verification_keys_for(tenant.id(), token::PURPOSE).await?;
                let form = keys
                    .iter()
                    .find_map(|key| token::open(key, raw))
                    .filter(|form| form.scope == submission.scope)
                    .ok_or_else(token_invalid)?;
                if form.issued_at + self.max_age() < now {
                    return Err(token_expired());
                }
                if form.issued_at + self.min_fill() > now {
                    reasons.push("too_fast");
                }
                expires_at = form.issued_at + NONCE_KEPT.max(self.max_age());
                let outcome = self
                    .challenge
                    .verify(submission.scope, &form.nonce, submission.challenge)
                    .await?;
                match outcome {
                    ChallengeOutcome::Passed => {}
                    ChallengeOutcome::Missing => return Err(challenge_required()),
                    ChallengeOutcome::Failed => return Err(challenge_failed()),
                    ChallengeOutcome::Unavailable => match self.config.fail_mode {
                        FailMode::Quarantine => reasons.push("challenge_unavailable"),
                        FailMode::Reject => return Err(verifier_unavailable()),
                    },
                }
                // Token đã dùng cho một bài đã nhận (gửi lại): pha hai sẽ trả lại kết quả cũ. Dừng
                // ở đây, không xét bẫy, không đếm giới hạn theo IP / email, không gọi bộ phân loại — nếu không,
                // một token gửi lại nhiều lần khoá được email của người khác.
                // Database chính, không bản sao đọc trễ: bản sao chưa thấy nonce vừa giữ thì lần gửi lại bị đếm.
                if nonce::exists(
                    tenant.database().fresh_connection(),
                    tenant.id(),
                    module,
                    &form.nonce,
                )
                .await?
                {
                    return Ok(Checked { nonce: Some(form.nonce), expires_at, ..undecided });
                }
                nonce = Some(form.nonce);
                if submission.honeypot.is_some_and(|value| !value.trim().is_empty()) {
                    return Ok(Checked {
                        verdict: Verdict::Discard { reason: "honeypot" },
                        ..undecided
                    });
                }
                if let (Some(throttle), Some(ip)) = (&limits.ip, submission.client.ip) {
                    let bucket =
                        crate::ip_hash::bucket(&self.secret, submission.scope, ip, now).await?;
                    // address-key: `bucket` là dấu của khối /24 hay /64 (`ip_hash::bucket`).
                    let key = format!("ip:{}:{bucket}", submission.scope);
                    if let Outcome::Limited { retry_after } = throttle.hit(tenant, &key).await? {
                        return Ok(limited(undecided, retry_after));
                    }
                }
                if let (Some(throttle), Some(email)) = (&limits.email, submission.email) {
                    let key = format!("email:{}:{}", submission.scope, email.trim().to_lowercase());
                    if let Outcome::Limited { retry_after } = throttle.hit(tenant, &key).await? {
                        return Ok(limited(undecided, retry_after));
                    }
                }
            }
        }
        if submission.duplicate {
            reasons.push("duplicate");
        }
        if let Some(content) = submission.content.filter(|content| !content.trim().is_empty()) {
            match self
                .classifier
                .classify(submission.scope, content, submission.email, submission.client)
                .await?
            {
                Classification::Ham => {}
                Classification::Spam => reasons.push("classifier"),
                Classification::Unavailable => match self.config.fail_mode {
                    FailMode::Quarantine => reasons.push("classifier_unavailable"),
                    FailMode::Reject => return Err(verifier_unavailable()),
                },
            }
        }
        let verdict =
            if reasons.is_empty() { Verdict::Accept } else { Verdict::Quarantine { reasons } };
        Ok(Checked { verdict, nonce, expires_at, ..undecided })
    }

    fn max_age(&self) -> SignedDuration {
        SignedDuration::try_from(self.config.token_max_age)
            .unwrap_or_else(|_| SignedDuration::from_hours(2))
    }

    fn min_fill(&self) -> SignedDuration {
        SignedDuration::try_from(self.config.min_fill)
            .unwrap_or_else(|_| SignedDuration::from_secs(3))
    }
}

// Bị loại vì vượt giới hạn: không giữ nonce (token vẫn dùng lại được khi hết chờ), kèm số giây chờ.
fn limited(undecided: Checked, retry_after: u64) -> Checked {
    Checked {
        verdict: Verdict::Discard { reason: "rate_limited" },
        retry_after: Some(retry_after),
        ..undecided
    }
}

/// The module a form scope belongs to: `forms` of `forms:contact`. An error of the module's code, not of the sender.
fn module_of(scope: &str) -> Result<&str, Error> {
    let module = scope.split_once(':').map(|(module, form)| (module, !form.is_empty()));
    match module {
        Some((module, true))
            if check_scope(scope).is_ok()
                && module.starts_with(|c: char| c.is_ascii_lowercase())
                && module
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') =>
        {
            Ok(module)
        }
        _ => Err(Error::internal(format!(
            "the scope of a public form is `<module>:<form>`, such as `forms:contact`; got `{scope}`"
        ))),
    }
}

/// Scope: 1–64 characters of lowercase letters, digits, `_`, `-`, `.`, `:`.
fn check_scope(scope: &str) -> Result<(), Error> {
    let valid = (1..=64).contains(&scope.len())
        && scope.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.' | ':')
        });
    if valid {
        Ok(())
    } else {
        Err(Error::validation(vec![FieldError::new(
            "scope",
            "invalid",
            "must be 1 to 64 lower-case letters, digits, `_`, `-`, `.` or `:`, such as `forms:contact`",
        )]))
    }
}
