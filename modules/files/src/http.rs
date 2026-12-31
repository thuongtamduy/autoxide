//! Endpoint REST của module `files`, dưới `/api/v1/files`. Handler chỉ lấy dữ liệu vào,
//! gọi service và trả kết quả; mọi logic nằm ở service.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::NoStore;
use autoxide_kernel::http::{
    Headers, NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::http::{IsHead, StreamedDownload};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::tenancy::{OptionalTenant, TenantDirectory};
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::downloads::Download;
use crate::filter::{FileFilter, with_filter_errors};
use crate::range::{RangeRequest, Wanted};
use crate::service::{FileRecord, FileService};
use crate::uploads::http::UploadHttp;

pub(crate) fn routes(service: Arc<FileService>, tenants: TenantDirectory) -> Routes {
    let public = Arc::new(Public { service: service.clone(), tenants: tenants.clone() });
    routes![list_files, get_file, update_file, delete_file, download_file, get_download_url]
        .with_state(service.clone())
        .merge(routes![download_by_link].with_state(public.clone()))
        .merge(crate::share::http::routes(public.clone()))
        .merge(crate::public::http::routes(public))
        .merge(crate::variants::http::routes(service.clone()))
        .merge(crate::trash::routes(service.clone()))
        .merge(crate::scan::http::routes(service.clone()))
        .merge(crate::labels::http::routes(service.clone()))
        .merge(crate::usages::http::routes(service.clone()))
        .merge(crate::bulk::http::routes(service.clone()))
        .merge(crate::uploads::http::routes(Arc::new(UploadHttp { service, tenants })))
}

/// Thứ handler không đăng nhập (link tải, link chia sẻ) cần: service, và sổ khách để mở khách ghi trong token.
pub(crate) struct Public {
    pub service: Arc<FileService>,
    pub tenants: TenantDirectory,
}

/// Which content to download.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ContentQuery {
    /// A thumbnail of an image instead of the file itself: its size (longest side in pixels), one of those listed by
    /// `GET /api/v1/files/{id}/variants`.
    #[param(example = 256)]
    pub(crate) variant: Option<u32>,
}

/// A download address of a file.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct DownloadLinkQuery {
    /// The thumbnail size the address is for, as given in the address.
    variant: Option<u32>,
    /// The token that came with the address; send the URL exactly as given.
    token: String,
}

/// An address to download a file from without signing in, for a short time.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct DownloadUrlResponse {
    /// Send `GET` to this URL (with a `Range` header if you want part of the file) before `expires_at`. A signed URL
    /// of the storage, or of this API; it may be relative to this API (it starts with `/api/v1/`) when the server has
    /// no public URL set: then send it to the address you call.
    pub(crate) url: String,
    /// The URL stops working at this time; ask for a fresh one.
    pub(crate) expires_at: Timestamp,
}

/// Câu trả lời của một lần tải xuống: 304, 416, 206 hay 200; mọi câu trả lời có nội dung nhận `Range`.
pub(crate) fn reply(
    download: Option<Download>,
    matched: Option<String>,
    cache_control: &'static str,
    ranges: bool,
) -> Result<StreamedDownload, Error> {
    let Some(download) = download else {
        // Client đã có đúng bản này: lớp `not_modified` của kernel cũng trả 304 như vầy.
        let reply = StreamedDownload::not_modified().cache_control(cache_control);
        return Ok(match matched {
            Some(etag) => reply.etag(etag),
            None => reply,
        });
    };
    let served = download.served;
    let size = served.size;
    if download.wanted == Wanted::Unsatisfiable {
        let error = Error::new(
            autoxide_kernel::error::ErrorKind::RangeNotSatisfiable,
            "files.range_not_satisfiable",
            "The requested range is outside the content, which is {size} bytes long.",
        )
        .with_param("size", size);
        return Ok(StreamedDownload::range_not_satisfiable(error, size));
    }
    // `nosniff` và CSP có `sandbox` do chính `StreamedDownload` gắn (kể cả khi tắt lớp header bảo mật chung): trình
    // duyệt không đoán loại khác loại đã khai, file HTML tải lên không chạy được script. Không có nội dung (`HEAD`): chỉ header.
    let reply = match download.content {
        Some(content) => StreamedDownload::new(content, served.content_type, served.name),
        None => StreamedDownload::headers_only(served.content_type, served.name),
    };
    let reply = reply.etag(served.etag).cache_control(cache_control);
    // Link chia sẻ giới hạn lượt không nhận `Range`: không mời client tải tiếp từng đoạn.
    let reply = if ranges { reply.accept_ranges() } else { reply };
    Ok(match download.wanted {
        Wanted::Part { start, end } => reply.length(end - start).range(start, end, size),
        _ => reply.length(size),
    })
}

