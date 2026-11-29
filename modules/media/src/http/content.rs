//! Nội dung của item: tải về (`GET` / `HEAD`, công khai hay cần quyền) và thay (`PUT`).
//!
//! Header của response tải về (D-086):
//!
//! - `inline` CHỈ cho ảnh raster (JPEG, PNG, GIF, WebP, AVIF); mọi loại khác — kể cả SVG,
//!   HTML, PDF, có thể chứa script — là `attachment`;
//! - luôn có `X-Content-Type-Options: nosniff` và CSP có `sandbox` (lớp header bảo mật chung của
//!   kernel, `autoxide_kernel::http::API_CSP`, D-320): dù trình duyệt có mở, nội dung không chạy được
//!   script;
//! - `ETag` là SHA-256 của nội dung; `If-None-Match` khớp thì 304;
//! - `Accept-Ranges: bytes`; một khoảng `Range` hợp lệ thì 206, nằm ngoài nội dung thì 416;
//! - URL kèm đúng phiên bản hiện tại (`?v=<version_id>`) thì cache một năm, `immutable`;
//!   không kèm hay phiên bản cũ thì cache ngắn và hỏi lại máy chủ.

use std::ops::Range;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::http::{
    Disposition, Headers, Params, Path, Query, Reply, RequestBody, State, content_disposition,
    endpoint,
};
use autoxide_kernel::response::Problem;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::Deserialize;
use uuid::Uuid;

use super::MediaItemResponse;
use super::items::{body_stream, content_type};
use crate::images::variants::CopyFormat;
use crate::library::sniff::is_raster_image;
use crate::service::{Item, MediaService, Visibility};

/// Cache của URL có phiên bản: một năm, nội dung không bao giờ đổi.
const LONG_CACHE: u32 = 365 * 24 * 3600;
/// Cache của URL không phiên bản (hay phiên bản cũ) của item công khai.
const SHORT_CACHE: u32 = 60;

/// Which version of the content the address names.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct VersionQuery {
    /// The `version_id` of the item, as in its `url`. With the current version the answer
    /// may be cached for a year; without it (or with an old one) only briefly.
    v: Option<String>,
    /// Width of a smaller copy (one of the item's `variants`). Until that copy is made, or
    /// when the image is narrower, the original is sent.
    w: Option<u32>,
    /// `webp` or `avif`: with `w`, the WebP or AVIF copy of that width (much smaller; the
    /// variant's `webp_url`, `avif_url`). Until it is made, the next best copy is sent instead
    /// (for `avif`: the WebP copy, then the JPEG or PNG one), so the address always shows an
    /// image. Ignored without `w`.
    #[param(value_type = Option<String>, example = "webp")]
    format: Option<String>,
}

impl VersionQuery {
    /// Định dạng xin (`format=webp` / `avif`)? Giá trị khác là lỗi, báo rõ thay vì lặng lẽ trả JPEG.
    fn format(&self) -> Result<CopyFormat, Error> {
        match self.format.as_deref() {
            None => Ok(CopyFormat::Main),
            Some(raw) if raw.eq_ignore_ascii_case("webp") => Ok(CopyFormat::Webp),
            Some(raw) if raw.eq_ignore_ascii_case("avif") => Ok(CopyFormat::Avif),
            Some(_) => Err(Error::validation(vec![FieldError::new(
                "format",
                "invalid",
                "must be `webp` or `avif`, or left out for the JPEG or PNG copy",
            )])),
        }
    }
}

