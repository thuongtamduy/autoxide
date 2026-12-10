//! Tool MCP của lượt tải lên: cùng service và permission với `/api/v1/files/uploads`. Nội dung file không đi qua
//! MCP: tool bắt đầu lượt trả đích (URL ký sẵn), agent tự `PUT` các byte tới đó, rồi gọi tool hoàn tất.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::http::{StartUploadRequest, UploadPartResponse, UploadResponse};
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::FileService;

/// An upload to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadId {
    /// Id of the upload, from `files.start_upload`.
    id: Uuid,
}

/// The parts of an upload to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadPartsInput {
    /// Id of the upload.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (part order, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of parts) on the first page.
    count: Option<bool>,
}

pub(crate) fn all(service: &Arc<FileService>) -> Vec<Tool> {
    let (start, get, parts, complete, cancel) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "start_upload",
            "Start uploading a file (the only way to add one): give its name, media type, exact size and, \
             if you have it, its SHA-256 (hex). A file of up to `part_size` bytes comes back with \
             `target`: send its bytes yourself with that method, URL and headers exactly. A larger one has \
             `part_count` parts: get each part's address with `files.list_upload_parts`. Then call \
             `files.complete_upload`. Works the same whether files are kept on disk or on S3.",
            move |tenant: TenantContext, principal: Principal, input: StartUploadRequest| {
                let service = start.clone();
                async move {
                    let state = service.start_upload(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(UploadResponse::from(state))
                }
            },
        )
        .requires(FILES_UPLOAD),
        Tool::new(
            "get_upload",
            "See an upload: `status` (`pending`, `completing`, `completed` with the `file`, or `failed` with \
             `error`) and `expires_at`. Your own uploads need `files.upload`; anyone's need `files.manage`.",
            move |tenant: TenantContext, principal: Principal, input: UploadId| {
                let service = get.clone();
                async move {
                    let state = service.upload_state(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(UploadResponse::from(state))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
        Tool::new(
            "list_upload_parts",
            "List the parts of an upload in part order, each with a fresh address to send it to (method, \
             URL, headers) and whether it has arrived. Follow `pagination.next_cursor` for more. Same access \
             as `files.get_upload`.",
            move |tenant: TenantContext, principal: Principal, input: UploadPartsInput| {
                let service = parts.clone();
                async move {
                    // Cùng kiểu tham số trang với REST (`NaturalOrderPageQuery`, mặc định `asc`), nên kiểm và lỗi
                    // giống hệt.
                    let page = PageRequest::try_from(
                        NaturalOrderPageQuery::new(
                            input.limit.map(|limit| limit.to_string()),
                            input.cursor,
                            input.order,
                        )
                        .with_count(input.count.unwrap_or(false)),
                    )?;
                    let page = service.part_targets(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<UploadPartResponse>, Error>(page.map(UploadPartResponse::from))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
        Tool::new(
            "complete_upload",
            "Complete an upload once its bytes were sent: the server checks the size, the SHA-256 (if \
             declared) and the real type read from the content, then creates the file. A one-part upload \
             answers with `status` `completed` and the `file`; a larger one with `completing` — call \
             `files.get_upload` until it is `completed` or `failed`. Calling it again does not do it twice. \
             Same access as `files.get_upload`.",
            move |tenant: TenantContext, principal: Principal, input: UploadId| {
                let service = complete.clone();
                async move {
                    let state = service.complete_upload(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(UploadResponse::from(state))
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
        Tool::new(
            "cancel_upload",
            "Cancel an upload that is not completed; what was sent is removed. Same access as \
             `files.get_upload`.",
            move |tenant: TenantContext, principal: Principal, input: UploadId| {
                let service = cancel.clone();
                async move {
                    service.cancel_upload(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(autoxide_kernel::mcp::Deleted::new(input.id))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .destructive(),
    ]
}
