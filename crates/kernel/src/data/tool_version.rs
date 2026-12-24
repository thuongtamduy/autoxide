//! The version of a record where there is no HTTP header to carry it: the `version` field of an answer and the `version`
//! parameter of an MCP tool, and the check of either (or of `If-Match`) against a row already read.

use crate::error::Error;
use crate::time::Timestamp;
use crate::version::{IfMatch, changed, etag};

/// The `version` field of an answer: the `ETag` of version `version` without its quotes.
pub fn text(version: Timestamp) -> String {
    etag(version).trim_matches('"').to_owned()
}

/// The version the `version` parameter of a tool names, read exactly like the `If-Match` header of REST (`None` when it
/// was left out or is `*`: no check); 412 `precondition_failed` when it can never match.
pub fn expected(version: Option<&str>) -> Result<Option<Timestamp>, Error> {
    version.map_or(Ok(None), |version| IfMatch::from_value(version).expected())
}

/// 412 `precondition_failed` when a record at version `current` is no longer at the version the caller read
/// (`expected`; `None`: no check). Read `current` in the write transaction, with the row locked: otherwise two callers
/// that read the same version both pass. To answer with the record as it is now, use
/// [`changed_with`](crate::version::changed_with).
pub fn require(current: Timestamp, expected: Option<Timestamp>) -> Result<(), Error> {
    if expected.is_some_and(|expected| expected != current) { Err(changed()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chu_doc_lai_dung_phien_ban() {
        let (one, two) =
            (Timestamp::from_unix_micros(1).unwrap(), Timestamp::from_unix_micros(2).unwrap());
        assert_eq!(text(one), "1");
        assert_eq!(expected(Some(&text(one))).unwrap(), Some(one));
        assert_eq!(expected(None).unwrap(), None);
        assert_eq!(expected(Some("*")).unwrap(), None);
        assert_eq!(expected(Some("abc")).unwrap_err().code(), "precondition_failed");
        assert!(require(one, None).is_ok() && require(one, Some(one)).is_ok());
        assert_eq!(require(one, Some(two)).unwrap_err().code(), "precondition_failed");
    }
}
