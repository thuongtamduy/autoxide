//! Header tuỳ biến của endpoint: bên nhận đòi thêm header (token, khoá API của họ) ngoài chữ ký.
//!
//! - Tên viết thường, đúng cú pháp HTTP; không đè header máy chủ tự đặt (`webhook-*`, `content-type`, `user-agent`,
//!   `traceparent`…) — chữ ký và cách bên nhận kiểm nó không bao giờ bị thay.
//! - Giá trị thường là token của bên nhận nên coi như secret: lưu đã mã hoá (như secret ký, cột `headers`), API và
//!   event chỉ nêu tên (`header_names`), không bao giờ ghi giá trị vào log.

use std::collections::BTreeMap;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::secret::Sealer;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

/// Số header tuỳ biến tối đa của một endpoint.
pub(crate) const MAX_HEADERS: usize = 10;
/// Độ dài tối đa của tên và giá trị, theo byte (header HTTP là ASCII).
pub(crate) const MAX_NAME_LENGTH: usize = 64;
pub(crate) const MAX_VALUE_LENGTH: usize = 1024;

/// Mục đích khi mã hoá: giá trị chép sang dòng hay khách khác không mở được.
pub(crate) const HEADERS_PURPOSE: &str = "webhooks.endpoint_headers";

/// Header máy chủ tự đặt hay HTTP tự quản (độ dài, kết nối, proxy): không cho đặt.
const RESERVED: &[&str] = &[
    "connection",
    "content-encoding",
    "content-length",
    "content-type",
    "expect",
    "host",
    "keep-alive",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "user-agent",
    "traceparent",
    "tracestate",
    "baggage",
];

/// Tiền tố của header máy chủ tự đặt (`webhook-id`, `webhook-signature`, `Autoxide-Sandbox`) hay của proxy.
const RESERVED_PREFIXES: &[&str] = &["webhook-", "autoxide-", "proxy-", "sec-"];

/// Header đã kiểm: tên viết thường, theo thứ tự tên. Lỗi ghi vào `problems` (gom với lỗi trường khác).
pub(crate) fn check(
    headers: BTreeMap<String, String>,
    problems: &mut Vec<FieldError>,
) -> BTreeMap<String, String> {
    if headers.len() > MAX_HEADERS {
        problems.push(
            FieldError::new("headers", "length", "must hold at most {max} headers")
                .with_param("max", MAX_HEADERS),
        );
    }
    let mut checked = BTreeMap::new();
    for (name, value) in headers {
        let lower = name.trim().to_ascii_lowercase();
        let field = format!("headers.{lower}");
        if lower.is_empty()
            || lower.len() > MAX_NAME_LENGTH
            || reqwest::header::HeaderName::from_bytes(lower.as_bytes()).is_err()
        {
            problems.push(
                FieldError::new(
                    "headers",
                    "invalid",
                    "has a header name that is not a valid HTTP header name of 1 to {max} characters",
                )
                .with_param("max", MAX_NAME_LENGTH),
            );
            continue;
        }
        if RESERVED.contains(&lower.as_str())
            || RESERVED_PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
        {
            problems.push(FieldError::new(
                field,
                "reserved",
                "is set by the server (signature, content, tracing) and cannot be replaced",
            ));
            continue;
        }
        // Không in giá trị vào câu lỗi: có thể là token.
        let value = value.trim().to_owned();
        if value.is_empty()
            || value.len() > MAX_VALUE_LENGTH
            || !value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
        {
            problems.push(
                FieldError::new(
                    field,
                    "invalid",
                    "must be 1 to {max} visible ASCII characters (no line breaks)",
                )
                .with_param("max", MAX_VALUE_LENGTH),
            );
            continue;
        }
        if checked.insert(lower.clone(), value).is_some() {
            problems.push(FieldError::new(
                field,
                "duplicate",
                "is given twice (header names do not depend on case)",
            ));
        }
    }
    checked
}

/// Cột `header_names` (JSON) của `headers`.
pub(crate) fn names_json(headers: &BTreeMap<String, String>) -> String {
    serde_json::Value::from(headers.keys().cloned().collect::<Vec<_>>()).to_string()
}

/// Tên header đọc từ cột `header_names`.
pub(crate) fn parse_names(raw: &str) -> Result<Vec<String>, Error> {
    serde_json::from_str(raw).map_err(|error| {
        Error::internal(format!("webhook header names are not a JSON list: {error}"))
    })
}

/// Cột `headers` của endpoint `id`: `None` khi không có header nào.
pub(crate) fn seal(
    sealer: &Sealer,
    tenant: &TenantContext,
    id: Uuid,
    headers: &BTreeMap<String, String>,
) -> Result<Option<String>, Error> {
    if headers.is_empty() {
        return Ok(None);
    }
    let json = serde_json::to_string(headers).map_err(Error::internal)?;
    sealer.seal(tenant.id(), HEADERS_PURPOSE, &id.to_string(), json.as_bytes()).map(Some)
}

/// Header của endpoint `id` từ cột `headers` đã mã hoá.
pub(crate) fn open(
    sealer: &Sealer,
    tenant: &TenantContext,
    id: Uuid,
    sealed: Option<&str>,
) -> Result<BTreeMap<String, String>, Error> {
    let Some(sealed) = sealed else { return Ok(BTreeMap::new()) };
    let plain = sealer.open(tenant.id(), HEADERS_PURPOSE, &id.to_string(), sealed)?;
    serde_json::from_slice(&plain)
        .map_err(|_| Error::internal("stored webhook headers are not a JSON object"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(pairs: &[(&str, &str)]) -> (BTreeMap<String, String>, Vec<String>) {
        let mut problems = Vec::new();
        let input = pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned()));
        let headers = check(input.collect(), &mut problems);
        (headers, problems.into_iter().map(|problem| problem.field).collect())
    }

    #[test]
    fn ten_viet_thuong_va_tu_choi_header_he_thong() {
        let (headers, problems) = checked(&[("X-Api-Key", " abc "), ("Authorization", "Bearer t")]);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(headers["x-api-key"], "abc");
        assert_eq!(names_json(&headers), r#"["authorization","x-api-key"]"#);
        for reserved in
            ["Webhook-Signature", "content-type", "Autoxide-Sandbox", "Host", "traceparent"]
        {
            let (_, problems) = checked(&[(reserved, "x")]);
            assert_eq!(problems.len(), 1, "{reserved}");
        }
    }

    #[test]
    fn tu_choi_gia_tri_xuong_dong_ten_sai_va_trung() {
        assert_eq!(checked(&[("x-a", "a\r\nb")]).1, ["headers.x-a"]);
        assert_eq!(checked(&[("x-a", "")]).1, ["headers.x-a"]);
        assert_eq!(checked(&[("x-a", "a\tb")]).1, ["headers.x-a"]);
        assert_eq!(checked(&[("x-a", "café")]).1, ["headers.x-a"]);
        assert_eq!(checked(&[("bad name", "v")]).1, ["headers"]);
        assert_eq!(checked(&[("X-A", "1"), ("x-a", "2")]).1, ["headers.x-a"]);
        let many: Vec<(String, String)> =
            (0..=MAX_HEADERS).map(|index| (format!("x-{index}"), "v".to_owned())).collect();
        let mut problems = Vec::new();
        check(many.into_iter().collect(), &mut problems);
        assert_eq!(problems.len(), 1);
    }
}