/// `If-None-Match` của request: closure cho service (ghi lại ETag khớp để 304 gửi lại đúng nó, RFC 9110 §15.4.5).
pub(crate) fn none_match<'a>(
    headers: &'a Headers,
    matched: &'a mut Option<String>,
) -> impl FnOnce(&str) -> bool + 'a {
    move |etag: &str| {
        let hit = autoxide_kernel::version::none_match(headers, etag);
        if hit {
            *matched = Some(etag.to_owned());
        }
        hit
    }
}

/// An uploaded file. The content is at `GET /api/v1/files/{id}/content`. Files are added with
/// `POST /api/v1/files/uploads`.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FileResponse {
    id: Uuid,
    /// File name given at upload.
    #[schema(example = "report.pdf")]
    name: String,
    /// Media type, read from the content when the upload completed (the declared one when the content has no
    /// recognizable signature, e.g. text).
    #[schema(example = "application/pdf")]
    content_type: String,
    /// Size in bytes.
    #[schema(example = 48213)]
    size: u64,
    /// Width of the image in pixels, as shown (after the rotation the camera asked for): with `height`, the room a page keeps
    /// for it. `null`, always together with `height`: not an image, a type the size is not read of (SVG, camera raw, JPEG XL), an
    /// unreadable image, or one stored before the server read sizes, until an hourly job has reached it.
    #[schema(example = 1600)]
    width: Option<u32>,
    /// Height of the image in pixels, as shown. See `width`.
    #[schema(example = 900)]
    height: Option<u32>,
    /// Words that stand for the picture where it cannot be seen (`alt` of an `<img>`). `null`: nobody wrote any.
    #[schema(example = "A blue teapot on a wooden table")]
    alt_text: Option<String>,
    /// Labels people put on the file, by name (`PATCH /api/v1/files/{id}/labels`).
    #[schema(example = json!(["product photo"]))]
    labels: Vec<String>,
    /// SHA-256 of the content, as 64 hex digits: check a download from `GET /api/v1/files/{id}/content` against it (a
    /// public, shared or signed address sends an image without its metadata, so other bytes).
    sha256: String,
    /// The user who uploaded the file; `null` when the system stored it for a record of another module, or their account was
    /// deleted and the file was kept because such a record holds it.
    owner_id: Option<Uuid>,
    /// Virus scan: `unscanned` (no scanner was set up at upload; downloadable), `pending_scan`
    /// (not downloadable yet), `clean`, `infected` (quarantined, never downloadable) or
    /// `scan_failed` (not downloadable; `files.manage` can scan it again).
    #[schema(example = "clean")]
    scan_status: String,
    /// What the scanner found (`infected`), or why the scan failed (`scan_failed`).
    #[schema(example = "Eicar-Test-Signature")]
    scan_threat: Option<String>,
    /// When the last scan ended.
    scanned_at: Option<Timestamp>,
    created_at: Timestamp,
    /// When the file last changed: renamed, described, labelled, made public or not, its scan result or its image size became
    /// known (its creation time if never). The `ETag` of the file is this version.
    updated_at: Timestamp,
    /// Version of the file (it changes with `updated_at`): the `ETag` of the REST responses. Send it back as `version`
    /// to the MCP tool `files.update_file`, or in `If-Match` in REST, to change the file only if nobody changed it since.
    #[schema(example = "1795132800000000")]
    version: String,
    /// When the file was made public (`PUT /api/v1/files/{id}/public`, which also gives its public address); `null`
    /// when it is not public. Its public address serves it only while `scan_status` is `clean` or `unscanned` and
    /// `withheld_at` is `null`.
    published_at: Option<Timestamp>,
    /// Since when the file is withheld from people who are not signed in, because a record it is attached to is hidden
    /// (for example after a complaint): its public address and share links answer `404` and no new ones can be made,
    /// until that record is shown again. `null`: not withheld.
    withheld_at: Option<Timestamp>,
    /// When the file is deleted for good on its own, content included (by an hourly job): set on some files the system made,
    /// such as an export; in the past on a file in the trash that is being erased with an account. `null`: it stays until someone deletes it.
    expires_at: Option<Timestamp>,
}

