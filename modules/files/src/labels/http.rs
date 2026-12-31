//! Endpoint REST và tool MCP của nhãn, dưới `/api/v1/files`: cùng service (`labels.rs`), cùng permission với file.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::Problem;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::Tagged;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::LabelInUse;
use crate::http::FileResponse;
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::FileService;

pub(crate) fn routes(service: Arc<FileService>) -> Routes {
    routes![list_labels, change_file_labels].with_state(service)
}

/// A label in use.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LabelResponse {
    /// The label, as files carry it: give it as `label` to `GET /api/v1/files`.
    #[schema(example = "product photo")]
    label: String,
    /// How many of the files you may see carry it, the trash left out.
    #[schema(example = 12)]
    files: u64,
}

impl From<LabelInUse> for LabelResponse {
    fn from((label, files): LabelInUse) -> Self {
        LabelResponse { label, files: u64::try_from(files).unwrap_or_default() }
    }
}

/// List the labels in use.
///
/// Requires `files.upload` or `files.manage`. The labels of your own files; with `files.manage`, of every file of the
/// tenant. The label most files carry comes first, equal ones by name (`order=desc` reverses it). Labels are not created
/// or deleted on their own: one exists while a file carries it.
#[endpoint(
    get,
    path = "/labels",
    permission = ["files.upload", "files.manage"],
    operation_id = "list_labels",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of labels.", body = Page<LabelResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_labels(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<NaturalOrderPageQuery>,
) -> Result<Page<LabelResponse>, Error> {
    // Quyền trước tham số trang: thiếu quyền là 403, không phải 422.
    if !principal.has(&FILES_MANAGE) {
        principal.require(&FILES_UPLOAD)?;
    }
    let page = service.labels_in_use(&tenant, &principal, &PageRequest::try_from(query)?).await?;
    Ok(page.map(LabelResponse::from))
}

/// Labels to put on a file and to take off it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeLabelsRequest {
    /// Labels to add, each 1 to 50 characters without line breaks. Kept in lower case with spaces around them removed, so
    /// `Logo` and `logo` are one label. One the file already has changes nothing.
    #[serde(default)]
    #[validate(length(max = 20))]
    #[schema(example = json!(["product photo"]))]
    add: Vec<String>,
    /// Labels to remove, compared the same way. One the file does not have changes nothing.
    #[serde(default)]
    #[validate(length(max = 20))]
    #[schema(example = json!(["draft"]))]
    remove: Vec<String>,
}

/// Add labels to a file, or remove some.
///
/// Requires `files.upload` for your own files, `files.manage` for anyone's. Says what to add and what to remove, not the
/// whole list, so two people labelling a file at once both keep their labels, and sending it again changes nothing. A file
/// has at most 20 labels. Emits `files.file_updated` when something changed. Find the files of a label with
/// `GET /api/v1/files?label=…`.
#[endpoint(
    patch,
    path = "/{id}/labels",
    permission = ["files.upload", "files.manage"],
    operation_id = "change_file_labels",
    params(("id" = Uuid, Path, description = "Id of the file.")),
    request_body = ChangeLabelsRequest,
    responses(
        (status = 200, description = "The file after the change, with its `labels`.", body = autoxide_kernel::response::Data<FileResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see; code `files.file_not_found`.", body = Problem),
        (status = 409, description = "The file would have more than 20 labels; code `files.too_many_labels`. Nothing changed.", body = Problem),
        (status = 422, description = "A label is invalid, or both lists are empty; see `errors`.", body = Problem),
    )
)]
async fn change_file_labels(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ChangeLabelsRequest>,
) -> Result<Tagged<FileResponse>, Error> {
    if !principal.has(&FILES_MANAGE) {
        principal.require(&FILES_UPLOAD)?;
    }
    let file = service.change_labels(&tenant, &principal, id, &input.add, &input.remove).await?;
    Ok(Tagged { version: file.updated_at, data: file.into() })
}

/// Which page of the labels.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LabelsPageInput {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// Where to continue: the `next_cursor` of the previous page. Omit for the first page.
    cursor: Option<String>,
    /// `asc` (the most used first, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of labels) on the first page.
    count: Option<bool>,
}

impl LabelsPageInput {
    // Cùng kiểu tham số trang với REST (mặc định `asc`), nên kiểm và lỗi giống hệt; `mcp::PageInput` mặc định `desc`.
    fn page(self) -> Result<PageRequest, Error> {
        let limit = self.limit.map(|limit| limit.to_string());
        let query = NaturalOrderPageQuery::new(limit, self.cursor, self.order);
        PageRequest::try_from(query.with_count(self.count.unwrap_or(false)))
    }
}

/// A file, and the labels to put on it and take off it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeLabelsInput {
    /// Id of the file.
    id: Uuid,
    /// Labels to add, each 1 to 50 characters; kept in lower case.
    #[serde(default)]
    #[validate(length(max = 20))]
    add: Vec<String>,
    /// Labels to remove.
    #[serde(default)]
    #[validate(length(max = 20))]
    remove: Vec<String>,
}

pub(crate) fn tools(service: &Arc<FileService>) -> Vec<Tool> {
    let (list, change) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_labels",
            "List the labels in use on the files you may see, with how many files carry each, the most used first; \
             follow `pagination.next_cursor` for more. Give one as `label` to `files.list_files`.",
            move |tenant: TenantContext, principal: Principal, input: LabelsPageInput| {
                let service = list.clone();
                async move {
                    let page = input.page()?;
                    let page = service.labels_in_use(&tenant, &principal, &page).await?;
                    Ok::<Page<LabelResponse>, Error>(page.map(LabelResponse::from))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
        Tool::new(
            "change_file_labels",
            "Add labels to a file, or remove some; the others stay. At most 20 labels per file \
             (`files.too_many_labels`). Answers with the file. Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: ChangeLabelsInput| {
                let service = change.clone();
                async move {
                    let file = service
                        .change_labels(&tenant, &principal, input.id, &input.add, &input.remove)
                        .await?;
                    Ok::<_, Error>(FileResponse::from(file))
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
    ]
}
