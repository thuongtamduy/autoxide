//! Endpoint REST và tool MCP của file công khai: đánh dấu / thôi ở `/api/v1/files/{id}/public`, tải không đăng nhập ở
//! `/api/v1/files/public/{token}`. Handler chỉ lấy dữ liệu vào, gọi service (`public.rs`) và trả kết quả.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Headers, NoContent, NoStore, Path, PublicCache, Query, Routes, Schema, State, endpoint,
};
use autoxide_kernel::http::{IsHead, StreamedDownload};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{PUBLIC_FILE_REASON, Publication, address_token, public_file_not_found};
use crate::http::{ContentQuery, Public, none_match, reply};
use crate::permissions::{FILES_MANAGE, FILES_SHARE, FILES_SHARE_PERMANENT, FILES_UPLOAD};
use crate::range::RangeRequest;
use crate::service::FileService;
use crate::tools::FileId;

pub(crate) fn routes(public: Arc<Public>) -> Routes {
    // Không `no_index()`: file được người có quyền chủ động công khai để website hiển thị (ảnh sản phẩm, ảnh bài);
    // chặn lập chỉ mục làm hỏng SEO ảnh.
    routes![publish_file, unpublish_file, download_public_file].with_state(public)
}

/// Whether a file is public, and its public address.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicFileResponse {
    file_id: Uuid,
    /// Whether anyone may download the file at `url` without signing in.
    public: bool,
    /// The file's public address: the same every time the file is made public, so it can be stored and embedded
    /// (`<img src>`). Add `?variant=<size>` for a thumbnail of an image. It may be relative to this API (it starts
    /// with `/api/v1/`) when the server has no public URL set. `null` when the file is not public.
    url: Option<String>,
    /// When the file was made public; `null` when it is not.
    published_at: Option<Timestamp>,
}

impl From<Publication> for PublicFileResponse {
    fn from(publication: Publication) -> Self {
        PublicFileResponse {
            file_id: publication.file.id,
            public: publication.file.published_at.is_some(),
            url: publication.url,
            published_at: publication.file.published_at,
        }
    }
}

