//! Tool MCP của upload session: cùng service và permission với `/api/v1/files/upload-sessions`. Nội dung phần đi
//! qua MCP dạng base64, nên agent chọn `part_size` nhỏ (vài trăm KiB); file lớn gửi phần qua REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use futures_util::StreamExt as _;
use serde::Deserialize;
use uuid::Uuid;

use super::http::{StartUploadSessionRequest, UploadPartResponse, UploadSessionResponse};
use crate::permissions::{FILES_MANAGE, FILES_UPLOAD};
use crate::service::FileService;

/// An upload session to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadSessionId {
    /// Id of the upload session, from `files.start_upload_session`.
    id: Uuid,
}

/// The parts of an upload session to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadPartsInput {
    /// Id of the upload session.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (part order, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of parts received) on the first page.
    count: Option<bool>,
}

/// One part to send.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadPartInput {
    /// Id of the upload session.
    id: Uuid,
    /// Number of the part, from 1 to `part_count`.
    number: u64,
    /// SHA-256 of the part's bytes, as 64 hex digits.
    sha256: String,
    /// The bytes of the part, base64-encoded (standard alphabet, with padding).
    content_base64: String,
}

pub(crate) fn all(service: &Arc<FileService>) -> Vec<Tool> {
    let (start, get, parts, put) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    let (complete, cancel) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "start_upload_session",
            "Start uploading a file in parts (works whether files are stored on disk or on S3): give its \
             name, type, exact size, optionally `part_size` (keep it small, e.g. 262144, since parts \
             travel as base64) and the SHA-256 of the whole file. Then send every part with \
             `files.upload_part` and finish with `files.complete_upload_session`. The tenant's storage quota \
             holds the whole size from now on.",
            move |tenant: TenantContext, principal: Principal, input: StartUploadSessionRequest| {
                let service = start.clone();
                async move {
                    let state = service.start_session(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(UploadSessionResponse::from(state))
                }
            },
        )
        .requires(FILES_UPLOAD),
        Tool::new(
            "get_upload_session",
            "See how far an upload session got: `received_parts` of `part_count`, `received_bytes`, \
             `status` and `expires_at`. Your own sessions need `files.upload`; anyone's need \
             `files.manage`.",
            move |tenant: TenantContext, principal: Principal, input: UploadSessionId| {
                let service = get.clone();
                async move {
                    let state = service.session(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(UploadSessionResponse::from(state))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
        Tool::new(
            "list_upload_parts",
            "List the parts an upload session received, in part order; a number missing from the list \
             still has to be sent. Follow `pagination.next_cursor` for more. Same access as \
             `files.get_upload_session`.",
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
                    let page = service.parts(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<UploadPartResponse>, Error>(page.map(UploadPartResponse::from))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
        Tool::new(
            "upload_part",
            "Send one part of an upload session, base64-encoded, with the SHA-256 of its bytes. Every part \
             but the last is exactly `part_size` bytes. Sending a part again replaces it. Same access \
             as `files.get_upload_session`.",
            move |tenant: TenantContext, principal: Principal, input: UploadPartInput| {
                let service = put.clone();
                async move {
                    let content = STANDARD.decode(input.content_base64.trim()).map_err(|_| {
                        Error::bad_request(
                            "files.invalid_base64",
                            "`content_base64` is not valid base64.",
                        )
                    })?;
                    let stream = futures_util::stream::iter([Ok(Bytes::from(content))]).boxed();
                    let part = service
                        .put_part(&tenant, &principal, input.id, input.number, &input.sha256, stream)
                        .await?;
                    Ok::<_, Error>(UploadPartResponse::from(part))
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
        Tool::new(
            "complete_upload_session",
            "Complete an upload session once every part arrived: the server puts the parts together into one \
             file in the background and answers with the session (`status` `completing`). Call \
             `files.get_upload_session` until `status` is `completed` (the file is `file_id`), `pending` with \
             `error` (fix the parts, complete again) or `failed`. Calling it again does not start it twice. \
             Same access as `files.get_upload_session`.",
            move |tenant: TenantContext, principal: Principal, input: UploadSessionId| {
                let service = complete.clone();
                async move {
                    let state = service.request_completion(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(UploadSessionResponse::from(state))
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
        Tool::new(
            "cancel_upload_session",
            "Cancel an upload session that is not completed; the parts received are removed. Same \
             access as `files.get_upload_session`.",
            move |tenant: TenantContext, principal: Principal, input: UploadSessionId| {
                let service = cancel.clone();
                async move {
                    service.cancel_session(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(autoxide_kernel::mcp::Deleted::new(input.id))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .destructive(),
    ]
}
