//! Endpoint REST của lượt tải lên, dưới `/api/v1/files/uploads`. Handler chỉ lấy dữ liệu vào, gọi service
//! (`uploads.rs`) và trả kết quả.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::tenancy::{OptionalTenant, TenantDirectory};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::http::{Upload, UploadFailure};
use autoxide_kernel::unstable::response::WithStatus;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{LINK_REASON, PartTarget, StartUpload, Target, UploadState, as_u64};
use crate::entity::{PartRow, UPLOAD_COMPLETED};
use crate::http::FileResponse;
use crate::service::FileService;

/// Thứ handler của lượt tải lên cần: service, và sổ khách để mở khách ghi trong token của link tải về máy chủ.
pub(crate) struct UploadHttp {
    pub service: Arc<FileService>,
    pub tenants: TenantDirectory,
}

/// A file to upload.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartUploadRequest {
    /// File name, 1 to 255 characters, without `/` or `\`. Given back on download.
    #[schema(example = "report.pdf")]
    pub(crate) name: String,
    /// Media type of the file. The server reads the real type from the content when you complete the upload: it
    /// must be in the same group (`image/…`, `application/…`) and allowed here, or the upload fails.
    #[schema(example = "application/pdf")]
    pub(crate) content_type: String,
    /// Exact size of the file in bytes.
    #[schema(example = 48213)]
    pub(crate) size: u64,
    /// SHA-256 of the file, as 64 hex digits; when given, it is checked when you complete the upload (and S3
    /// refuses other content outright).
    pub(crate) sha256: Option<String>,
}

impl From<StartUploadRequest> for StartUpload {
    fn from(request: StartUploadRequest) -> Self {
        StartUpload {
            name: request.name,
            content_type: request.content_type,
            size: request.size,
            sha256: request.sha256,
        }
    }
}

/// Where and how to send content: send exactly this method, URL and headers, the body being the bytes, before
/// `expires_at`. The same whether files are kept on disk or on S3-compatible storage.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UploadTarget {
    /// HTTP method to send the bytes with.
    #[schema(example = "PUT")]
    method: String,
    /// URL to send the bytes to: a signed URL of the storage, or of this API. It may be relative to this API (it
    /// starts with `/api/v1/`) when the server has no public URL set; then send it to the address you call.
    url: String,
    /// Headers to send with the bytes, exactly as given (a signature may cover them).
    #[schema(example = json!({"content-length": "48213", "content-type": "application/pdf"}))]
    headers: BTreeMap<String, String>,
    /// The URL stops working at this time; get a fresh one with `GET /api/v1/files/uploads/{id}/parts`.
    expires_at: Timestamp,
}

impl From<Target> for UploadTarget {
    fn from(target: Target) -> Self {
        UploadTarget {
            method: target.method,
            url: target.url,
            headers: target.headers.into_iter().collect(),
            expires_at: target.expires_at,
        }
    }
}

/// An upload: a file on its way in.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UploadResponse {
    /// Id of the upload; also the id of the file it becomes.
    id: Uuid,
    /// Name of the file it becomes.
    #[schema(example = "report.pdf")]
    name: String,
    /// Media type declared at the start.
    #[schema(example = "application/pdf")]
    content_type: String,
    /// Size of the file in bytes.
    #[schema(example = 48213)]
    size: u64,
    /// SHA-256 declared at the start, if any.
    sha256: Option<String>,
    /// Size of each part in bytes (the last part holds the rest); the whole size when `part_count` is 1.
    #[schema(example = 48213)]
    part_size: u64,
    /// Number of parts, numbered from 1. One part: send the file to `target`; more: get each part's address with
    /// `GET /api/v1/files/uploads/{id}/parts`.
    #[schema(example = 1)]
    part_count: u64,
    /// `pending` (takes content), `completing` (being checked and stored), `completed` (the file is `file`) or
    /// `failed` (see `error`; its content was removed).
    #[schema(example = "pending")]
    status: String,
    /// Where to send the whole file, when it goes in one part. Only in the answer that starts the upload.
    target: Option<UploadTarget>,
    /// The file the upload became, once completed (absent if it was deleted since, or is not yours to see).
    file: Option<FileResponse>,
    /// `code` of the problem that made the upload fail: `files.upload_mismatch`, `files.part_mismatch`,
    /// `files.type_mismatch`, `files.type_not_allowed`, `files.upload_incomplete` or `files.upload_failed` (the
    /// storage kept failing).
    error: Option<String>,
    created_at: Timestamp,
    /// `pending`: the upload and what was sent are removed if not completed by this time. `completing`: the time by
    /// which it ends. `completed` / `failed`: when it ended.
    expires_at: Timestamp,
}