impl From<FileRecord> for FileResponse {
    fn from(file: FileRecord) -> Self {
        let owner_id = crate::service::owner_of(&file);
        let labels = crate::labels::labels_of(&file);
        let pixels = |side: Option<i64>| side.and_then(|side| u32::try_from(side).ok());
        FileResponse {
            id: file.id,
            name: file.name,
            content_type: file.content_type,
            size: u64::try_from(file.size).unwrap_or_default(),
            width: pixels(file.width),
            height: pixels(file.height),
            alt_text: file.alt_text,
            labels,
            sha256: file.sha256,
            owner_id,
            scan_status: file.scan_status,
            scan_threat: file.scan_threat,
            scanned_at: file.scanned_at,
            created_at: file.created_at,
            updated_at: file.updated_at,
            version: autoxide_kernel::version::text(file.updated_at),
            published_at: file.published_at,
            withheld_at: file.withheld_at,
            expires_at: file.expires_at,
        }
    }
}

/// Filter of the file list. Every filter given must match.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct FileListQuery {
    /// Only the files uploaded by this user. Anyone may pass their own id; another user's id needs `files.manage`.
    owner_id: Option<Uuid>,
    /// Search words: only files whose name has every word as the start of one of its words, ignoring case and
    /// accents (`bao cao` finds `Báo cáo 2026.pdf`). Best matches first (the words as whole words in the order
    /// typed, then as word starts in that order, then in any order), then by `order` within each group.
    #[param(example = "bao cao")]
    q: Option<String>,
    /// Only files of this media type: a full type (`application/pdf`) or a prefix ending in `/` or `/*`
    /// (`image/` for every image).
    #[param(example = "image/")]
    content_type: Option<String>,
    /// Only files created at or after this time (RFC 3339).
    created_from: Option<Timestamp>,
    /// Only files created at or before this time (RFC 3339).
    created_to: Option<Timestamp>,
    /// Only files with this virus scan state: `unscanned`, `pending_scan`, `clean`, `infected` or `scan_failed`.
    #[param(example = "clean")]
    scan_status: Option<String>,
    /// Only the files attached to this record of another module, `<module>.<kind>:<id>`, among the files you may see anyway.
    /// A record you may not see (the rule of `GET /api/v1/files/{id}/usages`) answers like one without files.
    #[param(example = "orders.order:0190a5b2-0000-7000-8000-000000000001")]
    attached_to: Option<String>,
    /// Only files that carry this label, ignoring case; the labels in use are at `GET /api/v1/files/labels`.
    #[param(example = "product photo")]
    label: Option<String>,
}

impl From<FileListQuery> for FileFilter {
    fn from(query: FileListQuery) -> Self {
        FileFilter {
            owner_id: query.owner_id,
            q: query.q,
            content_type: query.content_type,
            created_from: query.created_from,
            created_to: query.created_to,
            scan_status: query.scan_status,
            attached_to: query.attached_to,
            label: query.label,
        }
    }
}

