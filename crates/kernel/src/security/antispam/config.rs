//! The settings of the spam protection (`AUTOXIDE_ANTISPAM_…`) and [`AntispamConfig`], what they are read into.

use std::time::Duration as StdDuration;

use crate::config::{ConfigReader, Invalid, Setting, parse_in_range};

pub(crate) const CHALLENGE: Setting = Setting::new(
    "AUTOXIDE_ANTISPAM_CHALLENGE",
    "Proof that a person sends a public form: `none` (default; the other layers — trap field, \
     signed form token, rate limits — still apply) or `altcha` (a proof-of-work the browser \
     solves with the ALTCHA widget, self-hosted, no third-party account).",
)
.with_default("none");

pub(crate) const ALTCHA_COST: Setting = Setting::new(
    "AUTOXIDE_ANTISPAM_ALTCHA_COST",
    "With AUTOXIDE_ANTISPAM_CHALLENGE=altcha: rounds of SHA-256 per guess (10 to 100000); the \
     browser makes 32 to 64 guesses. Higher costs bots more and slow phones too: aim for under \
     a second on a mid-range phone (not measured yet; adjust after trying).",
)
.with_default("500");

pub(crate) const MIN_FILL_SECONDS: Setting = Setting::new(
    "AUTOXIDE_ANTISPAM_MIN_FILL_SECONDS",
    "A public form sent sooner than this many seconds after its form token was issued is held \
     for review (0 to 600). People take longer than bots.",
)
.with_default("3");

pub(crate) const TOKEN_MAX_AGE_MINUTES: Setting = Setting::new(
    "AUTOXIDE_ANTISPAM_TOKEN_MAX_AGE_MINUTES",
    "How long a form token stays valid, in minutes (1 to 1440). The website fetches a token \
     when it shows the form, never into cached HTML.",
)
.with_default("120");

pub(crate) const FAIL_MODE: Setting = Setting::new(
    "AUTOXIDE_ANTISPAM_FAIL_MODE",
    "What to do with a submission when a challenge provider or content classifier cannot be \
     reached: `quarantine` (accept it and hold it for review) or `reject` (answer 503).",
)
.with_default("quarantine");

/// When the challenge provider or the classifier fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FailMode {
    Quarantine,
    Reject,
}

/// Kind of anti-bot challenge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChallengeKind {
    None,
    /// ALTCHA v2, `cost` SHA-256 rounds per attempt.
    Altcha {
        cost: u32,
    },
}

/// Anti-spam configuration. Built with `AntispamConfig::default()` followed by the per-field setters.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AntispamConfig {
    pub challenge: ChallengeKind,
    pub min_fill: StdDuration,
    pub token_max_age: StdDuration,
    pub fail_mode: FailMode,
}

impl Default for AntispamConfig {
    fn default() -> Self {
        AntispamConfig {
            challenge: ChallengeKind::None,
            min_fill: StdDuration::from_secs(3),
            token_max_age: StdDuration::from_secs(120 * 60),
            fail_mode: FailMode::Quarantine,
        }
    }
}

impl AntispamConfig {
    /// Sets the challenge visitors must solve.
    pub const fn challenge(mut self, challenge: ChallengeKind) -> Self {
        self.challenge = challenge;
        self
    }

    /// Sets the shortest time between getting a form token and sending the form.
    pub const fn min_fill(mut self, min_fill: StdDuration) -> Self {
        self.min_fill = min_fill;
        self
    }

    /// Sets how long a form token stays valid.
    pub const fn token_max_age(mut self, token_max_age: StdDuration) -> Self {
        self.token_max_age = token_max_age;
        self
    }

    /// Sets what happens when a check cannot run.
    pub const fn fail_mode(mut self, fail_mode: FailMode) -> Self {
        self.fail_mode = fail_mode;
        self
    }

    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        let kind = reader.get_with(&CHALLENGE, |raw| match raw {
            "none" | "altcha" => Ok(raw.to_owned()),
            _ => Err("must be `none` or `altcha`".to_owned()),
        });
        let cost = reader.get_with(&ALTCHA_COST, |raw| parse_in_range(raw, 10u32, 100_000));
        let min_fill = reader.get_with(&MIN_FILL_SECONDS, |raw| parse_in_range(raw, 0u64, 600));
        let max_age =
            reader.get_with(&TOKEN_MAX_AGE_MINUTES, |raw| parse_in_range(raw, 1u64, 1440));
        let fail_mode = reader.get_with(&FAIL_MODE, |raw| match raw {
            "quarantine" => Ok(FailMode::Quarantine),
            "reject" => Ok(FailMode::Reject),
            _ => Err("must be `quarantine` or `reject`".to_owned()),
        });
        let (kind, cost) = (kind?, cost?);
        Ok(AntispamConfig {
            challenge: if kind == "altcha" {
                ChallengeKind::Altcha { cost }
            } else {
                ChallengeKind::None
            },
            min_fill: StdDuration::from_secs(min_fill?),
            token_max_age: StdDuration::from_secs(max_age? * 60),
            fail_mode: fail_mode?,
        })
    }
}
