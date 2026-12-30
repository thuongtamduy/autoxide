//! Extracts a handler's input.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, OptionalFromRequest, Request};
use serde::de::DeserializeOwned;

use super::{Schema, Validate};
use crate::error::{Error, ErrorKind, FieldError};
use crate::tenancy::request::after_body;

/// The JSON body of the request, read as `T` AND having passed [`Validate::check`].
///
/// When a handler takes `ValidJson(input): ValidJson<CreateNote>`, `input` is guaranteed valid; a bad
/// request gets an error before the handler runs:
///
/// - not JSON, or malformed JSON: 400 `invalid_json`;
/// - missing `content-type: application/json`: 415 `unsupported_media_type`;
/// - missing field, wrong type or format, unknown field: 422 `invalid_body`, one entry in `errors` for EVERY such
///   field (checked against the JSON Schema of `T`, the one OpenAPI publishes);
/// - an array with more items, or an object with more keys, than `T` accepts ([`Validate::MAX_ITEMS`], default
///   [`DEFAULT_MAX_ITEMS`](super::DEFAULT_MAX_ITEMS), checked on every container, nested ones too, before anything
///   else is read): 422 `too_many_items` naming it;
/// - a value that fails validation: 422 `validation_failed` with the error for each field.
///
/// The two lists come in turn: value rules run only once the body has the right shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidJson<T>(pub T);

impl<S, T> FromRequest<S> for ValidJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Validate + Schema,
{
    type Rejection = Error;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        read(request, state, false).await?.map(ValidJson).ok_or_else(|| {
            // Không xảy ra: `read` chỉ trả `None` khi cho phép thân rỗng.
            Error::new(ErrorKind::BadRequest, "bad_request", "The request body is missing.")
        })
    }
}

/// An optional JSON body: `body: Option<ValidJson<PublishRequest>>`. An empty body (or only whitespace) gives
/// `None`, with or without `content-type`; any other body is read and checked exactly like [`ValidJson`] (same
/// errors, same size limit, unknown fields refused when `T` refuses them).
//
// `OptionalFromRequest` là trait của axum cho extractor bọc trong `Option<…>`: axum gọi nó thay cho `FromRequest`.
impl<S, T> OptionalFromRequest<S> for ValidJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Validate + Schema,
{
    type Rejection = Error;

    async fn from_request(request: Request, state: &S) -> Result<Option<Self>, Self::Rejection> {
        Ok(read(request, state, true).await?.map(ValidJson))
    }
}

/// Reads and checks the body; `None` only when `allow_empty` and the body is empty or whitespace.
async fn read<S, T>(request: Request, state: &S, allow_empty: bool) -> Result<Option<T>, Error>
where
    S: Send + Sync,
    T: DeserializeOwned + Validate + Schema,
{
    // Đọc thân một lần để từ chối ký tự NUL trước khi đọc thành `T`; rồi để `Json`
    // của axum làm phần còn lại như cũ (kiểm `content-type`, lỗi cú pháp, lỗi dữ liệu).
    let (parts, body) = request.into_parts();
    let applied = parts.extensions.get::<super::body_limit::AppliedLimit>().copied();
    let bytes = axum::body::Bytes::from_request(Request::from_parts(parts.clone(), body), state)
        .await
        .map_err(|rejection| {
            if rejection.status().as_u16() == 413 {
                super::body_limit::too_large_while_reading(applied, rejection.body_text())
            } else {
                Error::new(ErrorKind::BadRequest, "bad_request", "{detail}")
                    .with_param("detail", rejection.body_text())
            }
        })?;
    // Khách có thể bị tạm khoá, đặt chỉ đọc hay xoá trong lúc chờ thân.
    Box::pin(after_body(&parts.method, &parts.extensions)).await?;
    if allow_empty && bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    if contains_nul_escape(&bytes) {
        return Err(nul_refused());
    }
    // Trần số phần tử của mọi mảng / số khoá của mọi object, đếm trên byte trước khi đọc thành `T` (xem `item_limit`). Thân rõ ràng không
    // phải JSON (header không nhắc `json`) thì để `Json` của axum trả 415 như trước. Phép thử này rộng hơn của axum
    // (axum chỉ nhận `application/json` hay `application/*+json`), nên thân nào axum chịu đọc cũng đã được quét.
    let maybe_json = parts
        .headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("json"));
    if maybe_json {
        super::item_limit::check_bytes(&bytes, T::MAX_ITEMS)?;
    }
    // `Bytes` đếm tham chiếu: giữ một bản (không chép dữ liệu) để chỉ khi serde từ chối mới đọc lại tìm đủ lỗi.
    let request = Request::from_parts(parts, axum::body::Body::from(bytes.clone()));
    let Json(value) = <Json<T> as FromRequest<S>>::from_request(request, state)
        .await
        .map_err(|rejection| from_rejection::<T>(rejection, &bytes))?;
    value.check()?;
    Ok(Some(value))
}