/// Make a file public.
///
/// Anyone may then download it at its public address (`url`, answered here) without signing in, for embedding on a
/// website (profile pictures, menu icons, product images). An image is served there without its metadata, which may tell
/// where it was taken; an image it cannot be removed from is refused. The address stays the same when the file is made public
/// again, so store it. Requires `files.share` and `files.share_permanent` (as for a permanent share link), and seeing
/// the file (`files.upload` for your own, `files.manage` for anyone's). Only files cleared by the virus scan can be
/// made public, and not one hidden with a record it is attached to (`withheld_at` of the file). Moving the file to the
/// trash or a virus found in it ends it, and so may the module whose record holds it (the record was deleted). Making a public file public again
/// changes nothing. Emits `files.file_published`.
#[endpoint(
    put,
    path = "/{id}/public",
    permission = "files.share_permanent",
    operation_id = "publish_file",
    params(("id" = Uuid, Path, description = "Id of the file.")),
    responses(
        (status = 200, description = "The file is public; `url` is its public address.", body = Data<PublicFileResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.share`, `files.share_permanent` or `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see; code `files.file_not_found`.", body = Problem),
        (status = 409, description = "The file is not cleared by the virus scan: `files.scan_pending`, `files.infected` or `files.scan_failed`; or it is hidden with a record it is attached to: `files.file_withheld`; or it is an image whose metadata cannot be removed: `files.location_not_removable`.", body = Problem),
    )
)]
async fn publish_file(
    State(public): State<Arc<Public>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<PublicFileResponse>, Error> {
    let publication = public.service.publish(&tenant, &principal, id).await?;
    Ok(Data { data: publication.into() })
}

/// Stop a file being public.
///
/// Its public address answers `404` at once (a CDN in front of this API may keep a copy for up to
/// `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS`). Anyone who may see the file (`files.upload` for your own, `files.manage` for
/// anyone's) can do it. A file that is not public changes nothing. Emits `files.file_unpublished`.
#[endpoint(
    delete,
    path = "/{id}/public",
    permission = ["files.upload", "files.manage"],
    operation_id = "unpublish_file",
    params(("id" = Uuid, Path, description = "Id of the file.")),
    responses(
        (status = 204, description = "The file is not public."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see; code `files.file_not_found`.", body = Problem),
    )
)]
async fn unpublish_file(
    State(public): State<Arc<Public>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    public.service.unpublish(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// Download a public file.
///
/// No sign-in: the file was made public with `PUT /api/v1/files/{id}/public`, which gives this address (send it exactly
/// as given). The answer depends on the address alone, so browsers and CDNs may cache it (`Cache-Control: public`,
/// `ETag` / `If-None-Match` → `304`, `HEAD`). The whole file is always sent (`Range` is ignored; a CDN serves parts
/// from its copy). Raster images (PNG, JPEG, GIF, WebP, AVIF) and thumbnails are sent `inline`; any other type, SVG
/// and HTML included, as `attachment` (an `<img src>` still shows an SVG). An image comes without its metadata (EXIF,
/// XMP, IPTC, comments: they may tell where it was taken), same pixels, rotation and colours; its size and `ETag` are
/// those of this copy, not of the original. Always with `X-Content-Type-Options:
/// nosniff` and a sandboxing `Content-Security-Policy`. A file that is not public, hidden with its record, in the trash, deleted, of another
/// tenant or not cleared by the virus scan answers `404` alike, with `Cache-Control: no-store` (a file made public
/// shows at once); a CDN may keep serving its copy of a file that stopped being public for up to
/// `AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS` (plus 5 minutes while it revalidates).
#[endpoint(
    get,
    path = "/public/{token}",
    public,
    operation_id = "download_public_file",
    params(("token" = String, Path, description = "The end of the public address."), ContentQuery),
    responses(
        (status = 200, description = "The content, with the file's own `Content-Type`.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 304, description = "`If-None-Match` matches: you already have this content."),
        (status = 404, description = "No public file at this address (code `files.public_file_not_found`), or no thumbnail of this size (code `files.variant_not_found`).", body = Problem),
    )
)]
async fn download_public_file(
    State(public): State<Arc<Public>>,
    Path(token): Path<String>,
    Query(query): Query<ContentQuery>,
    IsHead(head): IsHead,
    request_headers: Headers,
) -> Result<PublicCache<StreamedDownload>, NoStore<Error>> {
    // Lỗi (404 là chính) mang `no-store`: không có `Cache-Control` thì cache dùng chung được phép tự đoán hạn giữ 404
    // (RFC 9111 §4.2.2), file vừa công khai sẽ "mất" một lúc. Không dùng hạn ngắn kiểu `max-age=60`: trả 404 chỉ tốn
    // một lần tra khoá chính, còn file vừa công khai phải hiện ngay.
    serve_public(&public, &token, query.variant, head, &request_headers).await.map_err(NoStore)
}

/// Thân của [`download_public_file`]; lỗi trả nguyên để handler gắn `no-store`.
async fn serve_public(
    public: &Public,
    token: &str,
    variant: Option<u32>,
    head: bool,
    request_headers: &Headers,
) -> Result<PublicCache<StreamedDownload>, Error> {
    // Khách CHỈ lấy từ token, không từ request (tên miền, header `Autoxide-Tenant`, credential, `Origin`): câu trả lời
    // chỉ phụ thuộc URL, nên cache dùng chung (CDN, khoá theo URL) không bao giờ trả bản của khách này cho request kia.
    // Token không tiền tố là khách mặc định. Token sai dạng, nêu khách không có / không phục vụ: như không công khai.
    let (tenant, raw) = public
        .tenants
        .resolve_link_token(&PUBLIC_FILE_REASON, None, token)
        .await?
        .ok_or_else(public_file_not_found)?;
    let id = Uuid::try_parse(raw).map_err(|_| public_file_not_found())?;
    // Mỗi file đúng một địa chỉ (dạng UUID chuẩn; khách mặc định không tiền tố), như `public_url_of`: không có bản sao
    // dưới cách viết khác mà thôi công khai / xoá cache CDN bỏ sót.
    if address_token(tenant.id(), id) != token {
        return Err(public_file_not_found());
    }
    let file = public.service.addressed(&tenant, id).await?.ok_or_else(public_file_not_found)?;
    // Không nhận `Range`: câu trả lời luôn là cả file (200 / 304), không có 206 / 416 mang `Cache-Control: public` mà
    // cache dùng chung giữ nhầm cho mọi người xem.
    let range = RangeRequest { head, ..RangeRequest::default() };
    let mut matched = None;
    let unchanged = none_match(request_headers, &mut matched);
    let download =
        public.service.download_public(&tenant, file, variant, &range, unchanged).await?;
    let inline =
        download.as_ref().is_some_and(|download| shown_inline(&download.served.content_type));
    let reply = reply(download, matched, "public, no-cache", false)?;
    let reply = if inline { reply.inline() } else { reply };
    // `public, no-cache`: lớp cache của kernel đổi thành chính sách CDN đã cấu hình; trình duyệt luôn hỏi lại (rẻ nhờ
    // `ETag` / 304), nên thôi công khai có hiệu lực ngay với trình duyệt.
    Ok(PublicCache::revalidate(reply))
}

/// Loại hiển thị thẳng trong trình duyệt (`inline`) ở địa chỉ công khai: chỉ ảnh raster mà loại đã được xác nhận bằng
/// chữ ký nội dung lúc tải lên (`sniff.rs`) và không chạy được script. SVG, HTML, XML, PDF… gửi `attachment`: mở thẳng
/// địa chỉ thì tải về chứ không hiển thị dưới origin của API (dù CSP `sandbox` đã chặn script, không dựa vào một lớp).
/// `<img src>` không xét `Content-Disposition`, nên icon SVG vẫn hiện trên website.
fn shown_inline(content_type: &str) -> bool {
    let essence = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    matches!(
        essence.as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif"
    )
}

pub(crate) fn tools(service: &Arc<FileService>) -> Vec<Tool> {
    let (publish, unpublish) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "publish_file",
            "Make a file public: anyone may download it at the returned `url` without signing in (for images on \
             a website). Images are served without their metadata (location, camera); one it cannot be removed from \
             is refused (`files.location_not_removable`). The address stays the same when made public again. Needs `files.share`, \
             `files.share_permanent` and seeing the file (`files.upload` for your own, `files.manage` for \
             anyone's); the file must be cleared by the virus scan and not hidden with a record it is attached to \
             (`files.file_withheld`).",
            move |tenant: TenantContext, principal: Principal, input: FileId| {
                let service = publish.clone();
                async move {
                    let publication = service.publish(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(PublicFileResponse::from(publication))
                }
            },
        )
        .idempotent()
        .requires(FILES_SHARE_PERMANENT)
        .also_requires(FILES_SHARE),
        Tool::new(
            "unpublish_file",
            "Stop a file being public: its public address answers 404 at once. Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: FileId| {
                let service = unpublish.clone();
                async move {
                    let file = service.unpublish(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(PublicFileResponse::from(Publication { file, url: None }))
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
    ]
}
