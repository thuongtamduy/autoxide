//! Which version of a record an agent's command is about: the `If-Match` it sends, or `If-None-Match: *` when it saw no
//! record yet, is part of what the person approves.

use axum::http::{HeaderMap, HeaderName, header};
use serde_json::Value;

use crate::error::{Error, ErrorKind};
use crate::precondition::Precondition;
use crate::version::{IfMatch, etag};

/// The preconditions an endpoint documents.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Takes {
    /// `If-Match`.
    pub version: bool,
    /// `If-None-Match`: the command creates the record the first time.
    pub absence: bool,
}

/// What the agent saw before it asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Seen {
    /// The record at this version (its `ETag`).
    Version(String),
    /// No record yet.
    Nothing,
}

impl Seen {
    /// The line of the details that shows it: name and value.
    pub(super) fn field(&self) -> (&'static str, &str) {
        match self {
            Seen::Version(etag) => ("@if_match", etag),
            Seen::Nothing => ("@if_none_match", "*"),
        }
    }
}

/// The preconditions an approval is bound to.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Version {
    /// What enters the command's hash, one line per header sent.
    pub hashed: Vec<String>,
    /// What the person who decides sees ([`Seen::field`]). Only for a command that reads the header.
    pub seen: Option<Seen>,
}

/// The lines of header `name` as sent, for the hash; `None`: the header was not sent.
fn raw(headers: &HeaderMap, name: HeaderName) -> Option<String> {
    // Byte không phải ASCII in được: không ETag nào có, coi như không khớp gì.
    let lines: Vec<&str> =
        headers.get_all(&name).iter().map(|line| line.to_str().unwrap_or("?")).collect();
    (!lines.is_empty()).then(|| format!("{name}: {}", lines.join(",")))
}

/// Reads the preconditions of an agent's command. An endpoint that `takes` `If-Match` makes the agent name one version:
/// 428 when it is missing or `*`, 412 when it can never match. When it takes `If-None-Match` too, an agent that saw no
/// record sends `If-None-Match: *` instead.
//
// Đòi phiên bản ngay lúc XIN, không chờ tới lúc chạy: bản ghi đổi trong lúc chờ duyệt (tới 24 giờ) mà lệnh không nêu phiên
// bản thì người duyệt xem một bản, lệnh ghi đè lên bản khác. "Chưa có gì" cũng là một phiên bản: ai đó tạo bản ghi trong lúc
// chờ thì lệnh đã duyệt không được ghi đè lên nó.
pub(super) fn of(headers: &HeaderMap, takes: Takes) -> Result<Version, Error> {
    // Header endpoint không đọc: vẫn băm nguyên văn (lần gửi lại phải y hệt), nhưng không cho người duyệt thấy, kẻo họ tưởng
    // lệnh đã gắn với một phiên bản.
    let unread = |read: bool, name| if read { None } else { raw(headers, name) };
    let mut hashed: Vec<String> =
        [unread(takes.version, header::IF_MATCH), unread(takes.absence, header::IF_NONE_MATCH)]
            .into_iter()
            .flatten()
            .collect();
    if takes == Takes::default() {
        return Ok(Version { hashed, seen: None });
    }
    let sent = match takes {
        Takes { version: true, absence: true } => Precondition::read(headers)?,
        Takes { absence: true, .. } => Precondition::absence(headers)?,
        Takes { .. } => match IfMatch::of(headers) {
            // Kèm "chưa có bản ghi": handler sẽ từ chối (`IfMatch` ở lệnh ghi), đừng để người duyệt mất công vô ích.
            IfMatch::Version(_)
                if matches!(Precondition::absence(headers), Ok(Precondition::Absent)) =>
            {
                Precondition::Never
            }
            if_match => if_match.into(),
        },
    };
    let seen = match sent {
        // Dạng chuẩn: `"1-gzip"`, `"1-masked"` và `"1"` là cùng phiên bản.
        Precondition::Version(version) => Seen::Version(etag(version)),
        Precondition::Absent => Seen::Nothing,
        Precondition::Missing | Precondition::Any => return Err(required()),
        Precondition::Never => return Err(crate::version::changed()),
    };
    hashed.push(match &seen {
        Seen::Version(etag) => format!("if-match: {etag}"),
        Seen::Nothing => "if-none-match: *".to_owned(),
    });
    Ok(Version { hashed, seen: Some(seen) })
}

/// Checks the `version` an MCP tool is called with, when its input takes one: like an agent over REST, the caller names
/// the version of the record they read.
pub(super) fn of_tool(input_schema: &Value, arguments: &Value) -> Result<bool, Error> {
    // Quy ước của tool: phiên bản bản ghi là `version` tuỳ chọn, dạng chữ (`crate::version::expected`). Trường bắt buộc cùng tên
    // có thể là dữ liệu của lệnh (phiên bản của một văn bản…): không đòi gì thêm, chỉ nhận ra khi nó đọc được như phiên bản.
    let kinds = input_schema.pointer("/properties/version/type");
    let text = kinds.is_some_and(|kinds| {
        kinds == "string"
            || kinds.as_array().is_some_and(|kinds| kinds.iter().any(|kind| kind == "string"))
    });
    let mandatory = input_schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|names| names.iter().any(|name| name == "version"));
    let sent = arguments.get("version").and_then(Value::as_str).map(IfMatch::from_value);
    if !text || mandatory {
        return Ok(text && matches!(sent, Some(IfMatch::Version(_))));
    }
    match sent {
        Some(IfMatch::Version(_)) => Ok(true),
        None | Some(IfMatch::Missing | IfMatch::Any) => Err(required()),
        Some(IfMatch::Never) => Err(crate::version::changed()),
    }
}