impl From<UploadState> for UploadResponse {
    fn from(state: UploadState) -> Self {
        let upload = state.upload;
        UploadResponse {
            id: upload.id,
            name: upload.name,
            content_type: upload.content_type,
            size: as_u64(upload.size),
            sha256: upload.sha256,
            part_size: as_u64(upload.part_size),
            part_count: as_u64(upload.part_count),
            status: upload.status,
            target: state.target.map(UploadTarget::from),
            file: state.file.map(FileResponse::from),
            error: upload.error,
            created_at: upload.created_at,
            expires_at: upload.expires_at,
        }
    }
}

/// One part of an upload and where to send it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UploadPartResponse {
    /// Number of the part, from 1.
    #[schema(example = 1)]
    number: u64,
    /// Exact size of the part in bytes.
    #[schema(example = 8388608)]
    size: u64,
    /// The part has arrived (with the right size). Sending it again replaces it.
    received: bool,
    /// Where to send the part; a fresh address each time you ask.
    target: UploadTarget,
}

impl From<PartTarget> for UploadPartResponse {
    fn from(part: PartTarget) -> Self {
        UploadPartResponse {
            number: part.number,
            size: part.size,
            received: part.received,
            target: part.target.into(),
        }
    }
}

/// A part received by this server.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ReceivedPartResponse {
    /// Number of the part, from 1.
    #[schema(example = 1)]
    number: u64,
    /// Size in bytes.
    #[schema(example = 8388608)]
    size: u64,
    /// SHA-256 of the part, as 64 hex digits.
    sha256: String,
}

impl From<PartRow> for ReceivedPartResponse {
    fn from(part: PartRow) -> Self {
        ReceivedPartResponse {
            number: as_u64(part.number),
            size: as_u64(part.size),
            sha256: part.sha256,
        }
    }
}

/// The signature of an upload address.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct UploadLinkQuery {
    /// The token that came with the address; send the URL exactly as given.
    token: String,
}

