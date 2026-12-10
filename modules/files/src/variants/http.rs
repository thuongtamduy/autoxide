//! Endpoint REST và tool MCP của ảnh thu nhỏ: danh sách cỡ đã có của một file (`GET /api/v1/files/{id}/variants`).
//! Tải một ảnh thu nhỏ: `GET /api/v1/files/{id}/content?variant=<cỡ>` (`http.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, Validate, endpoint};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::Problem;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::VariantRow;
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::FileService;
use crate::uploads::as_u64;

pub(crate) fn routes(service: Arc<FileService>) -> Routes {
    routes![list_variants].with_state(service)
}

/// A thumbnail of an image file.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct VariantResponse {
    /// The size asked for: the longest side, in pixels. Download it with
    /// `GET /api/v1/files/{id}/content?variant=<size>`.
    #[schema(example = 256)]
    size: u64,
    /// `image/jpeg`, or `image/webp` for an image with transparency.
    #[schema(example = "image/jpeg")]
    content_type: String,
    #[schema(example = 256)]
    width: u64,
    #[schema(example = 171)]
    height: u64,
    /// Size of the thumbnail in bytes.
    #[schema(example = 18342)]
    bytes: u64,
    /// SHA-256 of the thumbnail, as 64 hex digits.
    sha256: String,
    created_at: Timestamp,
}

impl From<VariantRow> for VariantResponse {
    fn from(row: VariantRow) -> Self {
        VariantResponse {
            size: as_u64(row.size),
            content_type: row.content_type,
            width: as_u64(row.width),
            height: as_u64(row.height),
            bytes: as_u64(row.bytes),
            sha256: row.sha256,
            created_at: row.created_at,
        }
    }
}

/// List the thumbnails of an image file.
///
/// Requires `files.upload` for your own files, `files.manage` for anyone's. Thumbnails are made in the background once
/// an image (JPEG, PNG, WebP, still GIF) can be downloaded, in the sizes the server is set up for
/// (`AUTOXIDE_FILES_THUMBNAIL_SIZES`), never larger than the image; an image that cannot be read, is too large or is
/// animated gets none. Smallest first unless `order=desc`. They count against the storage quota.
#[endpoint(
    get,
    path = "/{id}/variants",
    permission = ["files.upload", "files.manage"],
    operation_id = "list_file_variants",
    params(("id" = Uuid, Path, description = "Id of the file."), NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of thumbnails, by size.", body = Page<VariantResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see; code `files.file_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_variants(
    State(service): State<Arc<FileService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<NaturalOrderPageQuery>,
) -> Result<Page<VariantResponse>, Error> {
    if !principal.has(&FILES_MANAGE) {
        principal.require(&FILES_UPLOAD)?;
    }
    let page: PageRequest = query.try_into()?;
    let variants = service.list_variants(&tenant, &principal, id, &page).await?;
    Ok(variants.map(VariantResponse::from))
}

/// The file whose thumbnails to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VariantsInput {
    /// Id of the file.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (smallest first, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

pub(crate) fn tools(service: &Arc<FileService>) -> Vec<Tool> {
    let list = service.clone();
    vec![
        Tool::new(
            "list_file_variants",
            "List the thumbnails made for an image file (size, type, dimensions); get one with \
             `files.get_download_url` and its `variant`. Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: VariantsInput| {
                let service = list.clone();
                async move {
                    let page = PageRequest::try_from(
                        NaturalOrderPageQuery::new(
                            input.limit.map(|limit| limit.to_string()),
                            input.cursor,
                            input.order,
                        )
                        .with_count(input.count.unwrap_or(false)),
                    )?;
                    let variants =
                        service.list_variants(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<VariantResponse>, Error>(variants.map(VariantResponse::from))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
    ]
}
