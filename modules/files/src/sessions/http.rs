//! Endpoint REST của upload session, dưới `/api/v1/files/upload-sessions`. Handler chỉ lấy dữ liệu vào, gọi
//! service (`sessions.rs`) và trả kết quả.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem, Saved};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::http::{Upload, UploadFailure};
use autoxide_kernel::unstable::storage::ByteStream;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{NewSession, SessionState};
use crate::entity::PartRow;
use crate::http::FileResponse;
use crate::service::FileService;
use crate::uploads::Completed;

/// Đường của phần trong module, cho `BodyLimit` (khớp `path` của `put_upload_part`).
pub(crate) const PART_PATH: &str = "/upload-sessions/{id}/parts/{number}";

/// A file to upload in parts.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartUploadSessionRequest {
    /// File name, 1 to 255 characters, without `/` or `\`.
    #[schema(example = "video.mp4")]
    pub(crate) name: String,
    /// Media type of the file.
    #[schema(example = "video/mp4")]
    pub(crate) content_type: String,
    /// Exact size of the whole file in bytes.
    #[schema(example = 734003200)]
    pub(crate) size: u64,
    /// Size of each part in bytes; the last part holds the rest. Omit for the server's choice (8 MiB, or more
    /// when the file would have over 10000 parts).
    #[schema(example = 8388608)]
    pub(crate) part_size: Option<u64>,
    /// SHA-256 of the whole file, as 64 hex digits; when given, it is checked when you complete the session.
    pub(crate) sha256: Option<String>,
}

impl From<StartUploadSessionRequest> for NewSession {
    fn from(request: StartUploadSessionRequest) -> Self {
        NewSession {
            name: request.name,
            content_type: request.content_type,
            size: request.size,
            part_size: request.part_size,
            sha256: request.sha256,
        }
    }
}

/// An upload session: where an upload in parts stands.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UploadSessionResponse {
    /// Id of the session.
    id: Uuid,
    /// Name of the file it becomes.
    #[schema(example = "video.mp4")]
    name: String,
    /// Media type of the file it becomes.
    #[schema(example = "video/mp4")]
    content_type: String,
    /// Size of the whole file in bytes.
    #[schema(example = 734003200)]
    size: u64,
    /// Size of each part in bytes; the last part holds the rest.
    #[schema(example = 8388608)]
    part_size: u64,
    /// Number of parts, numbered from 1.
    #[schema(example = 88)]
    part_count: u64,
    /// SHA-256 of the whole file declared at the start, if any.
    sha256: Option<String>,
    /// `pending` (takes parts) or `completed` (the file exists: `file_id`).
    #[schema(example = "pending")]
    status: String,
    /// The file the session became once completed.
    file_id: Option<Uuid>,
    /// Number of parts received so far; list them with `GET /api/v1/files/upload-sessions/{id}/parts`.
    #[schema(example = 40)]
    received_parts: u64,
    /// Bytes received so far.
    #[schema(example = 335544320)]
    received_bytes: u64,
    created_at: Timestamp,
    /// The session and its parts are removed if no part arrives before this time (every part moves it later).
    expires_at: Timestamp,
}

impl From<SessionState> for UploadSessionResponse {
    fn from(state: SessionState) -> Self {
        let session = state.session;
        let unsigned = |value: i64| u64::try_from(value).unwrap_or_default();
        UploadSessionResponse {
            id: session.id,
            name: session.name,
            content_type: session.content_type,
            size: unsigned(session.size),
            part_size: unsigned(session.part_size),
            part_count: unsigned(session.part_count),
            sha256: session.sha256,
            status: session.status,
            file_id: session.file_id,
            received_parts: state.received_parts,
            received_bytes: state.received_bytes,
            created_at: session.created_at,
            expires_at: session.expires_at,
        }
    }
}

/// A part received.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UploadPartResponse {
    /// Number of the part, from 1.
    #[schema(example = 1)]
    number: u64,
    /// Size in bytes.
    #[schema(example = 8388608)]
    size: u64,
    /// SHA-256 of the part, as 64 hex digits.
    sha256: String,
    /// When it was received.
    received_at: Timestamp,
}

impl From<PartRow> for UploadPartResponse {
    fn from(part: PartRow) -> Self {
        UploadPartResponse {
            number: u64::try_from(part.number).unwrap_or_default(),
            size: u64::try_from(part.size).unwrap_or_default(),
            sha256: part.sha256,
            received_at: part.created_at,
        }
    }
}