/// Turns axum's JSON read error into the common error, keeping its description (e.g. "missing field `name`
/// at line 1 column 2") so the client knows what to fix. A data error lists every wrong field of `body`.
fn from_rejection<T: Schema>(rejection: JsonRejection, body: &[u8]) -> Error {
    let detail = rejection.body_text();
    if matches!(rejection, JsonRejection::JsonDataError(_)) {
        return data_error::<T>(&detail, body);
    }
    let (kind, code) = match rejection {
        JsonRejection::JsonSyntaxError(_) => (ErrorKind::BadRequest, "invalid_json"),
        JsonRejection::MissingJsonContentType(_) => {
            (ErrorKind::UnsupportedMediaType, "unsupported_media_type")
        }
        // Còn lại là lỗi đọc thân request: quá lớn (413) hoặc đọc hỏng (400).
        other if other.status().as_u16() == 413 => {
            (ErrorKind::PayloadTooLarge, "payload_too_large")
        }
        _ => (ErrorKind::BadRequest, "bad_request"),
    };
    Error::new(kind, code, "{detail}").with_param("detail", detail)
}

/// `invalid_body` for a body serde refused (`raw`: its description): every field of the wrong shape in `errors`,
/// found by comparing the body with the schema of `T`, plus the field serde named if the schema missed it.
fn data_error<T: Schema>(raw: &str, body: &[u8]) -> Error {
    // Serde dừng ở lỗi đầu tiên; đối chiếu thân với schema (chỉ trên đường lỗi) để báo đủ mọi trường một lần.
    // Lỗi serde nêu mà schema không thấy (luật schema không nói hết, vd số quá lớn cho `u16`): vẫn báo — `problems`
    // gộp, sắp và cắt (tối đa `MAX_ERRORS` mục).
    let serde_field = data_error_field(raw);
    let fields = match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(value) => super::body_shape::problems::<T::__Described>(&value, serde_field),
        Err(_) => serde_field.into_iter().collect(),
    };
    // `detail` nêu vài mục đầu (câu tiếng Anh, như câu của serde trước đây), phần còn lại ở `errors`; không trường
    // nào thì giữ câu của serde.
    const DETAIL_ENTRIES: usize = 3;
    let detail = if fields.is_empty() {
        readable_data_error(raw)
    } else {
        let parts: Vec<String> = fields
            .iter()
            .take(DETAIL_ENTRIES)
            .map(|field| format!("`{}` {}", field.field, field.message))
            .collect();
        let rest = fields.len().saturating_sub(DETAIL_ENTRIES);
        if rest == 0 {
            format!("{}.", parts.join("; "))
        } else {
            format!("{}; {rest} more in `errors`.", parts.join("; "))
        }
    };
    let mut error =
        Error::new(ErrorKind::Validation, "invalid_body", "The request body is invalid: {detail}")
            .with_param("detail", detail);
    for field in fields {
        error = error.with_field(field);
    }
    error
}

/// The sentence axum puts before serde's own description of a data error.
const DATA_ERROR_PREFIX: &str = "Failed to deserialize the JSON body into the target type: ";

/// Serde's description of a data error, in words an API caller can act on. A missing field is named
/// ("the required field `password` is missing"); anything else keeps serde's text (it already names an unknown
/// field and the fields expected, or the wrong type with its position).
fn readable_data_error(raw: &str) -> String {
    let text = raw.strip_prefix(DATA_ERROR_PREFIX).unwrap_or(raw);
    let missing = text
        .strip_prefix("missing field `")
        .and_then(|rest| rest.split_once('`'))
        .map(|(name, _)| name)
        .filter(|name| !name.is_empty());
    match missing {
        Some(name) => format!("the required field `{name}` is missing."),
        None => text.to_owned(),
    }
}

