//! Extracts a handler's input.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, OptionalFromRequest, Request};
use serde::de::DeserializeOwned;
use serde_path_to_error::Segment;

use super::item_limit::push_key;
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

/// Turns axum's JSON read error into the common error. A data error lists every wrong field of `body`. No answer
/// repeats anything that was sent.
fn from_rejection<T: Schema>(rejection: JsonRejection, body: &[u8]) -> Error {
    let refusal = refusal(&rejection);
    // serde_json xếp vài lỗi DỮ LIỆU vào nhóm cú pháp (thừa phần tử của mảng cố định, số âm cho `u128`, khoá chữ của
    // map khoá số…): thân đọc được thành JSON thì là lỗi dữ liệu, không phải `invalid_json`.
    let is_data = match rejection {
        JsonRejection::JsonDataError(_) => true,
        JsonRejection::JsonSyntaxError(_) => {
            serde_json::from_slice::<serde_json::Value>(body).is_ok()
        }
        _ => false,
    };
    if is_data {
        return data_error::<T>(refusal.as_ref(), body);
    }
    let (kind, code, detail) = match rejection {
        // Câu của axum kèm đường dẫn chưa lọc (khoá do client đặt): dựng lại từ phần đã lọc.
        JsonRejection::JsonSyntaxError(_) if let Some(refusal) = &refusal => {
            let path = refusal.path().map(|path| format!("{path}: ")).unwrap_or_default();
            let detail =
                format!("Failed to parse the request body as JSON: {path}{}", refusal.message);
            (ErrorKind::BadRequest, "invalid_json", detail)
        }
        JsonRejection::JsonSyntaxError(_) => {
            (ErrorKind::BadRequest, "invalid_json", rejection.body_text())
        }
        JsonRejection::MissingJsonContentType(_) => {
            (ErrorKind::UnsupportedMediaType, "unsupported_media_type", rejection.body_text())
        }
        // Còn lại là lỗi đọc thân request: quá lớn (413) hoặc đọc hỏng (400).
        other if other.status().as_u16() == 413 => {
            (ErrorKind::PayloadTooLarge, "payload_too_large", other.body_text())
        }
        other => (ErrorKind::BadRequest, "bad_request", other.body_text()),
    };
    Error::new(kind, code, "{detail}").with_param("detail", detail)
}

/// What serde said when it refused a body, with the place kept as data.
struct Refusal<'a> {
    /// The way to the value: struct fields, map keys (chosen by the client) and array indexes.
    path: Vec<&'a Segment>,
    /// serde_json's sentence, ending with its position when it has one.
    message: String,
    /// The sentence without the position.
    reason: String,
}

impl Refusal<'_> {
    /// The path written like the other field errors, `None` at the top of the body.
    fn path(&self) -> Option<String> {
        written(&self.path)
    }
}

/// `message` without the position serde_json appends to it.
// Chỉ cắt đúng đuôi mà serde_json tự gắn (dòng, cột của chính lỗi). Có lỗi không mang vị trí (enum có tag đọc qua bộ
// đệm): cắt ở chữ " at line " bất kỳ thì nhát cắt rơi vào giữa giá trị đã gửi, và phần sau nó bị tưởng là câu của serde.
fn without_position(message: &str, line: usize, column: usize) -> &str {
    if line == 0 {
        return message;
    }
    message.strip_suffix(&format!(" at line {line} column {column}")).unwrap_or(message)
}

/// `a.b[2].c`, every name filtered by [`shown_name`]; `None` for an empty path.
fn written(path: &[&Segment]) -> Option<String> {
    let mut text = String::new();
    for segment in path {
        match segment {
            Segment::Seq { index } => text.push_str(&format!("[{index}]")),
            Segment::Map { key: name } | Segment::Enum { variant: name } => {
                push_key(&mut text, name)
            }
            Segment::Unknown => push_key(&mut text, HIDDEN_NAME),
        }
    }
    (!text.is_empty()).then_some(text)
}

