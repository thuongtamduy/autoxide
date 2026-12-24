//! Thùng rác của file, dưới `/api/v1/files`: danh sách thùng rác, khôi phục, xoá vĩnh viễn — REST và tool MCP cùng
//! service (`service.rs`). Xoá file (`DELETE /{id}`) đưa nó vào đây; job dọn của kernel xoá vĩnh viễn sau
//! `AUTOXIDE_TRASH_RETENTION_DAYS` ngày.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::trash::Trashed;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{NoContent, Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::FileResponse;
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::{FileRecord, FileService};
use crate::tools::FileId;

pub(crate) fn routes(service: Arc<FileService>) -> Routes {
    routes![list_trashed_files, restore_file, purge_file].with_state(service)
}

/// A file in the trash: the file as it was, and when it goes away for good.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TrashedFileResponse {
    file: FileResponse,
    trash: Trashed,
}

/// One page of trashed files as responses (a live file, which `only_deleted` never returns, is left out).
fn trashed_page(service: &FileService, page: Page<FileRecord>) -> Page<TrashedFileResponse> {
    let pagination = page.pagination;
    let data = page.data.into_iter().filter_map(|file| {
        let trash = service.trash.trashed(file.deleted_at, file.deleted_by)?;
        Some(TrashedFileResponse { file: file.into(), trash })
    });
    Page { data: data.collect(), pagination }
}

/// List the files in the trash.
///
/// Your deleted files (with `files.manage`: everyone's), most recently uploaded first unless
/// `order=asc`. Where your organization marks `files.manage` as sensitive, holding it asks you to confirm your sign-in
/// first (`step_up_required`). Each item tells when the daily purge deletes it for good, content included
/// (`trash.purge_after`). Trashed files still count against the storage quota until then.
/// Requires `files.upload` or `files.manage`.
#[endpoint(
    get,
    path = "/trash",
    permission = ["files.upload", "files.manage"],
    operation_id = "list_trashed_files",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of the trashed files you may see.", body = Page<TrashedFileResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_trashed_files(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<Page<TrashedFileResponse>, Error> {
    // Quyền trước tham số trang: thiếu quyền là 403, không phải 422.
    if !principal.has(&FILES_MANAGE) {
        principal.require(&FILES_UPLOAD)?;
    }
    let page = service.list_trash(&tenant, &principal, &PageRequest::try_from(query)?).await?;
    Ok(trashed_page(&service, page))
}

/// Restore a file from the trash.
///
/// The file and its content come back as they were. Requires `files.upload` for your own files,
/// `files.manage` for anyone's.
#[endpoint(
    post,
    path = "/{id}/restore",
    permission = ["files.upload", "files.manage"],
    operation_id = "restore_file",
    params(("id" = Uuid, Path, description = "Id of the trashed file.")),
    responses(
        (status = 200, description = "The restored file.", body = Data<FileResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id in the trash that you may see; code `files.file_not_found`.", body = Problem),
        (status = 409, description = "The uploader's account was deleted and no record holds the file any more; code `files.file_unowned`.", body = Problem),
    )
)]
async fn restore_file(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<FileResponse>, Error> {
    let file = service.restore(&tenant, &principal, id).await?;
    Ok(Data { data: file.into() })
}

/// Delete a file in the trash for good.
///
/// Its content is deleted too and the storage quota freed; it cannot be restored afterwards. A copy a module holds as
/// evidence (a reported picture) stays, for that module only, until its date.
/// Requires `files.upload` for your own files, `files.manage` for anyone's. A file that is not
/// in the trash answers 404: delete it first. An AI agent's call waits for a person's approval
/// (202).
#[endpoint(
    delete,
    path = "/trash/{id}",
    permission = ["files.upload", "files.manage"],
    operation_id = "purge_file",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the trashed file.")),
    responses(
        (status = 204, description = "Deleted for good."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id in the trash that you may see; code `files.file_not_found`.", body = Problem),
        (status = 409, description = "A record of a module must keep the file; code `files.file_kept`. Or the file is quarantined (a virus was found) and only `files.manage` can delete it; code `files.quarantined`.", body = Problem),
    )
)]
async fn purge_file(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    service.purge(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// Tool MCP của thùng rác: cùng service và permission với REST.
pub(crate) fn tools(service: &Arc<FileService>) -> Vec<Tool> {
    let (list, restore, purge) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_trashed_files",
            "List the files in the trash you may see, with when each is deleted for good; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = list.clone();
                async move {
                    let page = service.list_trash(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<TrashedFileResponse>, Error>(trashed_page(&service, page))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
        Tool::new(
            "restore_file",
            "Restore a file from the trash, with its content. Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: FileId| {
                let service = restore.clone();
                async move {
                    let file = service.restore(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(FileResponse::from(file))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
        Tool::new(
            "purge_file",
            "Delete a file in the trash for good, with its content; it cannot be restored. Refused with \
             `files.file_kept` while a record must keep the file. Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: FileId| {
                let service = purge.clone();
                async move {
                    service.purge(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(autoxide_kernel::mcp::Deleted::new(input.id))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
    ]
}
