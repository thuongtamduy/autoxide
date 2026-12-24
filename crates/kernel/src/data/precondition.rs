//! What the caller of a "create the first time, or replace" command saw before sending it (RFC 9110): `If-Match` with
//! the `ETag` of the record, or `If-None-Match: *` when there was no record yet, so no `ETag` to name.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, header};

use crate::error::{Error, FieldError};
use crate::time::Timestamp;
use crate::version::{IfMatch, changed};

/// The precondition of a command that creates a record the first time and replaces it afterwards (`PUT` on a fixed
/// address). A handler takes it instead of [`IfMatch`] and documents both headers, `If-Match` and `If-None-Match`; the
/// service calls [`check`](Self::check) with the record it is about to write over, inside the write transaction. A
/// command that only changes an existing record takes [`IfMatch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Precondition {
    /// Neither header was sent: no check.
    Missing,
    /// `If-Match: *`: replace the record whatever its version; do not create one.
    Any,
    /// `If-None-Match: *`: the caller saw no record; run only if there is still none.
    Absent,
    /// `If-Match` with an `ETag`: run only if the record is still at exactly this version.
    Version(Timestamp),
    /// A condition that never holds: an `If-Match` this server never issued, or both headers at once.
    Never,
}

impl Precondition {
    /// Checks the record as it is stored now: `current` is its version, `None` when there is no record. 412
    /// `precondition_failed` when it is not what the caller saw.
    ///
    /// Read `current` in the write transaction, under a lock two first writes both take
    /// (`transaction.lock_key(…)`), or turn the unique violation of the insert into [`changed`]: otherwise two callers
    /// that both saw no record both pass.
    pub fn check(self, current: Option<Timestamp>) -> Result<(), Error> {
        let holds = match self {
            Precondition::Missing => true,
            Precondition::Any => current.is_some(),
            Precondition::Absent => current.is_none(),
            Precondition::Version(version) => current == Some(version),
            Precondition::Never => false,
        };
        if holds { Ok(()) } else { Err(changed()) }
    }

    /// Reads both headers. `If-None-Match` on a write takes only `*`: 422 for anything else.
    pub(crate) fn read(headers: &HeaderMap) -> Result<Self, Error> {
        let absent = sent_absent(headers)?;
        let if_match = IfMatch::of(headers);
        Ok(match (absent, if_match) {
            (false, if_match) => if_match.into(),
            (true, IfMatch::Missing) => Precondition::Absent,
            // Vừa "phải có đúng bản này" vừa "phải chưa có": không bao giờ cùng đúng.
            (true, _) => Precondition::Never,
        })
    }

    /// Reads `If-None-Match` alone (an endpoint that documents no `If-Match`).
    pub(crate) fn absence(headers: &HeaderMap) -> Result<Self, Error> {
        Ok(if sent_absent(headers)? { Precondition::Absent } else { Precondition::Missing })
    }
}

/// Whether the request says "I saw no record": `If-None-Match: *`.
fn sent_absent(headers: &HeaderMap) -> Result<bool, Error> {
    let mut lines = headers.get_all(header::IF_NONE_MATCH).iter().peekable();
    if lines.peek().is_none() {
        return Ok(false);
    }
    if lines.all(|line| line.as_bytes().trim_ascii() == b"*") {
        return Ok(true);
    }
    Err(Error::validation(vec![FieldError::new(
        "If-None-Match",
        "invalid",
        "must be `*` on a write (there is no record yet); send the `ETag` of the record you read in `If-Match`",
    )]))
}

/// The `version` of an MCP tool, read with [`IfMatch::from_value`].
impl From<IfMatch> for Precondition {
    fn from(if_match: IfMatch) -> Self {
        match if_match {
            IfMatch::Missing => Precondition::Missing,
            IfMatch::Any => Precondition::Any,
            IfMatch::Version(version) => Precondition::Version(version),
            IfMatch::Never => Precondition::Never,
        }
    }
}

// Extractor của axum: handler khai `seen: Precondition` là nhận được hai header đã đọc.
impl<S: Send + Sync> FromRequestParts<S> for Precondition {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Error> {
        Precondition::read(&parts.headers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn read(lines: &[(header::HeaderName, &'static str)]) -> Result<Precondition, Error> {
        let mut headers = HeaderMap::new();
        for (name, value) in lines {
            headers.append(name, HeaderValue::from_static(value));
        }
        Precondition::read(&headers)
    }

    #[test]
    fn doc_hai_header() {
        let version = Timestamp::from_unix_micros(17).unwrap();
        let (if_match, none) = (header::IF_MATCH, header::IF_NONE_MATCH);
        for (lines, expected) in [
            (vec![], Precondition::Missing),
            (vec![(if_match.clone(), "*")], Precondition::Any),
            (vec![(if_match.clone(), "\"17-gzip\"")], Precondition::Version(version)),
            (vec![(if_match.clone(), "W/\"17\"")], Precondition::Never),
            (vec![(none.clone(), " * ")], Precondition::Absent),
            (vec![(none.clone(), "*"), (if_match, "\"17\"")], Precondition::Never),
        ] {
            assert_eq!(read(&lines).unwrap(), expected, "{lines:?}");
        }
        for wrong in ["\"17\"", "", "*, \"17\""] {
            assert_eq!(read(&[(none.clone(), wrong)]).unwrap_err().code(), "validation_failed");
        }
    }

    #[test]
    fn so_voi_ban_dang_luu() {
        let (one, two) =
            (Timestamp::from_unix_micros(1).unwrap(), Timestamp::from_unix_micros(2).unwrap());
        for (seen, current, holds) in [
            (Precondition::Missing, Some(one), true),
            (Precondition::Any, Some(one), true),
            (Precondition::Any, None, false),
            (Precondition::Absent, None, true),
            (Precondition::Absent, Some(one), false),
            (Precondition::Version(one), Some(one), true),
            (Precondition::Version(one), Some(two), false),
            (Precondition::Version(one), None, false),
            (Precondition::Never, None, false),
        ] {
            let checked = seen.check(current);
            assert_eq!(checked.is_ok(), holds, "{seen:?} {current:?}");
            assert!(checked.err().is_none_or(|error| error.code() == "precondition_failed"));
        }
    }
}