/// Start an upload.
///
/// Requires `files.upload`. The only way to upload a file, whether files are kept on disk or on S3-compatible
/// storage (S3, R2…): give the name, type, exact size (and SHA-256 if you have it); the answer says where to send
/// the bytes. A file of up to `part_size` bytes goes in one request to `target`; a larger one in `part_count` parts,
/// each to its own address from `GET /api/v1/files/uploads/{id}/parts`. Then call
/// `POST /api/v1/files/uploads/{id}/complete`. From now on the upload holds its size in the tenant's storage quota,
/// until it completes, is cancelled, expires or fails. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/uploads",
    permission = "files.upload",
    operation_id = "start_upload",
    request_body = StartUploadRequest,
    responses(
        (status = 201, description = "The upload, with `target` when it goes in one part. `Location` is the upload.", body = Data<UploadResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload` (code `permission_denied`), or the tenant's storage quota has no room for the file (code `limit_exceeded`).", body = Problem),
        (status = 422, description = "The name, type, size or SHA-256 is invalid, or the type is not allowed here; see `errors` (all problems at once).", body = Problem),
    )
)]
async fn start_upload(
    State(http): State<Arc<UploadHttp>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(request): ValidJson<StartUploadRequest>,
) -> Result<Created<UploadResponse>, Error> {
    let state = http.service.start_upload(&tenant, &principal, request.into()).await?;
    let id = state.upload.id;
    Ok(Created::new(format!("/files/uploads/{id}"), state.into()))
}

/// Get an upload.
///
/// Requires `files.upload` for your own uploads, `files.manage` for anyone's. After `complete` answered `202`,
/// poll this until `status` is `completed` (the file is `file`) or `failed` (see `error`).
#[endpoint(
    get,
    path = "/uploads/{id}",
    permission = ["files.upload", "files.manage"],
    operation_id = "get_upload",
    params(("id" = Uuid, Path, description = "Id of the upload.")),
    responses(
        (status = 200, description = "The upload.", body = Data<UploadResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No upload of yours has this id; code `files.upload_not_found`.", body = Problem),
    )
)]
async fn get_upload(
    State(http): State<Arc<UploadHttp>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<UploadResponse>, Error> {
    let state = http.service.upload_state(&tenant, &principal, id).await?;
    Ok(Data { data: state.into() })
}

/// List where to send each part of an upload.
///
/// Requires `files.upload` for your own uploads, `files.manage` for anyone's. One page of the parts by number
/// (ascending unless `order=desc`), each with a fresh address and whether it has arrived: use it to send a large
/// file in parts (in any order, several at once if you like), to resume after a cut, and to get new addresses when
/// old ones expire. Works for a one-part upload too.
#[endpoint(
    get,
    path = "/uploads/{id}/parts",
    permission = ["files.upload", "files.manage"],
    operation_id = "list_upload_parts",
    params(("id" = Uuid, Path, description = "Id of the upload."), NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of parts.", body = Page<UploadPartResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No upload of yours has this id; code `files.upload_not_found`.", body = Problem),
        (status = 409, description = "The upload takes no more content: it is being completed (code `files.upload_completing`), completed (code `files.upload_completed`), failed (code `files.upload_failed`) or expired (code `files.upload_expired`).", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_upload_parts(
    State(http): State<Arc<UploadHttp>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<NaturalOrderPageQuery>,
) -> Result<Page<UploadPartResponse>, Error> {
    let page: PageRequest = query.try_into()?;
    let parts = http.service.part_targets(&tenant, &principal, id, &page).await?;
    Ok(parts.map(UploadPartResponse::from))
}

/// Send one part of an upload to this server.
///
/// No sign-in: the `token` in the address is the permission, like a presigned S3 URL. Only addresses given by
/// `POST /api/v1/files/uploads` or `GET /api/v1/files/uploads/{id}/parts` lead here (when files are kept on disk);
/// send the URL and headers exactly as given. The body must be exactly the part's size. Sending a part again
/// replaces it.
#[endpoint(
    put,
    path = "/uploads/{id}/parts/{number}",
    public,
    operation_id = "put_upload_part",
    params(
        ("id" = Uuid, Path, description = "Id of the upload."),
        ("number" = u64, Path, description = "Number of the part, from 1."),
        UploadLinkQuery,
    ),
    request_body(
        content = Vec<u8>,
        content_type = "application/octet-stream",
        description = "The bytes of the part.",
    ),
    responses(
        (status = 200, description = "Received.", body = Data<ReceivedPartResponse>),
        (status = 400, description = "The body was cut off before the whole part arrived; code `files.upload_interrupted`. Send the part again.", body = Problem),
        (status = 403, description = "The address is wrong (code `files.upload_link_invalid`) or expired (code `files.upload_link_expired`): get a fresh one with `GET /api/v1/files/uploads/{id}/parts`. Or the tenant is read-only (code `tenant_read_only`).", body = Problem),
        (status = 409, description = "The upload takes no more content: it is being completed (code `files.upload_completing`), completed (code `files.upload_completed`), failed (code `files.upload_failed`) or expired (code `files.upload_expired`).", body = Problem),
        (status = 413, description = "The body is larger than the largest part this server takes; code `files.part_too_large` (or `payload_too_large` when `Content-Length` already says so).", body = Problem),
        (status = 422, description = "The bytes do not have this part's size; code `files.part_mismatch` (the part was not kept).", body = Problem),
        (status = 503, description = "The body arrived slower than 1 KiB per second, or took longer than an address stays valid (code `request_body_too_slow`): send the part again.", body = Problem),
    )
)]
async fn put_upload_part(
    State(http): State<Arc<UploadHttp>>,
    OptionalTenant(request): OptionalTenant,
    Path((id, number)): Path<(Uuid, u64)>,
    Query(query): Query<UploadLinkQuery>,
    upload: Upload,
) -> Result<Data<ReceivedPartResponse>, Error> {
    // Khách là khách ghi trong token (link mở từ đâu cũng đúng khách); token sai dạng hay nêu khách không có: như sai.
    let resolved =
        http.tenants.resolve_link_token(&LINK_REASON, request.as_ref(), &query.token).await?;
    let (tenant, raw) = resolved.ok_or_else(|| super::links::link_invalid(id))?;
    let max = http.service.max_part_bytes();
    let content: ByteStream =
        upload.for_tenant(&tenant).into_stream(move |failure| match failure {
            UploadFailure::TooLarge => Error::new(
                autoxide_kernel::error::ErrorKind::PayloadTooLarge,
                "files.part_too_large",
                "The part is larger than {max} bytes, the largest part this server accepts.",
            )
            .with_param("max", max),
            _ => Error::bad_request(
                "files.upload_interrupted",
                "The upload was cut off before the whole part arrived. Send it again.",
            ),
        });
    let linked = http.service.linked_upload(&tenant, id, number, raw).await?;
    // Khách lấy từ token không qua chốt "khách chỉ đọc" của request: kiểm ở đây, sau chữ ký, trước khi ghi. `for_tenant` ở
    // trên kiểm lại sau mảnh cuối: khách có thể bị khoá trong lúc nội dung đang tới.
    http.tenants.ensure_writable(&tenant)?;
    let part = http.service.receive_part(&tenant, linked, number, content).await?;
    Ok(Data { data: part.into() })
}

/// Complete an upload: check it and create the file.
///
/// Requires `files.upload` for your own uploads, `files.manage` for anyone's. Everything must have arrived. The
/// server reads the content back: its size and SHA-256 (if declared) must match, and its real type (read from the
/// bytes) must be allowed and in the same group as the declared one — the file keeps the real type. A one-part
/// upload is done in this call: `200` with `status` `completed` and the `file` (created like any file: event, virus
/// scan, quota). A larger one is put together in the background: `202` with `status` `completing`; poll
/// `GET /api/v1/files/uploads/{id}`. Calling it again answers the same way, without doing it twice.
#[endpoint(
    post,
    path = "/uploads/{id}/complete",
    permission = ["files.upload", "files.manage"],
    operation_id = "complete_upload",
    params(("id" = Uuid, Path, description = "Id of the upload.")),
    responses(
        (status = 200, description = "Completed: `file` is the file.", body = Data<UploadResponse>),
        (status = 202, description = "Being completed in the background; poll the upload.", body = Data<UploadResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No upload of yours has this id; code `files.upload_not_found`.", body = Problem),
        (status = 409, description = "Content is missing (code `files.upload_incomplete`, the message names the first missing part), the upload expired (code `files.upload_expired`), or it failed earlier (code `files.upload_failed`).", body = Problem),
        (status = 415, description = "The real type of the content is not allowed here; code `files.type_not_allowed`. The upload failed.", body = Problem),
        (status = 422, description = "A part has the wrong size (code `files.part_mismatch`: send it again, then complete again); or the content does not match the declared size or SHA-256 (code `files.upload_mismatch`) or type (code `files.type_mismatch`) — the upload failed and its content was removed.", body = Problem),
    )
)]
async fn complete_upload(
    State(http): State<Arc<UploadHttp>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<WithStatus, Error> {
    let state = http.service.complete_upload(&tenant, &principal, id).await?;
    let status = if state.upload.status == UPLOAD_COMPLETED { 200 } else { 202 };
    Ok(WithStatus::data(status, &UploadResponse::from(state)))
}

/// Cancel an upload.
///
/// Requires `files.upload` for your own uploads, `files.manage` for anyone's. What was sent is removed and the
/// quota it held is given back.
#[endpoint(
    delete,
    path = "/uploads/{id}",
    permission = ["files.upload", "files.manage"],
    operation_id = "cancel_upload",
    params(("id" = Uuid, Path, description = "Id of the upload.")),
    responses(
        (status = 204, description = "Cancelled."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No upload of yours has this id; code `files.upload_not_found`.", body = Problem),
        (status = 409, description = "The upload is being completed (code `files.upload_completing`) or completed (code `files.upload_completed`; delete its file instead).", body = Problem),
    )
)]
async fn cancel_upload(
    State(http): State<Arc<UploadHttp>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    http.service.cancel_upload(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// Route của lượt tải lên, ghép vào `routes![…]` của module (`crate::http::routes`).
pub(crate) fn routes(http: Arc<UploadHttp>) -> autoxide_kernel::http::Routes {
    // Một phần gửi về máy chủ nhận tới cỡ phần lớn nhất có thể, thay cho giới hạn chung của request JSON.
    let part = usize::try_from(http.service.max_part_bytes()).unwrap_or(usize::MAX);
    let parts: autoxide_kernel::http::Routes<Arc<UploadHttp>> =
        autoxide_kernel::routes![put_upload_part];
    autoxide_kernel::routes![
        start_upload,
        get_upload,
        list_upload_parts,
        complete_upload,
        cancel_upload
    ]
    // Mạng chậm: nội dung đang chảy thì không bị cắt ở hạn chung của request. Trần là hạn của địa chỉ gửi.
    .merge(parts.body_limit(part).slow_body(http.service.uploads.link_ttl))
    .with_state(http)
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
