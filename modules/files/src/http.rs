//! Endpoint REST của module `files`, dưới `/api/v1/files`. Handler chỉ lấy dữ liệu vào,
//! gọi service và trả kết quả; mọi logic nằm ở service.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Headers, NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::http::{IsHead, NoStore, StreamedDownload};
use autoxide_kernel::unstable::tenancy::{OptionalTenant, TenantDirectory};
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
        .merge(crate::share::http::routes(public))
        .merge(crate::variants::http::routes(service.clone()))
        .merge(crate::trash::routes(service.clone()))
        .merge(crate::scan::http::routes(service.clone()))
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
    variant: Option<u32>,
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
    /// SHA-256 of the content, as 64 hex digits: check a download against it.
    sha256: String,
    /// The user who uploaded the file; `null` when their account was deleted and the file was kept because a record
    /// of another module holds it.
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
    /// When the file last changed: renamed, or its scan result changed (its creation time if never). The `ETag` of the
    /// file is this version.
    updated_at: Timestamp,
}

impl From<FileRecord> for FileResponse {
    fn from(file: FileRecord) -> Self {
        let owner_id = crate::service::owner_of(&file);
        FileResponse {
            id: file.id,
            name: file.name,
            content_type: file.content_type,
            size: u64::try_from(file.size).unwrap_or_default(),
            sha256: file.sha256,
            owner_id,
            scan_status: file.scan_status,
            scan_threat: file.scan_threat,
            scanned_at: file.scanned_at,
            created_at: file.created_at,
            updated_at: file.updated_at,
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
    /// Only the files attached to this record of another module, `<module>.<kind>:<id>`. Among the files you may
    /// see anyway: the record gives no access.
    #[param(example = "orders.order:0190a5b2-0000-7000-8000-000000000001")]
    attached_to: Option<String>,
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
        }
    }
}

/// List files.
///
/// Requires `files.upload` or `files.manage`. Your own files; with `files.manage`, every file of the tenant, and
/// `owner_id` narrows them to one uploader. Narrow further by name (`q`), media type, creation time, scan state and
/// the record a file is attached to (`attached_to`).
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
        (status = 200, description = "The file.", body = Data<FileResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when renaming it."))),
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

/// Changes to a file.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateFileRequest {
    /// New file name, 1 to 255 characters, without `/`, `\\`, control or invisible formatting characters (the same
    /// rule as at upload; surrounding spaces are removed). It becomes the name in `Content-Disposition` when the
    /// file is downloaded. The content and its type do not change.
    #[schema(example = "report-final.pdf")]
    name: String,
}