/// List files.
///
/// Requires `files.upload` or `files.manage`. Your own files; with `files.manage`, every file of the tenant, and
/// `owner_id` narrows them to one uploader. Narrow further by name (`q`), media type, creation time, scan state, label
/// (`label`) and the record a file is attached to (`attached_to`).
/// Newest first unless `order=asc` (with `q`, best name matches first).
#[endpoint(
    get,
    path = "/",
    permission = ["files.upload", "files.manage"],
    operation_id = "list_files",
    params(FileListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of the files you may see.", body = Page<FileResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload` (or `files.manage` when `owner_id` is another user's); code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_files(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<FileListQuery>,
    Query(query): Query<PageQuery>,
) -> Result<Page<FileResponse>, Error> {
    // Quyền trước tham số trang: thiếu quyền là 403, không phải 422 (luật `permission-first` của xtask).
    if !principal.has(&crate::permissions::FILES_MANAGE) {
        principal.require(&crate::permissions::FILES_UPLOAD)?;
    }
    let filter = FileFilter::from(filter);
    let request = with_filter_errors(PageRequest::try_from(query), &filter)?;
    let page = service.list(&tenant, &principal, &filter, &request).await?;
    Ok(page.map(FileResponse::from))
}

/// Get the details of a file.
///
/// Requires `files.upload` for your own files, `files.manage` for anyone's.
#[endpoint(
    get,
    path = "/{id}",
    permission = ["files.upload", "files.manage"],
    operation_id = "get_file",
    params(("id" = Uuid, Path, description = "Id of the file.")),
    responses(
        (status = 200, description = "The file.", body = Data<FileResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see; code `files.file_not_found`.", body = Problem),
    )
)]
async fn get_file(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<FileResponse>, Error> {
    let file = service.get(&tenant, &principal, id).await?;
    Ok(Tagged { version: file.updated_at, data: file.into() })
}

/// Changes to a file; what is left out stays as it is.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateFileRequest {
    /// New file name, 1 to 255 characters, not `.` or `..`, without `/`, `\\`, control or invisible formatting characters (the same
    /// rule as at upload; surrounding spaces are removed). It becomes the name in `Content-Disposition` when the
    /// file is downloaded. The content and its type do not change.
    #[schema(example = "report-final.pdf")]
    name: Option<String>,
    /// Words that stand for the picture where it cannot be seen (`alt` of an `<img>`), at most 1000 characters on one line. One
    /// text, in the language of the site: a page in several languages keeps its own words with the record that shows the
    /// picture. `null`, or an empty text, removes it.
    #[serde(default, deserialize_with = "present")]
    #[validate(length(max = 4000))]
    #[schema(example = "A blue teapot on a wooden table")]
    alt_text: Option<Option<String>>,
}

/// Trường có mặt trong JSON: `null` thành `Some(None)` (xoá), vắng mặt thì `None` (nhờ `serde(default)`).
pub(crate) fn present<'de, D: serde::Deserializer<'de>>(
    value: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(value).map(Some)
}