fn required() -> Error {
    Error::new(
        ErrorKind::PreconditionRequired,
        "kernel.approval_version_required",
        "A person approves this command for the version of the record they looked at: read the record, then send its \
         `ETag` (its `version`, where the answer gives one) in `If-Match` (not `*`; over MCP: in the argument `version`). No \
         record yet, on an endpoint that takes `If-None-Match`: send `If-None-Match: *`.",
    )
}

/// The answer to an approved command whose record changed after the agent asked: nothing was done, and the approval,
/// given for the earlier version, is spent. Carries the record as it is now when the endpoint does.
pub(super) fn outdated(refused: Option<&Error>) -> Error {
    let error = Error::new(
        ErrorKind::PreconditionFailed,
        "kernel.approval_outdated",
        "The record changed, or was created, after this command was sent for approval, so nothing was done and the \
         approval is used up. Read the record again, then ask again: send the command with the new `ETag` in `If-Match`, a \
         new `Idempotency-Key` and no `Autoxide-Approval` (over MCP: call the tool with the new `version`).",
    );
    match refused.and_then(Error::current) {
        Some((record, version)) => error.with_current(record.clone(), *version),
        None => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const EDIT: Takes = Takes { version: true, absence: false };
    const PUT: Takes = Takes { version: true, absence: true };

    fn headers(lines: &[(HeaderName, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in lines {
            headers.append(name, HeaderValue::from_static(value));
        }
        headers
    }

    fn code(lines: &[(HeaderName, &'static str)], takes: Takes) -> String {
        of(&headers(lines), takes).unwrap_err().code().to_owned()
    }

    #[test]
    fn endpoint_co_phien_ban_doi_dung_mot_phien_ban() {
        for takes in [EDIT, PUT] {
            let bound = of(&headers(&[(header::IF_MATCH, "\"17-gzip\"")]), takes).unwrap();
            assert_eq!(bound.seen, Some(Seen::Version("\"17\"".to_owned())));
            assert_eq!(bound, of(&headers(&[(header::IF_MATCH, "\"17\"")]), takes).unwrap());
            for refused in [&[][..], &[(header::IF_MATCH, "*")]] {
                assert_eq!(code(refused, takes), "kernel.approval_version_required");
            }
            assert_eq!(code(&[(header::IF_MATCH, "W/\"17\"")], takes), "precondition_failed");
        }
    }

    #[test]
    fn chua_co_ban_ghi_chi_cho_endpoint_tao_lan_dau() {
        let absent = [(header::IF_NONE_MATCH, "*")];
        let bound = of(&headers(&absent), PUT).unwrap();
        assert_eq!(bound.hashed, ["if-none-match: *"]);
        assert_eq!(bound.seen.unwrap().field(), ("@if_none_match", "*"));
        // Endpoint chỉ sửa bản ghi có sẵn: vẫn phải nêu phiên bản, và header thừa vẫn vào băm.
        assert_eq!(code(&absent, EDIT), "kernel.approval_version_required");
        let extra = headers(&[(header::IF_NONE_MATCH, "\"9\""), (header::IF_MATCH, "\"17\"")]);
        let bound = of(&extra, EDIT).unwrap();
        assert_eq!(bound.hashed, ["if-none-match: \"9\"", "if-match: \"17\""]);
        assert_eq!(bound.seen, Some(Seen::Version("\"17\"".to_owned())));
        // Hai điều kiện trái nhau, hay `If-None-Match` không phải `*`: không có gì để duyệt.
        for takes in [EDIT, PUT] {
            let both = [(header::IF_NONE_MATCH, "*"), (header::IF_MATCH, "\"17\"")];
            assert_eq!(code(&both, takes), "precondition_failed");
        }
        assert_eq!(code(&[(header::IF_NONE_MATCH, "\"17\"")], PUT), "validation_failed");
        // Chỉ khai `If-None-Match` (tạo, không bao giờ thay): thiếu là 428.
        let create = Takes { version: false, absence: true };
        assert_eq!(of(&headers(&absent), create).unwrap().seen, Some(Seen::Nothing));
        assert_eq!(code(&[], create), "kernel.approval_version_required");
    }

    #[test]
    fn endpoint_khong_doc_header_thi_bam_ma_khong_hien() {
        let none = Takes::default();
        assert_eq!(of(&headers(&[]), none).unwrap(), Version::default());
        let sent = [(header::IF_MATCH, "\"1\""), (header::IF_MATCH, "\"2\"")];
        let sent = of(&headers(&sent), none).unwrap();
        assert_eq!((sent.hashed, sent.seen), (vec!["if-match: \"1\",\"2\"".to_owned()], None));
    }
}