/// Rename a file.
///
/// Requires `files.upload` for your own files, `files.manage` for anyone's (the same access as deleting). Send the
/// `ETag` you read in `If-Match` to avoid overwriting a rename made meanwhile. Renaming to the current name changes
/// nothing. Emits `files.file_updated`.
#[endpoint(
    patch,
    path = "/{id}",
    permission = ["files.upload", "files.manage"],
    operation_id = "update_file",
    params(("id" = Uuid, Path, description = "Id of the file."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the rename is made only if nobody changed the file since; otherwise `412`.")),
    request_body = UpdateFileRequest,
    responses(
        (status = 200, description = "The file after the change.", body = Data<FileResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see; code `files.file_not_found`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the file changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The name is invalid; see `errors`.", body = Problem),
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
    let file = service.rename(&tenant, &principal, id, &input.name, expected).await?;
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
/// `Range` and answers with the file's type and name as `attachment`. `variant` gives the address of a thumbnail.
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
        (status = 409, description = "The file is not cleared by the virus scan: `files.scan_pending`, `files.infected` or `files.scan_failed`.", body = Problem),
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
/// `Range` (`206`) like `GET /api/v1/files/{id}/content`.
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
        (status = 409, description = "The file is not cleared by the virus scan: `files.scan_pending`, `files.infected` or `files.scan_failed`.", body = Problem),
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
        (status = 409, description = "The file is quarantined (a virus was found) and only `files.manage` can delete it; code `files.quarantined`.", body = Problem),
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
mod tests {
    use super::*;
    use autoxide_kernel::time::Duration;
    use autoxide_kernel::unstable::storage::Storage as _;
    use autoxide_testkit::TestResponse;
    use autoxide_testkit::http::StatusCode;
    use autoxide_testkit::{TestApp, TestDatabase, TestRequest};
    use futures_util::StreamExt as _;
    use serde_json::Value;

    /// `ada`: người dùng có `files.upload`; `nobody`: không có permission nào. File lưu trên
    /// đĩa, trong một thư mục tạm riêng; tối đa 64 byte, chỉ `text/*`.
    async fn app(test: &TestDatabase) -> TestApp {
        let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
        TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
            .setting("AUTOXIDE_FILES_MAX_BYTES", "64")
            .setting("AUTOXIDE_FILES_ALLOWED_TYPES", "text/*")
            .user("ada", 0xada, &["files.upload"])
            .user("nobody", 0xb0b, &[])
            .module(crate::module())
            .build()
            .await
            .unwrap()
    }

    /// Chạy hết job (xoá nội dung tạm của lượt đã xong…).
    async fn drain(app: &TestApp) {
        while app.run_jobs().await.unwrap() > 0 {}
    }

    async fn send(request: TestRequest<'_>) -> (StatusCode, TestResponse, Vec<u8>) {
        let answer = request.send().await.unwrap();
        let body = answer.body().to_vec();
        (answer.status_code(), answer, body)
    }

    /// Tải một file lên qua luồng chung (bắt đầu → PUT tới đích → hoàn tất) với token `token`; trả trạng thái và thân
    /// của lần hoàn tất (hay của bước đầu tiên hỏng).
    async fn upload_as(
        app: &TestApp,
        token: &str,
        name: &str,
        content_type: &str,
        body: &[u8],
    ) -> (StatusCode, Value) {
        crate::testing::upload_http(app, token, name, content_type, body).await
    }

    async fn upload(
        app: &TestApp,
        name: &str,
        content_type: &str,
        body: &[u8],
    ) -> (StatusCode, Value) {
        upload_as(app, "ada", name, content_type, body).await
    }

    fn json(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).unwrap()
    }

    #[tokio::test]
    async fn tai_len_roi_tai_xuong_qua_api() {
        TestDatabase::run(async |test| {
            let app = app(test).await;

            let (status, body) = upload(&app, "báo.txt", "text/plain", b"hello").await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let file = body["data"]["file"].clone();
            assert_eq!((file["name"].as_str(), file["size"].as_u64()), (Some("báo.txt"), Some(5)));

            let id = file["id"].as_str().unwrap();
            let request = app.get(&format!("/api/v1/files/{id}/content")).token("ada");
            let (status, headers, content) = send(request).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(content, b"hello");
            assert_eq!(headers.header("content-type"), "text/plain");
            assert_eq!(headers.header("content-length"), "5");
            assert_eq!(headers.header("x-content-type-options"), "nosniff");
            assert_eq!(
                headers.header("content-security-policy"),
                autoxide_kernel::unstable::http::API_CSP
            );
            let disposition = headers.header("content-disposition");
            assert!(disposition.ends_with("filename*=UTF-8''b%C3%A1o.txt"), "{disposition}");

            // Danh sách file của chính mình có file vừa tải lên.
            let (status, _, body) = send(app.get("/api/v1/files").token("ada")).await;
            assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
            assert_eq!(json(&body)["data"][0]["id"].as_str(), Some(id));

            // Tải lại với `If-None-Match` đúng bản đang có: 304, không gửi lại nội dung.
            assert_eq!(headers.header("cache-control"), "private, no-cache");
            let etag = headers.header("etag").to_owned();
            assert!(!etag.is_empty());
            let request = app
                .get(&format!("/api/v1/files/{id}/content"))
                .token("ada")
                .header("if-none-match", &etag);
            let (status, headers, content) = send(request).await;
            assert_eq!((status, content.len()), (StatusCode::NOT_MODIFIED, 0));
            // 304 gửi lại `ETag` và `Cache-Control` như bản 200 (RFC 9110 §15.4.5).
            assert_eq!(headers.header("etag"), etag);
            assert_eq!(headers.header("cache-control"), "private, no-cache");

            // Người không có permission.
            let request = app.get(&format!("/api/v1/files/{id}")).token("nobody");
            assert_eq!(send(request).await.0, StatusCode::FORBIDDEN);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn file_qua_lon_hay_sai_loai_bi_tu_choi() {
        TestDatabase::run(async |test| {
            let app = app(test).await;
            let start = |body: Value| app.post("/api/v1/files/uploads").token("ada").json(body);
            // Quá cỡ, loại không nhận, tên sai: báo một lần, mọi lỗi.
            let bad = serde_json::json!({"name": "", "content_type": "application/pdf", "size": 65, "sha256": "1"});
            let answer = start(bad).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
            let fields: Vec<String> = answer.json()["errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|error| error["field"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(fields, ["name", "content_type", "size", "sha256"]);
            // Người không có permission.
            let ok = serde_json::json!({"name": "a.txt", "content_type": "text/plain", "size": 1});
            let answer = app.post("/api/v1/files/uploads").token("nobody").json(ok).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::FORBIDDEN);
            // Khai chữ mà gửi chương trình: loại thật không nhận, lượt hỏng.
            let (status, body) = upload(&app, "a.txt", "text/plain", &[b"\x7fELF\x02\x01\x01".as_slice(), &[0; 50]].concat()).await;
            assert_eq!((status, body["code"].as_str()), (StatusCode::UNSUPPORTED_MEDIA_TYPE, Some("files.type_not_allowed")), "{body}");
        })
        .await
        .unwrap();
    }

    #[test]
    fn ten_file_trong_content_disposition() {
        assert_eq!(
            autoxide_kernel::unstable::http::content_disposition(
                autoxide_kernel::http::Disposition::Attachment,
                "báo cáo \"Q1\".pdf"
            ),
            "attachment; filename=\"b_o c_o _Q1_.pdf\"; \
             filename*=UTF-8''b%C3%A1o%20c%C3%A1o%20%22Q1%22.pdf"
        );
    }

    /// file của khách nằm dưới tiền tố của khách ở nơi lưu (`tenants/<id>/files/…`);
    /// người của khách khác không thấy; job dọn mồ côi (chạy trên mọi database) không xoá nhầm nội
    /// dung còn dòng ở database của đúng khách.
    #[tokio::test]
    async fn khoa_file_co_tien_to_khach_va_khong_ro_ri() {
        TestDatabase::run(async |test| {
            let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
            let app = TestApp::builder(test)
                .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
                .tenant("a")
                .tenant_dedicated("b")
                .user_in("a", "ada", 0xada, &["files.upload", "files.manage"])
                .user_in("b", "bob", 0xb0b, &["files.upload", "files.manage"])
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let marker = "MARKER-files-a";
            let (status, body) =
                upload_as(&app, "ada", &format!("{marker}.txt"), "text/plain", b"secret of a")
                    .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let id = body["data"]["id"].as_str().unwrap().to_owned();
            drain(&app).await;

            let a = app.tenant("a").await.unwrap();
            let shared = app.api::<dyn autoxide_kernel::unstable::storage::Storage>().unwrap();
            let key = format!("tenants/{}/files/{id}", a.id().as_uuid());
            assert!(shared.get(&key).await.unwrap().is_some(), "content under the tenant's prefix");
            assert!(shared.get(&format!("files/{id}")).await.unwrap().is_none());

            let seeded = [("id", id.clone())];
            let violations =
                autoxide_testkit::leak_check(&app, "bob", marker, &seeded).await.unwrap();
            assert_eq!(violations, Vec::<String>::new());
            let (status, _, _) =
                send(app.get(&format!("/api/v1/files/{id}/content")).token("bob")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);

            // Một ngày sau: job dọn (ở mọi database) giữ nội dung còn dòng, xoá nội dung mồ côi.
            let orphan = format!("tenants/{}/files/{}", a.id().as_uuid(), Uuid::now_v7());
            let stream = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"x"))]).boxed();
            shared.put(&orphan, stream).await.unwrap();
            let service = FileService::new(
                shared.clone(),
                autoxide_kernel::event::Outbox::standalone("files", crate::events::all()),
                crate::config::Limits { max_bytes: 64, allowed_types: None },
            );
            let later = Timestamp::now() + Duration::from_hours(25);
            let removed = service.clean_orphans(app.registry(), later).await.unwrap();
            assert_eq!(removed, 1);
            assert!(shared.get(&key).await.unwrap().is_some());
            assert!(shared.get(&orphan).await.unwrap().is_none());
        })
        .await
        .unwrap();
    }

    /// placement có nơi lưu riêng (`autoxide placement storage`): file của khách trên đó
    /// nằm ở nơi lưu riêng, không ở nơi lưu chung; đọc lại được. Job dọn mồ côi quét cả nơi lưu riêng
    /// và ở mỗi nơi chỉ xét khách đang lưu file ở đó (bản sao còn sót ở nơi lưu chung để nguyên).
    #[tokio::test]
    async fn so_ben_xu_ly_theo_noi_luu_that_cua_khach() {
        use autoxide_kernel::privacy::DataProcessors as _;
        use autoxide_kernel::unstable::storage::{S3Location, Storage, StorageLocation};
        TestDatabase::run(async |test| {
            let root = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
            let app = TestApp::builder(test)
                .setting("AUTOXIDE_FILES_DIR", root.join("shared").to_str().unwrap())
                .tenant("a")
                .tenant_dedicated("b")
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let shared = app.api::<dyn Storage>().unwrap();
            let processors = crate::processors::FileProcessors::new(shared);
            let of = async |slug: &str| {
                let tenant = app.tenant(slug).await.unwrap();
                processors
                    .processors(&tenant)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|item| (item.name, item.country))
                    .collect::<Vec<_>>()
            };
            // Kho chung trên ổ đĩa của máy chủ: không có bên nhận.
            assert!(of("a").await.is_empty());
            // Placement của `b` lưu ở Amazon S3 (dù placement đặt ở đâu): bên nhận là Amazon S3, nước Mỹ.
            let amazon = StorageLocation::S3(S3Location::new("acme-files", "us-east-1"));
            app.set_placement_storage("b", Some(amazon), true).await.unwrap();
            assert_eq!(
                of("b").await,
                [("Amazon S3 (us-east-1)".to_owned(), Some("US".to_owned()))]
            );
            assert!(of("a").await.is_empty(), "the shared store is unchanged");
            // Đổi sang dịch vụ S3-compatible trong nước: bên nhận khác (tên, vùng, nước) — khai báo cũ hết hiệu lực.
            let local_cloud = StorageLocation::S3(
                S3Location::new("acme-files", "hn-1")
                    .endpoint(Some("https://key:pw@s3.cloud.example.vn".to_owned()))
                    .country(Some("VN".to_owned())),
            );
            app.set_placement_storage("b", Some(local_cloud), true).await.unwrap();
            assert_eq!(
                of("b").await,
                [("s3.cloud.example.vn (hn-1)".to_owned(), Some("VN".to_owned()))]
            );
            // Ổ đĩa riêng của placement: không có bên nhận.
            let disk =
                StorageLocation::Local { dir: root.join("own").to_str().unwrap().to_owned() };
            app.set_placement_storage("b", Some(disk), true).await.unwrap();
            assert!(of("b").await.is_empty());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn placement_co_noi_luu_rieng() {
        TestDatabase::run(async |test| {
            let root = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
            let (dir, own_dir) = (root.join("shared"), root.join("own"));
            let app = TestApp::builder(test)
                .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
                .tenant("a")
                .tenant_dedicated("b")
                .user_in("a", "ada", 0xada, &["files.upload", "files.manage"])
                .user_in("b", "bob", 0xb0b, &["files.upload", "files.manage"])
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let location = autoxide_kernel::unstable::storage::StorageLocation::Local {
                dir: own_dir.to_str().unwrap().to_owned(),
            };
            // `b` đã nằm trên placement `b` (chưa có file nào): đổi nơi lưu cần `force`.
            let error = app.set_placement_storage("b", Some(location.clone()), false).await;
            assert_eq!(error.unwrap_err().code(), "tenant_placement_storage_in_use");
            app.set_placement_storage("b", Some(location), true).await.unwrap();

            let (status, body) = upload_as(&app, "bob", "x.txt", "text/plain", b"of b").await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let id = body["data"]["id"].as_str().unwrap().to_owned();
            let (status, body) = upload_as(&app, "ada", "x.txt", "text/plain", b"of a").await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let a_id = body["data"]["id"].as_str().unwrap().to_owned();
            drain(&app).await;

            let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
            let shared = app.api::<dyn autoxide_kernel::unstable::storage::Storage>().unwrap();
            let own = crate::store::ObjectStorage::open(&crate::config::Backend::Local {
                dir: own_dir.clone(),
            })
            .unwrap();
            let key = format!("tenants/{}/files/{id}", b.id());
            assert!(own.get(&key).await.unwrap().is_some(), "in the placement's own storage");
            assert!(shared.get(&key).await.unwrap().is_none());
            assert!(
                shared.get(&format!("tenants/{}/files/{a_id}", a.id())).await.unwrap().is_some()
            );
            let (status, _, body) =
                send(app.get(&format!("/api/v1/files/{id}/content")).token("bob")).await;
            assert_eq!((status, body.as_slice()), (StatusCode::OK, b"of b".as_slice()));

            // Mồ côi ở nơi lưu riêng (của `b`) và ở nơi lưu chung (của `a`): bị xoá. Khoá của `b` ở
            // nơi lưu chung (`b` không lưu ở đó): để nguyên.
            let put = async |storage: &dyn autoxide_kernel::unstable::storage::Storage,
                             key: String| {
                let stream =
                    futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"x"))]).boxed();
                storage.put(&key, stream).await.unwrap()
            };
            let orphan_own = format!("tenants/{}/files/{}", b.id(), Uuid::now_v7());
            let orphan_shared = format!("tenants/{}/files/{}", a.id(), Uuid::now_v7());
            let stray = format!("tenants/{}/files/{}", b.id(), Uuid::now_v7());
            put(&own, orphan_own.clone()).await;
            put(&*shared, orphan_shared.clone()).await;
            put(&*shared, stray.clone()).await;
            let service = FileService::new(
                shared.clone(),
                autoxide_kernel::event::Outbox::standalone("files", crate::events::all()),
                crate::config::Limits { max_bytes: 64, allowed_types: None },
            );
            let later = Timestamp::now() + Duration::from_hours(25);
            assert_eq!(service.clean_orphans(app.registry(), later).await.unwrap(), 2);
            assert!(own.get(&orphan_own).await.unwrap().is_none());
            assert!(own.get(&key).await.unwrap().is_some());
            assert!(shared.get(&orphan_shared).await.unwrap().is_none());
            assert!(shared.get(&stray).await.unwrap().is_some());
        })
        .await
        .unwrap();
    }
}