/// Download the content of a media item.
///
/// Public items (not in the trash) need no sign-in; others require `media.read`. Raster
/// images (JPEG, PNG, GIF, WebP, AVIF) open in the browser (`inline`); every other type is
/// a download (`attachment`). Supports one byte range (`Range: bytes=…`, answered with
/// `206`), `If-None-Match` (`304`) and `HEAD`.
#[endpoint(
    get,
    path = "/{id}/content",
    public,
    operation_id = "download_media_item",
    security((), ("bearer" = [])),
    params(
        ("id" = Uuid, Path, description = "Id of the media item."),
        VersionQuery,
        ("Range" = Option<String>, Header, description = "One byte range, e.g. `bytes=0-1023`, `bytes=1024-` or `bytes=-500`. Several ranges are answered with the whole content."),
        ("If-Range" = Option<String>, Header, description = "An `ETag`: apply `Range` only if the content still has it."),
        ("If-None-Match" = Option<String>, Header, description = "The `ETag` you have: `304` if the content did not change."),
    ),
    responses(
        (status = 200, description = "The content, with its own `Content-Type`.", body = Vec<u8>, content_type = "application/octet-stream", headers(
            ("ETag" = String, description = "SHA-256 of the content."),
            ("Cache-Control" = String, description = "A year and `immutable` when `v` is the current version; short otherwise."),
            ("Content-Disposition" = String, description = "`inline` for raster images, `attachment` otherwise, with the file name."),
        )),
        (status = 206, description = "The requested byte range; `Content-Range` says which.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 304, description = "Not modified: the `ETag` in `If-None-Match` is current."),
        (status = 401, description = "A token was sent but is not valid; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 404, description = "No media item has this id that you may load; code `media.item_not_found`.", body = Problem),
        (status = 416, description = "The range is outside the content; code `media.range_not_satisfiable`. `Content-Range: bytes */<size>` gives the size.", body = Problem),
        (status = 422, description = "`format` is not `webp` or `avif`; see `errors`.", body = Problem),
    )
)]
pub(crate) async fn get_content(
    State(service): State<Arc<MediaService>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    Path(id): Path<Uuid>,
    Query(query): Query<VersionQuery>,
    headers: Headers,
) -> Result<Reply, Error> {
    serve(&service, &tenant, principal, id, &query, &headers, true).await
}

/// Check the content of a media item without downloading it.
///
/// Same rules and headers as `GET`, without the body.
#[endpoint(
    head,
    path = "/{id}/content",
    public,
    operation_id = "head_media_item",
    security((), ("bearer" = [])),
    params(("id" = Uuid, Path, description = "Id of the media item."), VersionQuery),
    responses(
        (status = 200, description = "The headers of the content (`Content-Length`, `Content-Type`, `ETag`…)."),
        (status = 304, description = "Not modified: the `ETag` in `If-None-Match` is current."),
        (status = 404, description = "No media item has this id that you may load."),
        (status = 422, description = "`format` is not `webp` or `avif`."),
    )
)]
pub(crate) async fn head_content(
    State(service): State<Arc<MediaService>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    Path(id): Path<Uuid>,
    Query(query): Query<VersionQuery>,
    headers: Headers,
) -> Result<Reply, Error> {
    serve(&service, &tenant, principal, id, &query, &headers, false).await
}