/// Change the name or the alternative text of a file.
///
/// Requires `files.upload` for your own files, `files.manage` for anyone's (the same access as deleting). Send the
/// `ETag` you read in `If-Match` to avoid overwriting a change made meanwhile. Sending what the file already has changes
/// nothing. Emits `files.file_updated`. Labels have their own request, `PATCH /api/v1/files/{id}/labels`.
#[endpoint(
    patch,
    path = "/{id}",
    permission = ["files.upload", "files.manage"],
    operation_id = "update_file",
    params(("id" = Uuid, Path, description = "Id of the file."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the file since; otherwise `412`.")),
    request_body = UpdateFileRequest,
    responses(
        (status = 200, description = "The file after the change.", body = Data<FileResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see; code `files.file_not_found`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the file changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The name or the alternative text is invalid; see `errors`.", body = Problem),
    )
)]
async fn update_file(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateFileRequest>,
) -> Result<Tagged<FileResponse>, Error> {
    if !principal.has(&crate::permissions::FILES_MANAGE) {
        principal.require(&crate::permissions::FILES_UPLOAD)?;
    }
    let expected = if_match.expected()?;
    let changes = crate::edit::FileChanges { name: input.name, alt_text: input.alt_text };
    let file = service.update(&tenant, &principal, id, changes, expected).await?;
    Ok(Tagged { version: file.updated_at, data: file.into() })
}

/// Download the content of a file.
///
/// Requires `files.upload` for your own files, `files.manage` for anyone's. The response carries the file's
/// `Content-Type`, its size as `Content-Length`, and its name in `Content-Disposition` (always `attachment`). Ask for
/// part of it with a `Range: bytes=start-end` header (one range; `If-Range` supported): the answer is `206` with
/// `Content-Range`. `variant` gives a thumbnail of an image instead. When the server scans uploads for viruses, only
/// files whose `scan_status` is `clean` (or `unscanned`) can be downloaded. To download without this API in between
/// (straight from S3-compatible storage), get an address with `GET /api/v1/files/{id}/download-url`.
#[endpoint(
    get,
    path = "/{id}/content",
    permission = ["files.upload", "files.manage"],
    operation_id = "download_file",
    params(("id" = Uuid, Path, description = "Id of the file."), ContentQuery),
    responses(
        (status = 200, description = "The content, with the file's own `Content-Type`.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 206, description = "The part asked for with `Range`, described by `Content-Range`.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see (code `files.file_not_found`), or no thumbnail of this size (code `files.variant_not_found`).", body = Problem),
        (status = 409, description = "The file is not cleared by the virus scan: `files.scan_pending` (being scanned, try again shortly), `files.infected` (quarantined) or `files.scan_failed`.", body = Problem),
        (status = 416, description = "The range is outside the content; code `files.range_not_satisfiable`, `Content-Range: bytes */<size>`.", body = Problem),
    )
)]
async fn download_file(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<ContentQuery>,
    IsHead(head): IsHead,
    request_headers: Headers,
) -> Result<StreamedDownload, Error> {
    let range = RangeRequest::from_headers(&request_headers, head);
    let mut matched = None;
    let unchanged = none_match(&request_headers, &mut matched);
    let download =
        service.download(&tenant, &principal, id, query.variant, &range, unchanged).await?;
    reply(download, matched, "private, no-cache", true)
}

/// Get an address to download a file from without signing in.
///
/// Requires `files.upload` for your own files, `files.manage` for anyone's. The address works for a short time
/// (`AUTOXIDE_FILES_DOWNLOAD_LINK_SECONDS`, 5 minutes by default) for whoever holds it: use it for a browser download,
/// an `<img>` or a video player. Where files are kept on S3-compatible storage it is a signed URL of the storage (the
/// download does not go through this API); on disk it leads to `GET /api/v1/files/{id}/download`. Either way it takes
/// `Range` and answers with the file's type and name as `attachment`. Whoever holds the address needs no access to the
/// file, so an image comes without its metadata (EXIF, XMP, IPTC: they may tell where it was taken) and, unless it had
/// none, through this API; for the exact bytes uploaded use `GET /api/v1/files/{id}/content`. `variant` gives the address of a thumbnail.
#[endpoint(
    get,
    path = "/{id}/download-url",
    permission = ["files.upload", "files.manage"],
    operation_id = "get_download_url",
    params(("id" = Uuid, Path, description = "Id of the file."), ContentQuery),
    responses(
        (status = 200, description = "The address.", body = Data<DownloadUrlResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see (code `files.file_not_found`), or no thumbnail of this size (code `files.variant_not_found`).", body = Problem),
        (status = 409, description = "The file is not cleared by the virus scan: `files.scan_pending`, `files.infected` or `files.scan_failed`; or it is an image whose metadata cannot be removed: `files.location_not_removable`.", body = Problem),
    )
)]
async fn get_download_url(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<ContentQuery>,
) -> Result<NoStore<Data<DownloadUrlResponse>>, Error> {
    let link = service.download_url(&tenant, &principal, id, query.variant).await?;
    // Địa chỉ mang quyền tải: không cache, lớp idempotency không giữ lại.
    Ok(NoStore(Data { data: DownloadUrlResponse { url: link.url, expires_at: link.expires_at } }))
}

