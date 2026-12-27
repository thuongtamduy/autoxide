//! Endpoint và tool MCP của quét virus, dưới `/api/v1/files`: khu cách ly và quét lại — cùng service (`scan.rs`),
//! cùng permission `files.manage`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Accepted, AcceptedAt, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::FileResponse;
use crate::permissions::FILES_MANAGE;
use crate::service::FileService;
use crate::tools::FileId;

pub(crate) fn routes(service: Arc<FileService>) -> Routes {
    routes![list_quarantined_files, scan_file, rescan_files].with_state(service)
}

/// List the quarantined files.
///
/// Files of every user in which the virus scanner found a threat (`scan_status` = `infected`,
/// the threat in `scan_threat`), newest first unless `order=asc`, including files already in
/// the trash. Nobody can download them, and only `files.manage` can delete them:
/// `DELETE /api/v1/files/{id}`, or `DELETE /api/v1/files/trash/{id}` for one in the trash.
/// Requires `files.manage`.
#[endpoint(
    get,
    path = "/quarantine",
    permission = "files.manage",
    operation_id = "list_quarantined_files",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of quarantined files.", body = Page<FileResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.manage`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_quarantined_files(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<FileResponse>, Error> {
    // Quyền trước tham số trang: thiếu quyền là 403, không phải 422.
    principal.require(&FILES_MANAGE)?;
    let page = service.quarantine(&tenant, &principal, &PageRequest::try_from(query)?).await?;
    Ok(page.map(FileResponse::from))
}

/// Scan a file for viruses again.
///
/// The file goes back to `pending_scan` (it cannot be downloaded meanwhile) and is scanned in the
/// background; follow it with `GET /api/v1/files/{id}`. For a file whose scan failed, a file
/// uploaded before the scanner was set up (`unscanned`), or to check again with newer virus
/// signatures. Requires `files.manage`.
#[endpoint(
    post,
    path = "/{id}/scan",
    permission = "files.manage",
    operation_id = "scan_file",
    params(("id" = Uuid, Path, description = "Id of the file.")),
    responses(
        (status = 202, description = "Accepted: the file, now `pending_scan`. `Location` is the file.", body = autoxide_kernel::response::Data<FileResponse>, headers(("Location" = String, description = "The file to follow."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id (or it is in the trash); code `files.file_not_found`.", body = Problem),
        (status = 409, description = "No virus scanner is configured; code `files.scan_unavailable`.", body = Problem),
    )
)]
async fn scan_file(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<AcceptedAt<FileResponse>, Error> {
    let file = service.rescan(&tenant, &principal, id).await?;
    Ok(AcceptedAt::new(format!("/files/{id}"), file.into()))
}

/// Which files to scan again.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RescanFilesRequest {
    /// Every file with one of these virus scan states is scanned again: `unscanned` (uploaded before a scanner was
    /// set up), `scan_failed`, `clean` (to check with newer virus signatures) or `infected`.
    #[schema(example = json!(["unscanned", "scan_failed"]))]
    scan_status: Vec<String>,
}

/// The scan states whose files are being scanned again.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RescanFilesResponse {
    /// The states taken on, sorted, without duplicates.
    #[schema(example = json!(["scan_failed", "unscanned"]))]
    scan_status: Vec<String>,
}

/// Scan every file in some virus scan states again.
///
/// In the background, every file of the tenant (also in the trash) in one of `scan_status` goes back to
/// `pending_scan` (not downloadable meanwhile) and is scanned again, a batch at a time: for the files uploaded before
/// the scanner was set up, after failed scans, or to check `clean` files with newer virus signatures. Copies held
/// as evidence whose file was deleted for good are scanned again too. Follow the
/// files with `GET /api/v1/files?scan_status=pending_scan`. Asking again while the same state still waits for its
/// turn adds nothing. Requires `files.manage`.
#[endpoint(
    post,
    path = "/scan",
    permission = "files.manage",
    operation_id = "rescan_files",
    request_body = RescanFilesRequest,
    responses(
        (status = 202, description = "Accepted: the states whose files are being scanned again.", body = autoxide_kernel::response::Data<RescanFilesResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.manage`; code `permission_denied`.", body = Problem),
        (status = 409, description = "No virus scanner is configured; code `files.scan_unavailable`.", body = Problem),
        (status = 422, description = "`scan_status` is empty or names a state that cannot be scanned again; see `errors`.", body = Problem),
    )
)]
async fn rescan_files(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<RescanFilesRequest>,
) -> Result<Accepted<RescanFilesResponse>, Error> {
    let scan_status = service.rescan_files(&tenant, &principal, input.scan_status).await?;
    Ok(Accepted(RescanFilesResponse { scan_status }))
}

/// Tool MCP của quét virus: cùng service và permission với REST.
pub(crate) fn tools(service: &Arc<FileService>) -> Vec<Tool> {
    let (list, scan, all) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_quarantined_files",
            "List the files of every user in which the virus scanner found a threat (nobody can download \
             them); follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = list.clone();
                async move {
                    let page = service.quarantine(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<FileResponse>, Error>(page.map(FileResponse::from))
                }
            },
        )
        .requires(FILES_MANAGE)
        .read_only(),
        Tool::new(
            "scan_file",
            "Scan a file for viruses again, in the background: it is `pending_scan` (not downloadable) until \
             the scan ends; check it with `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: FileId| {
                let service = scan.clone();
                async move {
                    let file = service.rescan(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(FileResponse::from(file))
                }
            },
        )
        .requires(FILES_MANAGE),
        Tool::new(
            "rescan_files",
            "Scan again, in the background, every file in some virus scan states (`scan_status`: `unscanned`, \
             `scan_failed`, `clean`, `infected`): they are `pending_scan` (not downloadable) until scanned; follow \
             them with `list_files` and `scan_status` `pending_scan`.",
            move |tenant: TenantContext, principal: Principal, input: RescanFilesRequest| {
                let service = all.clone();
                async move {
                    let scan_status =
                        service.rescan_files(&tenant, &principal, input.scan_status).await?;
                    Ok::<_, Error>(RescanFilesResponse { scan_status })
                }
            },
        )
        .requires(FILES_MANAGE),
    ]
}
