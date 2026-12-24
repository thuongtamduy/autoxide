//! Which version of a record an agent's command is about: the `If-Match` it sends is part of what the person approves.

use axum::http::{HeaderMap, HeaderValue, header};

use crate::error::{Error, ErrorKind};
use crate::version::{IfMatch, etag};

/// The `If-Match` an approval is bound to.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Version {
    /// What enters the command's hash; `None`: the header was not sent.
    pub hashed: Option<String>,
    /// What the person who decides sees (`@if_match`): the record's `ETag`. Only for a command that reads the header.
    pub shown: Option<String>,
}

/// Reads the `If-Match` of an agent's command. `versioned`: the endpoint takes the header, so the agent must name one
/// version: 428 when it is missing or `*`, 412 when it can never match.
//
// Đòi phiên bản ngay lúc XIN, không chờ tới lúc chạy: bản ghi đổi trong lúc chờ duyệt (tới 24 giờ) mà lệnh không nêu phiên
// bản thì người duyệt xem một bản, lệnh ghi đè lên bản khác.
pub(super) fn of(headers: &HeaderMap, versioned: bool) -> Result<Version, Error> {
    let lines: Vec<&HeaderValue> = headers.get_all(header::IF_MATCH).iter().collect();
    // Byte không phải ASCII in được: không ETag nào có, coi như không khớp gì.
    let raw = lines.iter().map(|line| line.to_str().unwrap_or("?")).collect::<Vec<_>>().join(",");
    if !versioned {
        // Endpoint không đọc header: vẫn băm (lần gửi lại phải y hệt), nhưng không cho người duyệt thấy, kẻo họ tưởng lệnh đã
        // gắn với một phiên bản.
        return Ok(Version { hashed: (!lines.is_empty()).then_some(raw), shown: None });
    }
    match if lines.is_empty() { IfMatch::Missing } else { IfMatch::parse(Some(&raw)) } {
        IfMatch::Version(version) => {
            // Dạng chuẩn: `"1-gzip"`, `"1-masked"` và `"1"` là cùng phiên bản.
            let version = etag(version);
            Ok(Version { hashed: Some(version.clone()), shown: Some(version) })
        }
        IfMatch::Missing | IfMatch::Any => Err(Error::new(
            ErrorKind::PreconditionRequired,
            "kernel.approval_version_required",
            "A person approves this command for the version of the record they looked at: read the record, then send \
             its `ETag` in `If-Match` (not `*`).",
        )),
        IfMatch::Never => Err(crate::version::changed()),
    }
}

/// The answer to an approved command whose record changed after the agent asked: nothing was done, and the approval,
/// given for the earlier version, is spent. Carries the record as it is now when the endpoint does.
pub(super) fn outdated(refused: Option<&Error>) -> Error {
    let error = Error::new(
        ErrorKind::PreconditionFailed,
        "kernel.approval_outdated",
        "The record changed after this command was sent for approval, so nothing was done and the approval is used up. \
         Read the record again, then ask again: send the command with the new `ETag` in `If-Match`, a new \
         `Idempotency-Key` and no `Autoxide-Approval`.",
    );
    match refused.and_then(Error::current) {
        Some((record, version)) => error.with_current(record.clone(), *version),
        None => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(values: &[&'static str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(header::IF_MATCH, HeaderValue::from_static(value));
        }
        headers
    }

    #[test]
    fn endpoint_co_phien_ban_doi_dung_mot_phien_ban() {
        let bound = of(&headers(&["\"17-gzip\""]), true).unwrap();
        assert_eq!(bound.shown.as_deref(), Some("\"17\""));
        assert_eq!(bound, of(&headers(&["\"17\""]), true).unwrap());
        for refused in [headers(&[]), headers(&["*"])] {
            assert_eq!(of(&refused, true).unwrap_err().code(), "kernel.approval_version_required");
        }
        assert_eq!(of(&headers(&["W/\"17\""]), true).unwrap_err().code(), "precondition_failed");
    }

    #[test]
    fn endpoint_khong_doc_header_thi_bam_ma_khong_hien() {
        assert_eq!(of(&headers(&[]), false).unwrap(), Version::default());
        let sent = of(&headers(&["\"1\"", "\"2\""]), false).unwrap();
        assert_eq!((sent.hashed.as_deref(), sent.shown), (Some("\"1\",\"2\""), None));
    }
}