/// Download a file through a download address.
///
/// No sign-in: the `token` in the address is the permission, like a presigned S3 URL. Only addresses given by
/// `GET /api/v1/files/{id}/download-url` lead here (when files are kept on disk); send the URL exactly as given. Takes
/// `Range` (`206`) like `GET /api/v1/files/{id}/content`. An image comes without its metadata (location, camera), with
/// the size and `ETag` of that copy.
#[endpoint(
    get,
    path = "/{id}/download",
    public,
    operation_id = "download_file_by_link",
    params(("id" = Uuid, Path, description = "Id of the file."), DownloadLinkQuery),
    responses(
        (status = 200, description = "The content, with the file's own `Content-Type`.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 206, description = "The part asked for with `Range`, described by `Content-Range`.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 403, description = "The address is wrong (code `files.download_link_invalid`) or expired (code `files.download_link_expired`): get a fresh one.", body = Problem),
        (status = 404, description = "The file was deleted (code `files.file_not_found`) or the thumbnail is gone (code `files.variant_not_found`).", body = Problem),
        (status = 409, description = "The file is not cleared by the virus scan: `files.scan_pending`, `files.infected` or `files.scan_failed`; or it is an image whose metadata cannot be removed: `files.location_not_removable`.", body = Problem),
        (status = 416, description = "The range is outside the content; code `files.range_not_satisfiable`.", body = Problem),
    )
)]
async fn download_by_link(
    State(public): State<Arc<Public>>,
    OptionalTenant(request): OptionalTenant,
    Path(id): Path<Uuid>,
    Query(query): Query<DownloadLinkQuery>,
    IsHead(head): IsHead,
    request_headers: Headers,
) -> Result<StreamedDownload, Error> {
    // Khách là khách ghi trong token (link mở từ đâu cũng đúng khách); token sai dạng hay nêu khách không có: như sai.
    let reason = &crate::downloads::DOWNLOAD_LINK_REASON;
    let resolved =
        public.tenants.resolve_link_token(reason, request.as_ref(), &query.token).await?;
    let (tenant, raw) = resolved.ok_or_else(|| crate::downloads::link_invalid(id))?;
    let range = RangeRequest::from_headers(&request_headers, head);
    let mut matched = None;
    let unchanged = none_match(&request_headers, &mut matched);
    let download =
        public.service.download_by_link(&tenant, id, query.variant, raw, &range, unchanged);
    let download = download.await?;
    // Ai có link cũng tải được: bản trong cache dùng chung (proxy) không được giữ.
    reply(download, matched, "private, no-cache", true)
}

/// Move a file to the trash.
///
/// The file leaves the list and cannot be downloaded; restore it (`POST /api/v1/files/{id}/restore`)
/// until the daily purge deletes it for good, content included, `AUTOXIDE_TRASH_RETENTION_DAYS`
/// days later (30 by default). It still counts against the storage quota until then. Requires
/// `files.upload` for your own files, `files.manage` for anyone's.
#[endpoint(
    delete,
    path = "/{id}",
    permission = ["files.upload", "files.manage"],
    operation_id = "delete_file",
    params(("id" = Uuid, Path, description = "Id of the file.")),
    responses(
        (status = 204, description = "Moved to the trash."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see (or it is already in the trash); code `files.file_not_found`.", body = Problem),
        (status = 409, description = "A record of a module must keep the file, whoever asks; code `files.file_kept`; `GET /files/{id}/usages` names the record to those who may see it. Or the file is quarantined (a virus was found) and only `files.manage` can delete it; code `files.quarantined`.", body = Problem),
    )
)]
async fn delete_file(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    service.delete(&tenant, &principal, id).await?;
    Ok(NoContent)
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