/// Checksum of a part.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct UploadPartQuery {
    /// SHA-256 of this part's content, as 64 hex digits.
    #[param(example = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")]
    sha256: String,
}

/// Start an upload in parts.
///
/// Requires `files.upload`. For large files and unreliable networks, whether files are stored on disk or on S3:
/// send the parts with `PUT /api/v1/files/upload-sessions/{id}/parts/{number}` (in any order, several at once if
/// you like), ask what arrived with `GET /api/v1/files/upload-sessions/{id}` after a cut, then
/// `POST /api/v1/files/upload-sessions/{id}/complete`. The tenant's storage quota is checked now and again on
/// completion. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/upload-sessions",
    permission = "files.upload",
    operation_id = "start_upload_session",
    request_body = StartUploadSessionRequest,
    responses(
        (status = 201, description = "The session. `Location` is its address.", body = Data<UploadSessionResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload` (code `permission_denied`), or the tenant's storage quota has no room for the file (code `limit_exceeded`).", body = Problem),
        (status = 422, description = "The name, type, size, part size or SHA-256 is invalid; see `errors` (all problems at once).", body = Problem),
    )
)]
async fn start_upload_session(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(request): ValidJson<StartUploadSessionRequest>,
) -> Result<Created<UploadSessionResponse>, Error> {
    let state = service.start_session(&tenant, &principal, request.into()).await?;
    let id = state.session.id;
    Ok(Created::new(format!("/files/upload-sessions/{id}"), state.into()))
}

/// Get an upload session: how much has arrived.
///
/// Requires `files.upload` for your own sessions, `files.manage` for anyone's. After a cut, compare
/// `received_parts` with `part_count`, and list the parts to see which numbers are missing.
#[endpoint(
    get,
    path = "/upload-sessions/{id}",
    permission = ["files.upload", "files.manage"],
    operation_id = "get_upload_session",
    params(("id" = Uuid, Path, description = "Id of the upload session.")),
    responses(
        (status = 200, description = "The session.", body = Data<UploadSessionResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No upload session of yours has this id (it may have expired and been removed); code `files.upload_session_not_found`.", body = Problem),
    )
)]
async fn get_upload_session(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<UploadSessionResponse>, Error> {
    Ok(Data { data: service.session(&tenant, &principal, id).await?.into() })
}

/// List the parts received by an upload session.
///
/// Requires `files.upload` for your own sessions, `files.manage` for anyone's. In part order unless `order=desc`.
#[endpoint(
    get,
    path = "/upload-sessions/{id}/parts",
    permission = ["files.upload", "files.manage"],
    operation_id = "list_upload_parts",
    params(("id" = Uuid, Path, description = "Id of the upload session."), NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the parts received.", body = Page<UploadPartResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No upload session of yours has this id; code `files.upload_session_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_upload_parts(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<NaturalOrderPageQuery>,
) -> Result<Page<UploadPartResponse>, Error> {
    // Quyền trước tham số trang: thiếu quyền là 403, không phải 422 (luật `permission-first` của xtask).
    principal
        .require_any(&[&crate::permissions::FILES_UPLOAD, &crate::permissions::FILES_MANAGE])?;
    let page = service.parts(&tenant, &principal, id, &PageRequest::try_from(query)?).await?;
    Ok(page.map(UploadPartResponse::from))
}

/// Send one part of an upload session.
///
/// Requires `files.upload` for your own sessions, `files.manage` for anyone's. Send the raw bytes of the part as
/// the body (any `Content-Type`) and their SHA-256 in `sha256`. Every part but the last is exactly `part_size`
/// bytes. Sending a part again replaces it, so retrying after a cut is safe; parts may be sent in any order and
/// several at once. Each part received keeps the session alive (`expires_at`).
#[endpoint(
    put,
    path = "/upload-sessions/{id}/parts/{number}",
    permission = ["files.upload", "files.manage"],
    operation_id = "put_upload_part",
    params(
        ("id" = Uuid, Path, description = "Id of the upload session."),
        ("number" = u64, Path, description = "Number of the part, from 1 to `part_count`."),
        UploadPartQuery,
    ),
    request_body(
        content = Vec<u8>,
        content_type = "application/octet-stream",
        description = "The bytes of the part.",
    ),
    responses(
        (status = 200, description = "Received.", body = Data<UploadPartResponse>),
        (status = 400, description = "The body was cut off before the whole part arrived; code `files.upload_interrupted`. Send the part again.", body = Problem),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No upload session of yours has this id; code `files.upload_session_not_found`.", body = Problem),
        (status = 409, description = "The session is completed (code `files.upload_session_completed`) or expired (code `files.upload_session_expired`).", body = Problem),
        (status = 413, description = "The body is larger than the largest part this server takes; code `files.part_too_large` (or `payload_too_large` when `Content-Length` already says so).", body = Problem),
        (status = 422, description = "The number or SHA-256 is invalid (see `errors`), or the bytes do not have this part's size or SHA-256 (code `files.part_mismatch`; the part was not kept).", body = Problem),
    )
)]
async fn put_upload_part(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, number)): Path<(Uuid, u64)>,
    Query(query): Query<UploadPartQuery>,
    upload: Upload,
) -> Result<Data<UploadPartResponse>, Error> {
    let max = service.sessions.part_max_bytes;
    let content: ByteStream = upload.into_stream(move |failure| match failure {
        UploadFailure::TooLarge => Error::new(
            autoxide_kernel::error::ErrorKind::PayloadTooLarge,
            "files.part_too_large",
            "The part is larger than {max} bytes, the largest part this server accepts.",
        )
        .with_param("max", max),
        _ => Error::bad_request(
            "files.upload_interrupted",
            "The upload was cut off before the whole file arrived. Send it again.",
        ),
    });
    let part = service.put_part(&tenant, &principal, id, number, &query.sha256, content).await?;
    Ok(Data { data: part.into() })
}

