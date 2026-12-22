//! The errors of the spam protection: only what a real person can act on. Everything else is a
//! [`Verdict`](super::Verdict), never shown to the sender.

use crate::error::Error;

pub(super) fn token_missing() -> Error {
    Error::bad_request(
        "antispam.token_missing",
        "This form needs a form token. Get one from `GET /api/v1/antispam/token?scope=…` when you \
         show the form, and send it with the form.",
    )
}

pub(super) fn token_invalid() -> Error {
    Error::bad_request(
        "antispam.token_invalid",
        "The form token is not valid for this form. Reload the form to get a new one.",
    )
}

pub(super) fn token_expired() -> Error {
    Error::bad_request(
        "antispam.token_expired",
        "The form token has expired. Reload the form and send it again.",
    )
}

pub(super) fn challenge_required() -> Error {
    Error::bad_request(
        "antispam.challenge_required",
        "This form needs the solution of its challenge. Reload the form.",
    )
}

pub(super) fn challenge_failed() -> Error {
    Error::bad_request(
        "antispam.challenge_failed",
        "The challenge solution is wrong or expired. Reload the form and try again.",
    )
}

pub(super) fn verifier_unavailable() -> Error {
    Error::unavailable(
        "antispam.verifier_unavailable",
        "The anti-spam check cannot run right now. Try again in a few minutes.",
    )
}

pub(super) fn rate_limited(seconds: u64) -> Error {
    Error::too_many_requests(
        "antispam.rate_limited",
        "Too many submissions. Wait {seconds} seconds, then try again.",
    )
    .with_param("seconds", seconds)
    .with_retry_after(seconds)
}
