//! Endpoint REST và tool MCP của link chia sẻ: tạo / liệt kê / thu hồi dưới `/api/v1/files/{id}/share-links`, tải
//! không đăng nhập ở `/api/v1/files/shared/{token}`. Handler chỉ lấy dữ liệu vào, gọi service (`share.rs`) và trả kết quả.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::NoStore;
use autoxide_kernel::http::{
    Headers, NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::http::{IsHead, StreamedDownload};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::OptionalTenant;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{NewShareLink, SHARE_LINK_REASON, share_link_not_found};
use crate::entity::ShareLinkRow;
use crate::http::Public;
use crate::permissions::{FILES_MANAGE, FILES_SHARE, FILES_UPLOAD};
use crate::range::RangeRequest;
use crate::service::FileService;

pub(crate) fn routes(public: Arc<Public>) -> Routes {
    routes![create_share_link, list_share_links, revoke_share_link, download_shared]
        .with_state(public)
}

/// A public share link to create.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateShareLinkRequest {
    /// When the link stops working: in the future, and at most `AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS` days (30 by
    /// default) from now. Required unless `permanent` is true; absent when it is.
    expires_at: Option<Timestamp>,
    /// `true` for a link with no end date (profile pictures, product images), working until revoked. Needs
    /// `files.share_permanent` as well as `files.share`.
    #[serde(default)]
    permanent: bool,
    /// How many downloads the link allows (1 to 1000000); absent: any number until it expires. With a limit, every
    /// request counts as one download of the whole file (`Range` is not honoured).
    #[schema(example = 5)]
    max_downloads: Option<u64>,
}

/// A public share link of a file.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ShareLinkResponse {
    id: Uuid,
    /// The shared file.
    file_id: Uuid,
    /// The link to hand out: whoever has it downloads the file without signing in. Only in the answer that creates
    /// the link (the server keeps only a hash of it); it may be relative to this API (it starts with `/api/v1/`) when
    /// the server has no public URL set.
    url: Option<String>,
    /// `active`, `expired`, `used_up` (no downloads left) or `revoked` (by hand, or because the file was moved to
    /// the trash or quarantined).
    #[schema(example = "active")]
    status: String,
    /// When the link stops working; `null` for a permanent link.
    expires_at: Option<Timestamp>,
    /// Whether the link has no end date (works until revoked).
    permanent: bool,
    /// Most downloads the link allows; absent: no limit.
    max_downloads: Option<u64>,
    /// Downloads served so far.
    downloads: u64,
    last_download_at: Option<Timestamp>,
    /// The user who created the link.
    created_by: Uuid,
    created_at: Timestamp,
    revoked_at: Option<Timestamp>,
}

impl ShareLinkResponse {
    fn of(link: ShareLinkRow, url: Option<String>) -> Self {
        let now = Timestamp::now();
        let status = if link.revoked_at.is_some() {
            "revoked"
        } else if link.expires_at <= now {
            "expired"
        } else if link.max_downloads.is_some_and(|max| link.downloads >= max) {
            "used_up"
        } else {
            "active"
        };
        let permanent = super::is_permanent(&link);
        ShareLinkResponse {
            id: link.id,
            file_id: link.file_id,
            url,
            status: status.to_owned(),
            expires_at: (!permanent).then_some(link.expires_at),
            permanent,
            max_downloads: link.max_downloads.map(crate::uploads::as_u64),
            downloads: crate::uploads::as_u64(link.downloads),
            last_download_at: link.last_download_at,
            created_by: link.created_by,
            created_at: link.created_at,
            revoked_at: link.revoked_at,
        }
    }
}

impl From<ShareLinkRow> for ShareLinkResponse {
    fn from(link: ShareLinkRow) -> Self {
        Self::of(link, None)
    }
}