/// The error of `serde_path_to_error` behind axum's rejection.
// axum bọc nó vài lớp: đi theo `source()` tới đúng kiểu. Phải cùng bản thư viện axum dùng (test
// `doi_so_cua_tool_ra_dung_loi_cua_than_rest` đỏ khi lệch).
fn refusal<'a>(error: &'a (dyn std::error::Error + 'static)) -> Option<Refusal<'a>> {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if let Some(found) = error.downcast_ref::<serde_path_to_error::Error<serde_json::Error>>() {
            let mut path: Vec<&Segment> = found.path().iter().collect();
            // Chỗ cuối không biết tên (thân bị cụt, khoá không phải chữ): nói về object chứa nó, không thêm `*`.
            while matches!(path.last(), Some(Segment::Unknown)) {
                path.pop();
            }
            let inner = found.inner();
            let message = inner.to_string();
            let reason = without_position(&message, inner.line(), inner.column()).to_owned();
            return Some(Refusal { path, message, reason });
        }
        cause = error.source();
    }
    None
}

/// `invalid_body` for a body serde refused: every field of the wrong shape in `errors`,
/// found by comparing the body with the schema of `T`, plus the field serde named if the schema missed it. The answer
/// names fields and what they accept, never a value that was sent.
// Giá trị client gửi có thể là dữ liệu cá nhân, mà câu lỗi đi vào log của ứng dụng gọi và (MCP) vào hội thoại của
// agent. Vì thế câu của serde KHÔNG BAO GIỜ được chép nguyên: đường dẫn lấy dạng có cấu trúc (mỗi khoá lọc riêng),
// từ câu chỉ lấy phần do KIỂU sinh ra ("expected …", tên trường thiếu).
fn data_error<T: Schema>(refusal: Option<&Refusal>, body: &[u8]) -> Error {
    // Serde dừng ở lỗi đầu tiên; đối chiếu thân với schema (chỉ trên đường lỗi) để báo đủ mọi trường một lần.
    // Lỗi serde nêu mà schema không thấy (luật schema không nói hết, vd số quá lớn cho `u16`): vẫn báo — `problems`
    // gộp, sắp và cắt (tối đa `MAX_ERRORS` mục).
    let serde_field = refusal.and_then(data_error_field);
    let fields = match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(value) => super::body_shape::problems::<T::__Described>(&value, serde_field),
        Err(_) => serde_field.into_iter().collect(),
    };
    // `detail` nêu vài mục đầu, phần còn lại ở `errors`.
    const DETAIL_ENTRIES: usize = 3;
    let detail = if fields.is_empty() {
        readable_data_error(refusal.map_or("", |refusal| refusal.reason.as_str()))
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

/// The error for arguments of an MCP tool that serde could not read as `T`: exactly what REST answers for the same
/// JSON as a [`ValidJson<T>`] body.
// Đọc lại đúng bằng hàm của axum mà `ValidJson` dùng (nó theo dõi đường dẫn trường khi serde từ chối), rồi đi cùng
// một đường lỗi: MCP và REST không có hai luật. Chỉ chạy trên đường lỗi.
pub(crate) fn arguments_error<T>(arguments: &serde_json::Value) -> Error
where
    T: DeserializeOwned + Schema,
{
    let bytes = match serde_json::to_vec(arguments) {
        Ok(bytes) => bytes,
        Err(error) => return Error::internal(error),
    };
    match Json::<T>::from_bytes(&bytes) {
        Err(rejection) => from_rejection::<T>(rejection, &bytes),
        Ok(_) => data_error::<T>(None, &bytes),
    }
}

/// What the type wanted, when `reason` is one of serde's own sentences that end with it (`invalid type: …, expected
/// u16`). Anything else (a `Deserialize` written by hand) may quote what was sent, so it gives `None`.
// Lấy sau chữ ", expected " CUỐI CÙNG: phần trước đó chứa giá trị đã gửi, mà giá trị có thể tự chứa chữ này.
fn expected_of(reason: &str) -> Option<&str> {
    const SENTENCES: [&str; 4] =
        ["invalid type: ", "invalid value: ", "invalid length ", "unknown variant "];
    if !SENTENCES.iter().any(|start| reason.starts_with(start)) {
        return None;
    }
    // Enum không có biến thể nào: câu không có phần "expected" của riêng nó.
    if reason.ends_with("there are no variants") {
        return None;
    }
    reason.rsplit_once(", expected ").map(|(_, expected)| expected)
}

/// The field a missing-field error is about.
fn missing_field(reason: &str) -> Option<&str> {
    reason
        .strip_prefix("missing field `")
        .and_then(|rest| rest.split_once('`'))
        .map(|(name, _)| name)
        .filter(|name| !name.is_empty())
}

/// The sentence for a data error that no field could be named for (`reason`: serde's, without position).
fn readable_data_error(reason: &str) -> String {
    if let Some(name) = missing_field(reason) {
        return format!("the required field `{}` is missing.", shown_name(name));
    }
    // Khoá lặp trong byte của thân REST: đọc thành cây JSON thì phép đối chiếu schema không thấy.
    if let Some(name) = reason.strip_prefix("duplicate field `").and_then(|r| r.strip_suffix('`')) {
        return format!("the field `{}` is sent twice.", shown_name(name));
    }
    match expected_of(reason) {
        Some(expected) => {
            format!("a value has the wrong type or is out of range; expected {expected}.")
        }
        None => "a field or value does not have the shape this request accepts.".to_owned(),
    }
}

/// The field a data error is about, when serde places it or names one. Serde stops at the FIRST such error; the
/// others come from the schema check ([`data_error`]).
fn data_error_field(refusal: &Refusal) -> Option<FieldError> {
    let reason = refusal.reason.as_str();
    if let Some((name, expected)) = unknown_field(reason) {
        // Đường dẫn kết thúc bằng chính khoá lạ thì bỏ nó đi: mục nói về object CHỨA nó (trùng tên mục của phép đối
        // chiếu schema, nên chỉ còn lại khi schema không thấy). Enum có tag đọc qua bộ đệm: đường dẫn đã là object.
        let mut path = refusal.path.as_slice();
        if let Some((Segment::Map { key }, parent)) = path.split_last().map(|(l, p)| (*l, p))
            && key == name
        {
            path = parent;
        }
        let field = written(path).unwrap_or_else(|| "body".to_owned());
        let unknown = format!("`{}`", shown_name(name));
        let error = match expected {
            Some(expected) => FieldError::new(
                field,
                "invalid",
                "has a field this request does not have: {unknown}; expected {expected}",
            )
            .with_param("unknown", unknown)
            .with_param("expected", expected),
            None => FieldError::new(
                field,
                "invalid",
                "has a field this request does not have: {unknown}",
            )
            .with_param("unknown", unknown),
        };
        return Some(error);
    }
    let path = refusal.path();
    if let Some(name) = missing_field(reason) {
        let name = shown_name(name);
        let field = path.map_or_else(|| name.to_owned(), |path| format!("{path}.{name}"));
        return Some(FieldError::new(field, "required", "is required"));
    }
    let path = path?;
    Some(match expected_of(reason) {
        Some(expected) => FieldError::new(path, "invalid", "is not valid: expected {expected}")
            .with_param("expected", expected),
        None => FieldError::new(
            path,
            "invalid",
            "is not valid; the API description gives the accepted format",
        ),
    })
}

/// The name an unknown-field error quotes, and the names the type does have.
// Tên do client đặt nên có thể chứa dấu `` ` `` hay chữ "expected": cắt ở phần "expected" CUỐI CÙNG.
fn unknown_field(reason: &str) -> Option<(&str, Option<&str>)> {
    let rest = reason.strip_prefix("unknown field `")?;
    // Kiểu không có trường nào (`NoInput`) thì câu không có phần "expected" thật: xét trước, không thì chữ "expected"
    // nằm trong khoá client gửi bị tưởng là của serde.
    if let Some(name) = rest.strip_suffix("`, there are no fields") {
        return Some((name, None));
    }
    let end = rest.rfind("`, expected ")?;
    Some((rest.get(..end)?, rest.get(end + "`, expected ".len()..)))
}

/// What stands in an error for a name that is not repeated ([`shown_name`]).
pub(crate) const HIDDEN_NAME: &str = "*";

/// A field name or object key as an error may repeat it: as it is when it looks like a name a schema would declare
/// (a letter or `_`, then letters, digits, `_` or `-`, at most 64 characters) or is a UUID, otherwise `*`.
// Khoá của object do client đặt, nên có thể chính là dữ liệu (email, số điện thoại, câu chữ làm khoá của một map).
// Tên trường gõ sai (`pasword`) vẫn được nêu để sửa. UUID chỉ nhận dạng có gạch nối (36 ký tự): dạng liền 32 chữ số
// không phân biệt được với một số định danh.
pub(crate) fn shown_name(name: &str) -> &str {
    const LONGEST: usize = 64;
    let mut characters = name.chars();
    let plain = name.len() <= LONGEST
        && characters.next().is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    let uuid = name.len() == 36 && uuid::Uuid::try_parse(name).is_ok();
    if plain || uuid { name } else { HIDDEN_NAME }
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
    use std::collections::{BTreeMap, HashMap};

    use super::*;

    #[test]
    fn loi_du_lieu_nen_ten_truong_thieu_khong_lo_cau_cua_serde() {
        assert_eq!(
            readable_data_error("missing field `password`"),
            "the required field `password` is missing."
        );
        assert_eq!(
            readable_data_error("invalid type: string \"x, expected SECRET\", expected u16"),
            "a value has the wrong type or is out of range; expected u16."
        );
        // Câu của một `Deserialize` viết tay có thể trích giá trị: không chép.
        for custom in [
            "`SECRET` is not a date",
            "a: b: SECRET",
            "unknown variant `SECRET`, there are no variants",
        ] {
            assert!(!readable_data_error(custom).contains("SECRET"), "{custom}");
        }
    }

    #[test]
    fn khoa_trong_duong_dan_chi_neu_khi_la_ten_truong() {
        for name in
            ["vi", "notes_total", "Content-Type", "_x", "0199f0a2-7c3b-7d2e-9d4a-1f2b3c4d5e6f"]
        {
            assert_eq!(shown_name(name), name);
        }
        let long = "a".repeat(65);
        for name in [
            "an@example.com",
            "0912345678",
            "01990000000070008000000000000000",
            "Nguyễn Văn A",
            "a.b",
            "x[1]",
            "",
            long.as_str(),
        ] {
            assert_eq!(shown_name(name), "*", "{name}");
        }
    }

    // `Deserialize` viết tay mà câu lỗi mở đầu bằng chính giá trị, theo dạng giống "đường dẫn: lý do".
    #[derive(Debug, utoipa::ToSchema)]
    #[schema(value_type = String)]
    struct Handle(#[allow(dead_code)] String);

    impl<'de> serde::Deserialize<'de> for Handle {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let value = String::deserialize(deserializer)?;
            Err(serde::de::Error::custom(format!("{value}: not a known handle")))
        }
    }

    #[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
    #[allow(dead_code)]
    struct Flattened {
        #[serde(flatten)]
        rest: Named,
    }

    #[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
    #[allow(dead_code)]
    struct Named {
        handle: Handle,
    }

    #[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
    #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
    #[allow(dead_code)]
    enum Payment {
        Card { number: u32 },
    }

    #[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
    #[allow(dead_code)]
    struct Shapes {
        pairs: Option<HashMap<String, [u16; 2]>>,
        big: Option<HashMap<String, u128>>,
        numbered: Option<HashMap<String, BTreeMap<u32, String>>>,
        sizes: Option<HashMap<String, u16>>,
        pay: Option<Payment>,
        #[schema(value_type = Option<Object>)]
        open: Option<Publish>,
    }

    fn told(error: &Error) -> String {
        let fields: Vec<String> =
            error.fields().iter().map(|f| format!("{}|{}", f.field, f.message)).collect();
        format!("{}|{}|{}", error.code(), error.message(), fields.join("|"))
    }

    // Những đường từng làm giá trị hay khoá đã gửi lọt ra.
    #[test]
    fn khong_duong_nao_chep_gia_tri_hay_khoa_la() {
        let flattened = arguments_error::<Flattened>(&serde_json::json!({"handle": "ZZsecret"}));
        assert_eq!(flattened.code(), "invalid_body");
        assert!(!told(&flattened).contains("ZZsecret"), "{}", told(&flattened));

        for (body, field) in [
            // serde_json xếp các lỗi này vào nhóm cú pháp.
            (r#"{"pairs":{"an@example.com":[1,2,3]}}"#, "pairs.*"),
            (r#"{"big":{"0912345678":-1}}"#, "big.*"),
            (r#"{"numbered":{"an@example.com":{"ZZkey":"x"}}}"#, "numbered.*"),
            // Khoá có dấu chấm hay ngoặc: một khoá, không phải đường dẫn.
            (r#"{"sizes":{"nguyen.van.a":912345678}}"#, "sizes.*"),
            (r#"{"sizes":{"x[0912345678]":912345678}}"#, "sizes.*"),
            (r#"{"sizes":{"nguyen: a":912345678}}"#, "sizes.*"),
        ] {
            let error = arguments_error::<Shapes>(&serde_json::from_str(body).unwrap());
            let told = told(&error);
            assert_eq!(error.code(), "invalid_body", "{told}");
            for sent in ["an@", "0912345678", "912345678", "ZZkey", "nguyen"] {
                assert!(!told.contains(sent), "{sent}: {told}");
            }
            assert!(error.fields().iter().any(|f| f.field.starts_with(field)), "{body}: {told}");
        }

        // Trường lạ trong enum có tag: nói đúng trường chứa nó.
        let body = serde_json::json!({"pay": {"kind": "card", "number": 1, "nmae": 2}});
        let error = arguments_error::<Shapes>(&body);
        assert!(error.fields().iter().all(|f| f.field == "pay"), "{}", told(&error));
        // Trường lạ mà schema không thấy: vẫn nêu tên gõ sai và các tên đúng.
        let error = arguments_error::<Shapes>(&serde_json::json!({"open": {"nmae": 2}}));
        assert_eq!(
            error.fields().first().map(|f| (f.field.as_str(), f.message.as_str())),
            Some(("open", "has a field this request does not have: `nmae`; expected `at`")),
            "{}",
            told(&error)
        );
    }

    #[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
    #[serde(deny_unknown_fields)]
    struct Empty {}

    #[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    #[allow(dead_code)]
    enum Graded {
        Card { grade: char },
    }

    // Câu của serde chứa giá trị đã gửi, và giá trị tự mang những chữ mà kernel dùng để cắt câu.
    #[test]
    fn gia_tri_mang_chu_cua_serde_cung_khong_lot() {
        let key = "x`, expected ZZsecret an@x.vn";
        let error = arguments_error::<Empty>(&serde_json::json!({ (key): 1 }));
        assert!(!told(&error).contains("ZZsecret"), "{}", told(&error));
        assert!(error.fields().iter().all(|f| f.field == "body"), "{}", told(&error));

        let grade = "ab, expected ZZsecret at line 3";
        let error = arguments_error::<Graded>(&serde_json::json!({"kind": "card", "grade": grade}));
        assert!(!told(&error).contains("ZZsecret"), "{}", told(&error));
        assert!(error.message().contains("expected a character"), "{}", told(&error));

        assert_eq!(
            readable_data_error("duplicate field `name`"),
            "the field `name` is sent twice."
        );
    }

    // Tool MCP đọc đối số trên cây JSON đã phân tích; REST đọc byte. Cùng một JSON phải ra cùng một lỗi.
    #[tokio::test]
    async fn doi_so_cua_tool_ra_dung_loi_cua_than_rest() {
        for body in [
            r#"{"name": 5, "parent_id": "x", "size": -1, "extra": 1}"#,
            r#"{"parent_id": 7}"#,
            r#"{"name": "a", "size": 99999999999}"#,
            r#"[1]"#,
        ] {
            let rest =
                <ValidJson<Create> as FromRequest<()>>::from_request(request(body, true), &())
                    .await
                    .unwrap_err();
            let tool = arguments_error::<Create>(&serde_json::from_str(body).unwrap());
            assert_eq!(tool.code(), rest.code(), "{body}");
            assert_eq!(tool.message(), rest.message(), "{body}");
            assert_eq!(tool.fields(), rest.fields(), "{body}");
        }
        // Lỗi chỉ serde thấy vẫn có đường dẫn: thư viện đọc đường dẫn khớp bản axum dùng.
        let error =
            arguments_error::<Create>(&serde_json::json!({"name": "a", "size": 9_999_999_999_u64}));
        assert_eq!(error.fields().first().map(|f| f.field.as_str()), Some("size"));
        // Byte không phải JSON: vẫn `invalid_json`, đường dẫn đã lọc.
        let error = <ValidJson<Shapes2> as FromRequest<()>>::from_request(
            request(r#"{"sizes":{"an@example.com": }}"#, true),
            &(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), "invalid_json");
        assert!(!error.message().contains("an@"), "{}", error.message());
        assert!(error.message().contains("sizes.*"), "{}", error.message());
    }

    #[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
    #[allow(dead_code)]
    struct Shapes2 {
        sizes: HashMap<String, u16>,
    }

    impl Validate for Shapes2 {
        fn check(&self) -> Result<(), Error> {
            Ok(())
        }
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