/// Replace the content of a media item, keeping its id.
///
/// Requires `media.write`. Same body and checks as an upload. Everything that points to
/// the item keeps working; its `url`, `version_id` and `ETag` change, so caches pick up
/// the new content. `If-Match` is required. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    put,
    path = "/{id}/content",
    permission = "media.write",
    operation_id = "replace_media_content",
    params(("id" = Uuid, Path, description = "Id of the media item."), ("If-Match" = String, Header, description = "Required: the `ETag` of the item (from `GET /api/v1/media/{id}`), or `*`. The content is replaced only if nobody changed the item since; otherwise `412`.")),
    request_body(
        content = Vec<u8>,
        content_type = "application/octet-stream",
        description = "The new content, with its `Content-Type`.",
    ),
    responses(
        (status = 200, description = "The item with its new content.", body = autoxide_kernel::response::Data<MediaItemResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 400, description = "The `Content-Type` is not a media type (code `media.invalid_content_type`), or the upload was cut off (code `media.upload_interrupted`).", body = Problem),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `media.write`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No media item has this id; code `media.item_not_found`.", body = Problem),
        (status = 409, description = "The item is in the trash; code `media.item_in_trash`. Restore it with `POST /api/v1/media/{id}/restore`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the item changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 413, description = "The content is too large; code `media.too_large` (or `payload_too_large`).", body = Problem),
        (status = 415, description = "The type is not accepted or the content is not of that type; codes as for an upload.", body = Problem),
        (status = 422, description = "The body is empty; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
pub(crate) async fn replace_content(
    State(service): State<Arc<MediaService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    headers: Headers,
    body: RequestBody,
) -> Result<Tagged<MediaItemResponse>, Error> {
    let expected = if_match.required()?;
    let content = body_stream(body, service.config.limits.max_bytes);
    let item = service
        .replace(&tenant, &principal, id, content_type(&headers)?, content, expected)
        .await?;
    super::tagged(&service, &tenant, item).await
}

/// Trả nội dung (hay chỉ header, khi `with_body` là `false`).
async fn serve(
    service: &MediaService,
    tenant: &TenantContext,
    principal: Option<Principal>,
    id: Uuid,
    query: &VersionQuery,
    request: &Headers,
    with_body: bool,
) -> Result<Reply, Error> {
    let format = query.format()?;
    let item = service.viewable(tenant, principal.as_ref(), id).await?;
    // Ảnh thu nhỏ xin bằng `w`, nếu đã làm xong; không thì bản gốc. Xin bản WebP / AVIF mà chưa
    // có thì gửi bản kế tiếp cùng cỡ (AVIF → WebP → JPEG / PNG): địa chỉ trong
    // `<source type="image/avif">` vẫn ra ảnh.
    let mut copy = None;
    if let Some(width) = query.w {
        let order: &[CopyFormat] = match format {
            CopyFormat::Avif => &[CopyFormat::Avif, CopyFormat::Webp, CopyFormat::Main],
            CopyFormat::Webp => &[CopyFormat::Webp, CopyFormat::Main],
            CopyFormat::Main => &[CopyFormat::Main],
        };
        for wanted in order {
            copy = service.variant(tenant, &item, width, *wanted).await?;
            if copy.is_some() {
                break;
            }
        }
    }
    // Bản gửi không đúng định dạng xin: tạm, không được cache lâu dưới địa chỉ này.
    let fallback = format != CopyFormat::Main
        && copy.as_ref().is_some_and(|copy| match format {
            CopyFormat::Webp => !copy.is_webp(),
            CopyFormat::Avif => !copy.is_avif(),
            CopyFormat::Main => false,
        });
    // Bản xin chưa làm xong (sẽ có): bản đang gửi là tạm, không được cache lâu dưới địa chỉ này.
    let pending = query.w.is_some_and(|width| {
        (copy.is_none() || fallback)
            && crate::images::variants::wanted_widths(&service.config.image_widths, &item)
                .contains(&width)
    });
    let (etag, content_type, size) = match &copy {
        Some(copy) => (
            // Bản WebP có ETag riêng: hai bản cùng cỡ là hai nội dung khác nhau.
            format!(
                "\"{}-w{}{}\"",
                item.version_id,
                copy.width,
                if copy.is_webp() {
                    "-webp"
                } else if copy.is_avif() {
                    "-avif"
                } else {
                    ""
                }
            ),
            copy.content_type.clone(),
            u64::try_from(copy.size).unwrap_or_default(),
        ),
        None => (
            format!("\"{}\"", item.sha256),
            item.content_type.clone(),
            u64::try_from(item.size).unwrap_or_default(),
        ),
    };
    let version = if pending { None } else { query.v.as_deref() };
    let cache = cache_control(&item, version);
    if request.if_none_match(&etag) {
        // Đã có đúng bản này: khỏi đọc nơi lưu.
        return Reply::not_modified().header("etag", &etag)?.header("cache-control", &cache);
    }
    let disposition =
        if is_raster_image(&content_type) { Disposition::Inline } else { Disposition::Attachment };
    let range_header = request.get("range").and_then(Result::ok);
    let if_range = request.get("if-range").and_then(Result::ok);
    let range = match requested_range(range_header, if_range, &etag, size) {
        Requested::Whole => None,
        Requested::Part(range) => Some(range),
        Requested::Unsatisfiable => {
            let error = Error::new(
                ErrorKind::RangeNotSatisfiable,
                "media.range_not_satisfiable",
                "The requested range is outside the content, which is {size} bytes long.",
            )
            .with_param("size", size);
            return Reply::problem(error).header("content-range", &format!("bytes */{size}"));
        }
    };
    let (reply, length) = match &range {
        None => (Reply::ok(), size),
        Some(range) => (
            Reply::partial().header(
                "content-range",
                &format!("bytes {}-{}/{size}", range.start, range.end - 1),
            )?,
            range.end - range.start,
        ),
    };
    let reply = reply
        .header("etag", &etag)?
        .header("cache-control", &cache)?
        .header("content-type", &content_type)?
        .header("content-disposition", &content_disposition(disposition, &item.name))?
        .header("accept-ranges", "bytes")?
        .header("content-length", &length.to_string())?;
    if !with_body {
        return Ok(reply);
    }
    let stored = match &copy {
        Some(copy) => service.read_key(tenant, &copy.storage_key(), range).await?,
        None => service.read(tenant, &item, range).await?,
    };
    Ok(reply.stream(stored.content))
}

/// `Cache-Control` theo phiên bản trong URL và việc item có công khai không.
fn cache_control(item: &Item, version: Option<&str>) -> String {
    let current = version.is_some_and(|version| version == item.version_id.to_string());
    let public = Visibility::of(item) == Visibility::Public && item.trashed_at.is_none();
    match (current, public) {
        (true, true) => format!("public, max-age={LONG_CACHE}, immutable"),
        (true, false) => format!("private, max-age={LONG_CACHE}, immutable"),
        (false, true) => format!("public, max-age={SHORT_CACHE}, must-revalidate"),
        (false, false) => "private, no-cache".to_owned(),
    }
}

/// Khoảng byte client xin.
#[derive(Debug, PartialEq, Eq)]
enum Requested {
    /// Không xin khoảng (hay xin dạng không hỗ trợ — RFC 9110 cho phép trả cả nội dung).
    Whole,
    Part(Range<u64>),
    /// Khoảng nằm ngoài nội dung: 416.
    Unsatisfiable,
}

/// Đọc header `Range` (RFC 9110 §14), chỉ một khoảng; `If-Range` khác `etag` thì bỏ qua.
fn requested_range(
    range: Option<&str>,
    if_range: Option<&str>,
    etag: &str,
    size: u64,
) -> Requested {
    let Some(raw) = range else {
        return Requested::Whole;
    };
    if let Some(condition) = if_range
        && condition.trim() != etag
    {
        return Requested::Whole;
    }
    let Some(spec) = raw.trim().strip_prefix("bytes=") else {
        return Requested::Whole;
    };
    if spec.contains(',') {
        return Requested::Whole;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return Requested::Whole;
    };
    let parse = |text: &str| text.trim().parse::<u64>().ok();
    match (first.trim().is_empty(), parse(first), parse(last)) {
        // `bytes=-N`: N byte cuối. File rỗng thì không có byte nào để trả (RFC 9110 §14.1.2);
        // khoảng rỗng còn làm nơi lưu báo lỗi (D-149).
        (true, _, Some(suffix)) if suffix > 0 && size > 0 => {
            Requested::Part(size.saturating_sub(suffix)..size)
        }
        (true, _, _) => Requested::Unsatisfiable,
        (false, Some(start), _) if start >= size => Requested::Unsatisfiable,
        (false, Some(start), None) if last.trim().is_empty() => Requested::Part(start..size),
        (false, Some(start), Some(end)) if end >= start => {
            Requested::Part(start..end.saturating_add(1).min(size))
        }
        _ => Requested::Whole,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(value: &str, size: u64) -> Requested {
        requested_range(Some(value), None, "\"e\"", size)
    }

    #[test]
    fn doc_header_range() {
        assert_eq!(range("bytes=0-3", 10), Requested::Part(0..4));
        assert_eq!(range("bytes=4-", 10), Requested::Part(4..10));
        assert_eq!(range("bytes=-3", 10), Requested::Part(7..10));
        assert_eq!(range("bytes=-30", 10), Requested::Part(0..10));
        assert_eq!(range("bytes=5-100", 10), Requested::Part(5..10));
        assert_eq!(range("bytes=10-", 10), Requested::Unsatisfiable);
        assert_eq!(range("bytes=-0", 10), Requested::Unsatisfiable);
        // File rỗng: không khoảng nào thoả.
        assert_eq!(range("bytes=-5", 0), Requested::Unsatisfiable);
        assert_eq!(range("bytes=0-", 0), Requested::Unsatisfiable);
        assert_eq!(range("bytes=0-1,4-5", 10), Requested::Whole);
        assert_eq!(range("items=0-1", 10), Requested::Whole);
        assert_eq!(range("bytes=5-2", 10), Requested::Whole);
        assert_eq!(
            requested_range(Some("bytes=0-1"), Some("\"old\""), "\"e\"", 10),
            Requested::Whole
        );
    }
}

/// Thử phá header `Range` (D-20261123-property-fuzzing): khoảng trả về luôn nằm trong nội dung.
#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn khoang_tra_ve_luon_nam_trong_noi_dung(
            value in "bytes=[0-9 ]{0,22}-[0-9 ]{0,22}|bytes=\\PC{0,30}|\\PC{0,30}",
            size in prop_oneof![Just(0u64), 1u64..1_000, any::<u64>()],
        ) {
            // Chỉ giá trị header đọc được thành chữ (như `HeaderValue::to_str` trước đây).
            if !value.bytes().all(|byte| byte == b'\t' || (0x20..0x7f).contains(&byte)) {
                return Ok(());
            }
            if let Requested::Part(range) = requested_range(Some(&value), None, "\"e\"", size) {
                prop_assert!(range.start < range.end && range.end <= size, "{range:?} / {size}");
            }
        }
    }
}