/// Share a file with a public link.
///
/// Requires `files.share`, and seeing the file (`files.upload` for your own, `files.manage` for anyone's). The link
/// lets anyone download the file without signing in, until `expires_at`, until `max_downloads` is reached, or until
/// it is revoked; moving the file to the trash or a virus found in it revokes its links too. A permanent link
/// (`permanent: true`, no `expires_at`) also needs `files.share_permanent`; without `max_downloads` its downloads
/// are not counted. The answer holds the link (`url`) once: keep it. Only files cleared by the virus scan can be
/// shared. An image is sent without its metadata, which may tell where it was taken; one it cannot be removed from
/// cannot be shared. Creating and revoking, and every counted download, are recorded in the audit log.
#[endpoint(
    post,
    path = "/{id}/share-links",
    permission = "files.share",
    operation_id = "create_share_link",
    params(("id" = Uuid, Path, description = "Id of the file.")),
    request_body = CreateShareLinkRequest,
    responses(
        (status = 201, description = "The link, with its `url`. `Location` is the file's list of links.", body = Data<ShareLinkResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.share`, `files.upload`, or `files.share_permanent` for a permanent link; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see; code `files.file_not_found`.", body = Problem),
        (status = 409, description = "The file is not cleared by the virus scan: `files.scan_pending`, `files.infected` or `files.scan_failed`; or it is hidden with a record it is attached to: `files.file_withheld`; or it is an image whose metadata cannot be removed: `files.location_not_removable`.", body = Problem),
        (status = 422, description = "`expires_at` is missing, in the past or too far away (or given with `permanent`), or `max_downloads` is out of range; see `errors` (all problems at once).", body = Problem),
    )
)]
async fn create_share_link(
    State(public): State<Arc<Public>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(request): ValidJson<CreateShareLinkRequest>,
) -> Result<NoStore<Created<ShareLinkResponse>>, Error> {
    let input = NewShareLink {
        expires_at: request.expires_at,
        permanent: request.permanent,
        max_downloads: request.max_downloads,
    };
    let created = public.service.create_share_link(&tenant, &principal, id, input).await?;
    let response = ShareLinkResponse::of(created.link, Some(created.url));
    // Câu trả lời mang token thô (chỉ lần này): không cache, lớp idempotency không lưu lại (database chỉ giữ băm).
    Ok(NoStore(Created::new(format!("/files/{id}/share-links"), response)))
}

/// List the share links of a file.
///
/// Anyone who may see the file (`files.upload` for your own, `files.manage` for anyone's) sees its links, dead ones
/// too, newest first unless `order=asc`. The links themselves (`url`) are never shown again.
#[endpoint(
    get,
    path = "/{id}/share-links",
    permission = ["files.upload", "files.manage"],
    operation_id = "list_share_links",
    params(("id" = Uuid, Path, description = "Id of the file."), PageQuery),
    responses(
        (status = 200, description = "One page of links.", body = Page<ShareLinkResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see; code `files.file_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_share_links(
    State(public): State<Arc<Public>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<Page<ShareLinkResponse>, Error> {
    if !principal.has(&FILES_MANAGE) {
        principal.require(&FILES_UPLOAD)?;
    }
    let page = PageRequest::try_from(query)?;
    let links = public.service.list_share_links(&tenant, &principal, id, &page).await?;
    Ok(links.map(ShareLinkResponse::from))
}

/// Revoke a share link.
///
/// The link stops working at once. Anyone who may see the file (`files.upload` for your own, `files.manage` for
/// anyone's) can revoke its links. Revoking a dead link changes nothing.
#[endpoint(
    delete,
    path = "/{id}/share-links/{link_id}",
    permission = ["files.upload", "files.manage"],
    operation_id = "revoke_share_link",
    params(
        ("id" = Uuid, Path, description = "Id of the file."),
        ("link_id" = Uuid, Path, description = "Id of the link."),
    ),
    responses(
        (status = 204, description = "Revoked."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `files.upload`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No file with this id that you may see (code `files.file_not_found`), or it has no such link (code `files.share_link_not_found`).", body = Problem),
    )
)]
async fn revoke_share_link(
    State(public): State<Arc<Public>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, link_id)): Path<(Uuid, Uuid)>,
) -> Result<NoContent, Error> {
    public.service.revoke_share_link(&tenant, &principal, id, link_id).await?;
    Ok(NoContent)
}