/// The field a data error is about, when serde names one: `parent_id: UUID parsing failed…` (wrong type or
/// format, path from `serde_path_to_error`) or `missing field `name``. Serde stops at the FIRST such error; the
/// others come from the schema check ([`data_error`]).
fn data_error_field(raw: &str) -> Option<FieldError> {
    let text = raw.strip_prefix(DATA_ERROR_PREFIX).unwrap_or(raw);
    // Bỏ phần vị trí "at line N column M" của serde_json.
    let text = text.rsplit_once(" at line ").map_or(text, |(head, _)| head);
    let (path, rest) = match text.split_once(": ") {
        Some((path, rest))
            if !path.is_empty()
                && path
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '[' | ']')) =>
        {
            (Some(path), rest)
        }
        _ => (None, text),
    };
    let missing = rest
        .strip_prefix("missing field `")
        .and_then(|tail| tail.split_once('`'))
        .map(|(name, _)| name)
        .filter(|name| !name.is_empty());
    match (path, missing) {
        (path, Some(name)) => {
            let field = path.map_or_else(|| name.to_owned(), |path| format!("{path}.{name}"));
            Some(FieldError::new(field, "required", "is required"))
        }
        (Some(path), None) => Some(
            FieldError::new(path, "invalid", "is not valid: {reason}").with_param("reason", rest),
        ),
        (None, None) => None,
    }
}

/// The NUL character (U+0000): Postgres cannot store it in a text column (a 500 error), SQLite can - the
/// two databases differ. The kernel rejects it at every entry point (JSON body, MCP tool arguments, query,
/// path, page cursor) with the same error.
pub(crate) fn nul_refused() -> Error {
    Error::bad_request(
        "invalid_character",
        "The request contains the NUL character (`\\u0000` in JSON, `%00` in a URL), which no \
         text field accepts. Remove it and send again.",
    )
}

