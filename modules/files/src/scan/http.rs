//! Endpoint và tool MCP của quét virus, dưới `/api/v1/files`: khu cách ly và quét lại — cùng service (`scan.rs`),
//! cùng permission `files.manage`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, State, endpoint};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{AcceptedAt, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::http::FileResponse;
use crate::permissions::FILES_MANAGE;
use crate::service::FileService;
use crate::tools::FileId;

pub(crate) fn routes(service: Arc<FileService>) -> Routes {
    routes![list_quarantined_files, scan_file].with_state(service)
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

/// Tool MCP của quét virus: cùng service và permission với REST.
pub(crate) fn tools(service: &Arc<FileService>) -> Vec<Tool> {
    let (list, scan) = (service.clone(), service.clone());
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
    ]
}