/// Download a shared file.
///
/// No sign-in: the link is the permission. Answers like `GET /api/v1/files/{id}/content` (`Range` too, unless the
/// link limits its downloads), except that an image comes without its metadata (location, camera), with the size and
/// `ETag` of that copy. Each answer that sends content counts as one download and is recorded in the audit
/// log.
#[endpoint(
    get,
    path = "/shared/{token}",
    public,
    operation_id = "download_shared_file",
    params(("token" = String, Path, description = "The token at the end of the share link.")),
    responses(
        (status = 200, description = "The content, with the file's own `Content-Type`.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 206, description = "The part asked for with `Range`, described by `Content-Range`.", body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 403, description = "The tenant is read-only; code `tenant_read_only`.", body = Problem),
        (status = 404, description = "No such link; code `files.share_link_not_found`.", body = Problem),
        (status = 409, description = "The file is not cleared by the virus scan: `files.scan_pending`, `files.infected` or `files.scan_failed`; or it is an image whose metadata cannot be removed: `files.location_not_removable`.", body = Problem),
        (status = 410, description = "The link no longer works: `files.share_link_revoked`, `files.share_link_expired` or `files.share_link_used_up`.", body = Problem),
        (status = 416, description = "The range is outside the content; code `files.range_not_satisfiable`.", body = Problem),
    )
)]
async fn download_shared(
    State(public): State<Arc<Public>>,
    OptionalTenant(request): OptionalTenant,
    Path(token): Path<String>,
    IsHead(head): IsHead,
    request_headers: Headers,
) -> Result<StreamedDownload, Error> {
    let (tenant, raw) = public
        .tenants
        .resolve_link_token(&SHARE_LINK_REASON, request.as_ref(), &token)
        .await?
        .ok_or_else(share_link_not_found)?;
    let link = public.service.shared_link(&tenant, raw).await?.ok_or_else(share_link_not_found)?;
    // Mỗi lượt tải ghi vào database của khách (đếm lượt, audit): khách chỉ đọc thì không phục vụ. Sau khi token đã đúng.
    public.tenants.ensure_writable(&tenant)?;
    let range = RangeRequest::from_headers(&request_headers, head);
    let mut matched = None;
    let unchanged = crate::http::none_match(&request_headers, &mut matched);
    let shared = public.service.download_shared(&tenant, link, &range, unchanged).await?;
    // Người nhận link không đăng nhập: cache dùng chung (proxy) không được giữ (lượt tải phải tới máy chủ để được đếm).
    crate::http::reply(shared.download, matched, "private, no-store", shared.ranges)
}

/// The file whose share links to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShareLinksInput {
    /// Id of the file.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// A share link to create through MCP.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateShareLinkInput {
    /// Id of the file.
    id: Uuid,
    /// When the link stops working (at most `AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS` days from now). Required unless
    /// `permanent` is true.
    expires_at: Option<Timestamp>,
    /// `true` for a link with no end date, working until revoked; needs `files.share_permanent`.
    permanent: Option<bool>,
    /// How many downloads the link allows; absent: no limit.
    max_downloads: Option<u64>,
}

/// A share link to revoke.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShareLinkId {
    /// Id of the file.
    id: Uuid,
    /// Id of the link.
    link_id: Uuid,
}

pub(crate) fn tools(service: &Arc<FileService>) -> Vec<Tool> {
    let (create, list, revoke) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "create_share_link",
            "Share a file with a public link (no sign-in needed to download) until `expires_at`, optionally for \
             at most `max_downloads` downloads; `permanent: true` (no `expires_at`) makes a link with no end date, \
             which also needs `files.share_permanent`. Images are sent without their metadata (location, camera). The answer holds the `url` once. Needs `files.share` and \
             seeing the file (`files.upload` for your own, `files.manage` for anyone's); refused while the file is \
             hidden with a record it is attached to (`files.file_withheld`).",
            move |tenant: TenantContext, principal: Principal, input: CreateShareLinkInput| {
                let service = create.clone();
                async move {
                    let new = NewShareLink {
                        expires_at: input.expires_at,
                        permanent: input.permanent.unwrap_or(false),
                        max_downloads: input.max_downloads,
                    };
                    let created =
                        service.create_share_link(&tenant, &principal, input.id, new).await?;
                    Ok::<_, Error>(ShareLinkResponse::of(created.link, Some(created.url)))
                }
            },
        )
        .requires(FILES_SHARE)
        // Kết quả mang token thô: không lưu ở lớp idempotency, không cache.
        .returns_secret(),
        Tool::new(
            "list_share_links",
            "List the share links of a file (dead ones too), newest first, with their status and download \
             count; follow `pagination.next_cursor` for more. Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: ShareLinksInput| {
                let service = list.clone();
                async move {
                    let page = PageRequest::try_from(
                        PageQuery::new(
                            input.limit.map(|limit| limit.to_string()),
                            input.cursor,
                            input.order,
                        )
                        .with_count(input.count.unwrap_or(false)),
                    )?;
                    let links = service.list_share_links(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<ShareLinkResponse>, Error>(links.map(ShareLinkResponse::from))
                }
            },
        )
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE)
        .read_only(),
        Tool::new(
            "revoke_share_link",
            "Revoke a share link of a file: it stops working at once. Same access as `get_file`.",
            move |tenant: TenantContext, principal: Principal, input: ShareLinkId| {
                let service = revoke.clone();
                async move {
                    service.revoke_share_link(&tenant, &principal, input.id, input.link_id).await?;
                    Ok::<_, Error>(autoxide_kernel::mcp::Deleted::new(input.link_id))
                }
            },
        )
        .idempotent()
        .requires(FILES_UPLOAD)
        .or_requires(FILES_MANAGE),
    ]
}