/// Whether the JSON body `bytes` has a `\u0000` escape sequence (a bare byte 0 is not accepted by JSON
/// anyway). Skips `\\u0000` (the `\` is already escaped: plain text, not NUL).
pub(crate) fn contains_nul_escape(bytes: &[u8]) -> bool {
    let mut index = 0;
    while let Some(found) = find(&bytes[index..], b"u0000") {
        let at = index + found;
        let backslashes = bytes[..at].iter().rev().take_while(|byte| **byte == b'\\').count();
        if backslashes % 2 == 1 {
            return true;
        }
        index = at + 1;
    }
    false
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Whether the JSON `value` has a string (key or value) containing NUL.
pub(crate) fn value_contains_nul(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => text.contains('\0'),
        serde_json::Value::Array(items) => items.iter().any(value_contains_nul),
        serde_json::Value::Object(map) => {
            map.iter().any(|(key, item)| key.contains('\0') || value_contains_nul(item))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loi_du_lieu_nen_ten_truong_thieu_khong_lo_cau_cua_serde() {
        let raw = "Failed to deserialize the JSON body into the target type: missing field `password` at line 1 column 13";
        assert_eq!(readable_data_error(raw), "the required field `password` is missing.");
        let unknown = "Failed to deserialize the JSON body into the target type: unknown field `pasword`, expected `email` or `password` at line 1 column 9";
        let text = readable_data_error(unknown);
        assert!(text.starts_with("unknown field `pasword`"), "{text}");
        assert!(!text.contains("Failed to deserialize"), "{text}");
    }

    #[test]
    fn loi_du_lieu_ra_mang_errors_co_ten_truong() {
        let wrong = "Failed to deserialize the JSON body into the target type: parent_id: UUID parsing failed: invalid character at line 1 column 61";
        let field = data_error_field(wrong).expect("trường sai kiểu");
        assert_eq!((field.field.as_str(), field.code.as_str()), ("parent_id", "invalid"));
        assert!(
            field.message.starts_with("is not valid: UUID parsing failed"),
            "{}",
            field.message
        );
        let missing = "Failed to deserialize the JSON body into the target type: items[2]: missing field `qty` at line 1 column 9";
        assert_eq!(data_error_field(missing).expect("thiếu").field, "items[2].qty");
        let unknown = "Failed to deserialize the JSON body into the target type: unknown field `x`, expected `a` at line 1 column 9";
        assert!(data_error_field(unknown).is_none());
    }

    #[test]
    fn nhan_ra_nul_trong_json() {
        assert!(contains_nul_escape(br#"{"title":"a\u0000b"}"#));
        assert!(contains_nul_escape(br#"{"t":"\\\u0000"}"#));
        // `\\u0000` là dấu `\` rồi chữ `u0000`: không phải NUL.
        assert!(!contains_nul_escape(br#"{"t":"\\u0000"}"#));
        assert!(!contains_nul_escape(br#"{"t":"u0000"}"#));
        assert!(value_contains_nul(&serde_json::json!({"a": ["x", "y\u{0}"]})));
        assert!(value_contains_nul(&serde_json::json!({"k\u{0}": 1})));
        assert!(!value_contains_nul(&serde_json::json!({"a": ["x"], "b": 2})));
    }

    #[derive(Debug, serde::Deserialize, PartialEq, utoipa::ToSchema)]
    #[serde(deny_unknown_fields)]
    struct Publish {
        at: Option<String>,
    }

    #[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Create {
        name: String,
        parent_id: Option<uuid::Uuid>,
        size: u32,
    }

    impl Validate for Create {
        fn check(&self) -> Result<(), Error> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn loi_kieu_cua_moi_truong_bao_mot_lan() {
        let body = r#"{"name": 5, "parent_id": "x", "size": -1, "extra": 1}"#;
        let error = <ValidJson<Create> as FromRequest<()>>::from_request(request(body, true), &())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "invalid_body");
        let fields: Vec<(&str, &str)> = error
            .fields()
            .iter()
            .map(|field| (field.field.as_str(), field.code.as_str()))
            .collect();
        assert_eq!(
            fields,
            [
                ("body", "invalid"),
                ("name", "invalid"),
                ("parent_id", "invalid"),
                ("size", "invalid")
            ]
        );
        // Thiếu trường bắt buộc cùng lúc với sai kiểu.
        let error = <ValidJson<Create> as FromRequest<()>>::from_request(
            request(r#"{"parent_id": 7}"#, true),
            &(),
        )
        .await
        .unwrap_err();
        let fields: Vec<(&str, &str)> = error
            .fields()
            .iter()
            .map(|field| (field.field.as_str(), field.code.as_str()))
            .collect();
        assert_eq!(fields, [("name", "required"), ("parent_id", "invalid"), ("size", "required")]);
        let detail = error.message();
        assert!(detail.contains("`name` is required"), "{detail}");
    }

    impl Validate for Publish {
        fn check(&self) -> Result<(), Error> {
            match &self.at {
                Some(at) if at.is_empty() => {
                    Err(Error::validation(vec![crate::error::FieldError::new(
                        "at",
                        "length",
                        "must not be empty",
                    )]))
                }
                _ => Ok(()),
            }
        }
    }

    fn request(body: &str, json: bool) -> Request {
        let mut builder = axum::http::Request::builder().method("POST").uri("/");
        if json {
            builder = builder.header("content-type", "application/json");
        }
        builder.body(axum::body::Body::from(body.to_owned())).unwrap()
    }

    async fn optional(body: &str, json: bool) -> Result<Option<Publish>, Error> {
        <ValidJson<Publish> as OptionalFromRequest<()>>::from_request(request(body, json), &())
            .await
            .map(|found| found.map(|ValidJson(value)| value))
    }

    #[tokio::test]
    async fn than_tuy_chon_rong_la_none_con_lai_nhu_valid_json() {
        // Rỗng hay chỉ khoảng trắng: `None`, kể cả không có `content-type`.
        assert_eq!(optional("", false).await.unwrap(), None);
        assert_eq!(optional(" \n\t", true).await.unwrap(), None);
        // Có thân: đọc và kiểm như `ValidJson`.
        assert_eq!(
            optional(r#"{"at":"x"}"#, true).await.unwrap(),
            Some(Publish { at: Some("x".into()) })
        );
        assert_eq!(optional("{}", true).await.unwrap(), Some(Publish { at: None }));
        assert_eq!(optional(r#"{"other":1}"#, true).await.unwrap_err().code(), "invalid_body");
        assert_eq!(optional(r#"{"at":""}"#, true).await.unwrap_err().code(), "validation_failed");
        assert_eq!(optional("{", true).await.unwrap_err().code(), "invalid_json");
        assert_eq!(optional("{}", false).await.unwrap_err().code(), "unsupported_media_type");
        // Thân không phải JSON có mảng dài: vẫn 415, không đếm phần tử.
        let long = format!("[{}]", vec!["1"; crate::http::DEFAULT_MAX_ITEMS + 1].join(","));
        assert_eq!(optional(&long, false).await.unwrap_err().code(), "unsupported_media_type");
        assert_eq!(
            optional(r#"{"at":"a\u0000"}"#, true).await.unwrap_err().code(),
            "invalid_character"
        );
        // Thân bắt buộc: rỗng là lỗi như trước.
        let required =
            <ValidJson<Publish> as FromRequest<()>>::from_request(request("", true), &()).await;
        assert_eq!(required.unwrap_err().code(), "invalid_json");
    }
}