/// Complete an upload session: put the parts together into the file.
///
/// Requires `files.upload` for your own sessions, `files.manage` for anyone's. Every part must have arrived. The
/// file is created like `POST /api/v1/files` (same checks, storage quota, event). Calling it again after it
/// succeeded returns the same file with `200`.
#[endpoint(
    post,
    path = "/upload-sessions/{id}/complete",
    permission = ["files.upload", "files.manage"],
    operation_id = "complete_upload_session",
    params(("id" = Uuid, Path, description = "Id of the upload session.")),
    responses(
        (status = 200, description = "Already completed: the same file.", body = Data<FileResponse>),
        (status = 201, description = "The file was created.", body = Data<FileResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload` (code `permission_denied`), or the tenant's storage quota has no room for the file (code `limit_exceeded`).", body = Problem),
        (status = 404, description = "No upload session of yours has this id (code `files.upload_session_not_found`), or its file was deleted since (code `files.file_not_found`).", body = Problem),
        (status = 409, description = "Parts are missing (code `files.upload_session_incomplete`, the message names the first), a part was sent again meanwhile (code `files.upload_session_changed`), or the session expired (code `files.upload_session_expired`).", body = Problem),
        (status = 422, description = "The parts put together do not have the SHA-256 declared at the start; code `files.upload_session_mismatch`.", body = Problem),
    )
)]
async fn complete_upload_session(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Saved<FileResponse>, Error> {
    Ok(match service.complete_session(&tenant, &principal, id).await? {
        Completed::Created(file) => {
            Saved::Created(Created::new(format!("/files/{}", file.id), FileResponse::from(file)))
        }
        Completed::Existing(file) => Saved::Existing(FileResponse::from(file)),
    })
}

/// Cancel an upload session.
///
/// Requires `files.upload` for your own sessions, `files.manage` for anyone's. The parts received are removed.
#[endpoint(
    delete,
    path = "/upload-sessions/{id}",
    permission = ["files.upload", "files.manage"],
    operation_id = "cancel_upload_session",
    params(("id" = Uuid, Path, description = "Id of the upload session.")),
    responses(
        (status = 204, description = "Cancelled."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No upload session of yours has this id; code `files.upload_session_not_found`.", body = Problem),
        (status = 409, description = "The session is completed: delete its file instead; code `files.upload_session_completed`.", body = Problem),
    )
)]
async fn cancel_upload_session(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    service.cancel_session(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// Route của upload session, ghép vào `routes![…]` của module (`crate::http::routes`).
pub(crate) fn routes(service: Arc<FileService>) -> autoxide_kernel::http::Routes {
    autoxide_kernel::routes![
        start_upload_session,
        get_upload_session,
        list_upload_parts,
        put_upload_part,
        complete_upload_session,
        cancel_upload_session
    ]
    .with_state(service)
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
