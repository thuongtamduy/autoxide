//! Endpoint REST và tool MCP của "file đang dùng ở đâu": cùng service (`usages.rs`), cùng permission với file.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, Validate, endpoint};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::Problem;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Usage;
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::FileService;

pub(crate) fn routes(service: Arc<FileService>) -> Routes {
    routes![list_file_usages].with_state(service)
}

/// A record a file is attached to. `record`, `kind`, `title` and `url` are all `null` for a record you may not see: the file
/// is used, and that is all you are told.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FileUsageResponse {
    /// The record, `<module>.<kind>:<id>`: what `attached_to` of `GET /api/v1/files` takes.
    #[schema(example = "shop.item:0190a5b2-0000-7000-8000-000000000001")]
    record: Option<String>,
    /// The kind of the record, `<module>.<kind>`.
    #[schema(example = "shop.item")]
    kind: Option<String>,
    /// The name its module gives the record; `null` also when it gives none.
    #[schema(example = "Blue teapot")]
    title: Option<String>,
    /// The public path of the record, without the domain; `null` also when it has none.
    #[schema(example = "/items/blue-teapot")]
    url: Option<String>,
    /// When the file was attached to it.
    attached_at: Timestamp,
    /// Whether the record must keep the file: nobody can delete the file until it no longer does (`files.file_kept`).
    must_keep: bool,
}

impl From<Usage> for FileUsageResponse {
    fn from(usage: Usage) -> Self {
        let (key, resource) = usage.record.unzip();
        let given = |text: String| (!text.is_empty()).then_some(text);
        let (title, url) =
            resource.map(|resource| (given(resource.title), resource.url)).unwrap_or_default();
        FileUsageResponse {
            kind: key.as_ref().map(|key| key.kind().to_owned()),
            record: key.map(|key| key.as_str().to_owned()),
            title,
            url,
            attached_at: usage.attached_at,
            must_keep: usage.must_keep,
        }
    }
}

/// List where a file is used.
///
/// The records of other modules the file is attached to, last attached first unless `order=asc`: look here before deleting
/// or replacing it. Requires `files.upload` for your own files, `files.manage` for anyone's. Seeing a file does not let you
/// see the records: one you may not see is still listed, with only when it was attached and whether it must keep the file. You see
/// a record when you hold `<module>.read` of its module across the whole tenant and that module names the record to you. A
/// file whose address was copied into a text without attaching it is not known here.
#[endpoint(
    get,
    path = "/{id}/usages",
    permission = ["files.upload", "files.manage"],
    operation_id = "list_file_usages",
    params(("id" = Uuid, Path, description = "Id of the file."), PageQuery),
    responses(
        (status = 200, description = "One page of the records that use the file.", body = Page<FileUsageResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see; code `files.file_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_file_usages(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Page<FileUsageResponse>, Error> {
    // Quyền trước tham số trang: thiếu quyền là 403, không phải 422.
    if !principal.has(&FILES_MANAGE) {
        principal.require(&FILES_UPLOAD)?;
    }
    let page = PageRequest::try_from(query)?;
    let page = service.usages(&tenant, &principal, id, &page, language).await?;
    Ok(page.map(FileUsageResponse::from))
}

/// Which file, and which page of the records that use it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileUsagesInput {
    /// Id of the file.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    cursor: Option<String>,
    /// `desc` (last attached first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of records) on the first page.
    count: Option<bool>,
}

pub(crate) fn tools(service: &Arc<FileService>) -> Vec<Tool> {
    let service = service.clone();
    vec![
        Tool::new(
            "list_file_usages",
            "List the records of other modules a file is attached to, last attached first: look here before deleting or \
             replacing it. A record you may not see is listed without saying which it is. Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: FileUsagesInput| {
                let service = service.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let language = autoxide_kernel::mcp::language();
                    let page =
                        service.usages(&tenant, &principal, input.id, &page, language).await?;
                    Ok::<Page<FileUsageResponse>, Error>(page.map(FileUsageResponse::from))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
    ]
}
