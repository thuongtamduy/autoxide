//! REST handlers and MCP tools of tenant data exports: they call exactly the service functions.
//! Moved out of `exports.rs` unchanged.

use super::*;

// ---- REST ----------------------------------------------------------------------------------------

/// The tenant of the `{id}` path (ID or slug) that the caller may export:
///
/// - the tenant's own administrator, who has `kernel.data.export`;
/// - platform staff who have ENTERED that tenant (header `Autoxide-Tenant`, through a support access grant
///   still valid; grounds `support` or `legal_request` with a document number) and have
///   `kernel.tenants.operate` or `kernel.data.export`;
/// - platform staff in the platform tenant can export only the platform tenant itself. Targeting another
///   tenant without entering it gives 403 `kernel.export_needs_tenant_access`; there is no shortcut where
///   "`kernel.tenants.operate` exports every tenant" (a tenant's personal data leaves only with grounds and
///   leaves a trace).
///
/// The tenant must be serving (`tenant_suspended`, `tenant_maintenance` otherwise), except that platform staff who
/// entered a suspended tenant can still export it, so its data can be handed back before deletion.
async fn allowed(
    exports: &TenantExports,
    principal: &Principal,
    id: &str,
) -> Result<TenantId, Error> {
    let (platform_staff, entered_staff) = staff(principal);
    // Không có permission nào thì báo 403 trước khi tra khách, như mọi endpoint khác.
    if !platform_staff && !entered_staff {
        principal.require(&DATA_EXPORT)?;
    }
    let tenant = match Uuid::parse_str(id) {
        Ok(uuid) => exports.registry.tenant(TenantId::from_uuid(uuid)).await?,
        Err(_) => exports.registry.tenant_by_slug(id).await?,
    };
    if principal.tenant_id() == tenant.id() {
        // Route này nhận `Principal`, không nhận `TenantContext`, nên không qua lớp chặn khách tạm khoá / bảo trì của
        // request: tự kiểm, sau khi biết người gọi được phép (không lộ trạng thái của khách khác). Ngoại lệ: nhân sự nền
        // tảng đã vào khách (qua lần cấp quyền hỗ trợ) vẫn xuất được khách tạm khoá — khách tạm khoá chỉ chờ xoá, dữ
        // liệu phải trả được cho khách trước đó; quản trị của chính khách vẫn bị chặn như mọi route. Khách đang
        // khởi tạo, hay database chưa nâng cấp xong, thì không ai xuất.
        let staff_on_suspended = entered_staff
            && tenant.status() == super::super::TenantStatus::Suspended
            && tenant.schema_ready();
        if !staff_on_suspended {
            super::super::ensure_serving(&tenant)?;
        }
        return Ok(tenant.id());
    }
    let tenant = tenant.id();
    if platform_staff {
        return Err(export_needs_tenant_access(tenant));
    }
    // Khách khác: như không có (không lộ khách nào tồn tại).
    Err(errors::tenant_not_found(id))
}

/// Whether the caller is platform staff with `kernel.tenants.operate`: in the platform tenant, and having
/// entered another tenant. Not "has the permission": a tenant's own administrator holds every permission.
fn staff(principal: &Principal) -> (bool, bool) {
    let operate = principal.has(&crate::builtin::TENANTS_OPERATE);
    // Ở khách nền tảng, chưa vào khách nào.
    let platform_staff = operate && super::super::require_platform(principal).is_ok();
    // Nhân sự nền tảng đang ở trong khách khác (đường vào đã do bộ xác thực quyết ở request.rs).
    let entered_staff = operate && principal.operator_from() == Some(super::super::DEFAULT_TENANT);
    (platform_staff, entered_staff)
}

/// Platform staff, in either way (see [`staff`]).
fn is_staff(principal: &Principal) -> bool {
    let (platform_staff, entered_staff) = staff(principal);
    platform_staff || entered_staff
}

/// Taking a copy of every record of a tenant (starting an export, downloading it, making a download link) is a
/// sensitive action: the person confirms it is them again (`step_up_required`), and an API key or OAuth client cannot
/// do it (`step_up_not_delegable`; an agent's link a person approved passes). Listing, reading the status and
/// cancelling hand out no data and are not asked.
fn fresh(principal: &Principal) -> Result<(), Error> {
    principal.require_fresh(&DATA_EXPORT)
}

fn export_needs_tenant_access(tenant: TenantId) -> Error {
    Error::forbidden(
        "kernel.export_needs_tenant_access",
        "Exporting the data of another tenant needs access to that tenant: get a support access \
         grant in force for it, then call with the header `Autoxide-Tenant: {tenant}`.",
    )
    .with_param("tenant", tenant.as_uuid())
}

pub(crate) fn routes(exports: Arc<TenantExports>) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(request_export, list_exports))
        .routes(routes!(get_export))
        .routes(routes!(cancel_export))
        .routes(routes!(download_export))
        .routes(routes!(export_link))
        .routes(routes!(download_by_link))
        .with_state(exports)
}

/// Export all the data of a tenant.
///
/// An administrator of the tenant itself with `kernel.data.export`, or platform staff with
/// `kernel.tenants.operate` who entered the tenant under a support access grant in force (header
/// `Autoxide-Tenant`). Starting an export, downloading it and making a download link need a recent sign-in
/// (`step_up_required`); an API key or OAuth client cannot do them. The request and every download are recorded in the tenant's own audit
/// events (`kernel.tenant_export_requested`, `kernel.tenant_export_accessed`). The export runs in the background into one JSON Lines file (one line per
/// record, `{"table": …, "row": {…}}`; password hashes and secrets left out; uploaded file contents
/// are not included). Poll `GET …/exports/{export_id}` until it is `ready`. If an export is already
/// running it is returned instead of starting another.
#[utoipa::path(
    post,
    path = "/tenants/{id}/exports",
    extensions(("x-permissions" = json!(["kernel.data.export", "kernel.tenants.operate"])), ("x-session-only" = json!(true))),
    operation_id = "request_tenant_export",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant.")),
    responses(
        (status = 201, description = "The export, `pending`; `Location` is its status.", body = Data<TenantExport>),
        (status = 401, description = "Not signed in (code `unauthorized` or the code of the authentication module), or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing both `kernel.data.export` and `kernel.tenants.operate` (`permission_denied`), or platform staff targeting another tenant without having entered it under a support access grant (`kernel.export_needs_tenant_access`), or the tenant is suspended (`tenant_suspended`). An API key or OAuth client cannot take a copy of the data: `step_up_not_delegable`.", body = Problem),
        (status = 503, description = "The tenant is still being prepared, or its database is being upgraded; code `tenant_maintenance`.", body = Problem),
        (status = 404, description = "No such tenant you may export; code `tenant_not_found`.", body = Problem),
    )
)]
async fn request_export(
    State(exports): State<Arc<TenantExports>>,
    principal: Principal,
    Path(id): Path<String>,
) -> Result<Created<TenantExport>, Error> {
    // Trước khi tra khách: câu trả lời cho API key không được phụ thuộc khách nào tồn tại.
    fresh(&principal)?;
    let tenant = allowed(&exports, &principal, &id).await?;
    let export = exports.request(Actor::from(&principal), tenant, "manual").await?;
    Ok(Created::new(format!("/kernel/tenants/{tenant}/exports/{}", export.id), export))
}

/// List the data exports of a tenant.
///
/// Same permissions as `POST /tenants/{id}/exports`. Newest first unless `order=asc`; paged with
/// `limit` / `cursor`.
#[utoipa::path(
    get,
    path = "/tenants/{id}/exports",
    extensions(("x-permissions" = json!(["kernel.data.export", "kernel.tenants.operate"]))),
    operation_id = "list_tenant_exports",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant."), crate::pagination::PageQuery),
    responses(
        (status = 200, description = "One page of exports, newest first.", body = crate::pagination::Page<TenantExport>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing both `kernel.data.export` and `kernel.tenants.operate` (`permission_denied`), or platform staff targeting another tenant without having entered it under a support access grant (`kernel.export_needs_tenant_access`), or the tenant is suspended (`tenant_suspended`).", body = Problem),
        (status = 503, description = "The tenant is still being prepared, or its database is being upgraded; code `tenant_maintenance`.", body = Problem),
        (status = 404, description = "No such tenant you may export; code `tenant_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_exports(
    State(exports): State<Arc<TenantExports>>,
    principal: Principal,
    Path(id): Path<String>,
    Query(page): Query<crate::pagination::PageQuery>,
) -> Result<crate::pagination::Page<TenantExport>, Error> {
    let tenant = allowed(&exports, &principal, &id).await?;
    let page = crate::pagination::PageRequest::try_from(page)?;
    exports.page(tenant, &page).await
}

/// Get a data export of a tenant.
///
/// Same permissions as `POST /tenants/{id}/exports`.
#[utoipa::path(
    get,
    path = "/tenants/{id}/exports/{export_id}",
    extensions(("x-permissions" = json!(["kernel.data.export", "kernel.tenants.operate"]))),
    operation_id = "get_tenant_export",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant."), ("export_id" = Uuid, Path, description = "Id of the export.")),
    responses(
        (status = 200, description = "The export.", body = Data<TenantExport>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing both `kernel.data.export` and `kernel.tenants.operate` (`permission_denied`), or platform staff targeting another tenant without having entered it under a support access grant (`kernel.export_needs_tenant_access`), or the tenant is suspended (`tenant_suspended`).", body = Problem),
        (status = 503, description = "The tenant is still being prepared, or its database is being upgraded; code `tenant_maintenance`.", body = Problem),
        (status = 404, description = "No such tenant or export; code `tenant_not_found` or `kernel.export_not_found`.", body = Problem),
    )
)]
async fn get_export(
    State(exports): State<Arc<TenantExports>>,
    principal: Principal,
    Path((id, export_id)): Path<(String, Uuid)>,
) -> Result<Data<TenantExport>, Error> {
    let tenant = allowed(&exports, &principal, &id).await?;
    Ok(Data { data: exports.get(tenant, export_id).await? })
}

/// Cancel a data export of a tenant.
///
/// Same permissions as `POST /tenants/{id}/exports`, and only the person who asked for the export or
/// platform staff (`kernel.tenants.operate`). Only a `pending` or `running` export: a queued one
/// never starts, a running one stops within a few seconds and its partial file is deleted. Recorded in
/// the tenant's audit events (`kernel.tenant_export_cancelled`). Cancelling again returns the cancelled
/// export.
#[utoipa::path(
    post,
    path = "/tenants/{id}/exports/{export_id}/cancel",
    extensions(("x-permissions" = json!(["kernel.data.export", "kernel.tenants.operate"]))),
    operation_id = "cancel_tenant_export",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant."), ("export_id" = Uuid, Path, description = "Id of the export.")),
    responses(
        (status = 200, description = "The export, `cancelled`.", body = Data<TenantExport>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing both `kernel.data.export` and `kernel.tenants.operate` (`permission_denied`), platform staff targeting another tenant without having entered it under a support access grant (`kernel.export_needs_tenant_access`), or someone else asked for the export (`kernel.export_not_yours`), or the tenant is suspended (`tenant_suspended`).", body = Problem),
        (status = 503, description = "The tenant is still being prepared, or its database is being upgraded; code `tenant_maintenance`.", body = Problem),
        (status = 404, description = "No such tenant or export; code `tenant_not_found` or `kernel.export_not_found`.", body = Problem),
        (status = 409, description = "The export already ended (`ready`, `failed`, `expired`); code `kernel.export_not_cancellable`.", body = Problem),
    )
)]
async fn cancel_export(
    State(exports): State<Arc<TenantExports>>,
    principal: Principal,
    Path((id, export_id)): Path<(String, Uuid)>,
) -> Result<Data<TenantExport>, Error> {
    let tenant = allowed(&exports, &principal, &id).await?;
    let operator = is_staff(&principal);
    Ok(Data { data: exports.cancel(Actor::from(&principal), operator, tenant, export_id).await? })
}

/// Download a data export of a tenant.
///
/// Same permissions as `POST /tenants/{id}/exports`. A JSON Lines file: the first line describes
/// the export, then one line per record.
#[utoipa::path(
    get,
    path = "/tenants/{id}/exports/{export_id}/content",
    extensions(("x-permissions" = json!(["kernel.data.export", "kernel.tenants.operate"])), ("x-session-only" = json!(true))),
    operation_id = "download_tenant_export",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant."), ("export_id" = Uuid, Path, description = "Id of the export.")),
    responses(
        (status = 200, description = "The file.", body = String, content_type = "application/x-ndjson"),
        (status = 401, description = "Not signed in (code `unauthorized` or the code of the authentication module), or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing both `kernel.data.export` and `kernel.tenants.operate` (`permission_denied`), or platform staff targeting another tenant without having entered it under a support access grant (`kernel.export_needs_tenant_access`), or the tenant is suspended (`tenant_suspended`). An API key or OAuth client cannot take a copy of the data: `step_up_not_delegable`.", body = Problem),
        (status = 503, description = "The tenant is still being prepared, or its database is being upgraded; code `tenant_maintenance`.", body = Problem),
        (status = 404, description = "No such tenant or export; code `tenant_not_found` or `kernel.export_not_found`.", body = Problem),
        (status = 409, description = "The export is not `ready`; code `kernel.export_not_ready`.", body = Problem),
    )
)]
async fn download_export(
    State(exports): State<Arc<TenantExports>>,
    principal: Principal,
    Path((id, export_id)): Path<(String, Uuid)>,
) -> Result<Response, Error> {
    // Trước khi tra khách, như `request_export`.
    fresh(&principal)?;
    let tenant = allowed(&exports, &principal, &id).await?;
    exports.content(Actor::from(&principal), tenant, export_id).await
}

/// Create a download link for a data export.
///
/// Same permissions as `POST /tenants/{id}/exports`. The link works without signing in for 24
/// hours (to open in a browser); a new link replaces the previous one. Links work only while the tenant is
/// active, so none is created for a suspended tenant, even for platform staff: download with
/// `GET /tenants/{id}/exports/{export_id}/content` instead.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`): the link hands out every record of the
/// tenant, personal data included.
#[utoipa::path(
    post,
    path = "/tenants/{id}/exports/{export_id}/link",
    extensions(("x-approval" = json!("agent")), ("x-permissions" = json!(["kernel.data.export", "kernel.tenants.operate"]))),
    operation_id = "create_tenant_export_link",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant."), ("export_id" = Uuid, Path, description = "Id of the export.")),
    responses(
        (status = 200, description = "The link.", body = Data<TenantExportLink>),
        (status = 401, description = "Not signed in (code `unauthorized` or the code of the authentication module), or the sign-in is not recent: code `step_up_required`, confirm with `POST /api/v1/auth/me/reauth` and retry.", body = Problem),
        (status = 403, description = "Missing both `kernel.data.export` and `kernel.tenants.operate` (`permission_denied`), or platform staff targeting another tenant without having entered it under a support access grant (`kernel.export_needs_tenant_access`), or the tenant is suspended (`tenant_suspended`). An API key or OAuth client cannot take a copy of the data: `step_up_not_delegable`.", body = Problem),
        (status = 503, description = "The tenant is still being prepared, or its database is being upgraded; code `tenant_maintenance`.", body = Problem),
        (status = 404, description = "No such tenant or export; code `tenant_not_found` or `kernel.export_not_found`.", body = Problem),
        (status = 409, description = "The export is not `ready`; code `kernel.export_not_ready`.", body = Problem),
    )
)]
async fn export_link(
    State(exports): State<Arc<TenantExports>>,
    principal: Principal,
    Path((id, export_id)): Path<(String, Uuid)>,
) -> Result<crate::http::output::NoStore<Data<TenantExportLink>>, Error> {
    let tenant = allowed(&exports, &principal, &id).await?;
    fresh(&principal)?;
    // Link mang token tải toàn bộ dữ liệu của khách: `no-store`, lớp idempotency không lưu nó.
    let link = exports.link(Actor::from(&principal), tenant, export_id).await?;
    Ok(crate::http::output::NoStore(Data { data: link }))
}

/// The download link of a data export.
#[derive(Debug, Deserialize, Validate, IntoParams)]
#[into_params(parameter_in = Query)]
struct LinkQuery {
    /// The token from `POST /tenants/{id}/exports/{export_id}/link`.
    #[validate(length(min = 1, max = 200))]
    token: String,
}

/// Download a data export with a link.
///
/// No sign-in: the token in the link is the permission. Wrong, replaced and expired links answer
/// the same 404.
#[utoipa::path(
    get,
    path = "/exports/download",
    extensions(("x-public" = json!(true))),
    operation_id = "download_tenant_export_by_link",
    params(LinkQuery),
    responses(
        (status = 200, description = "The file.", body = String, content_type = "application/x-ndjson"),
        (status = 403, description = "The tenant is suspended; code `tenant_suspended`.", body = Problem),
        (status = 404, description = "The link is wrong, replaced or expired; code `kernel.export_link_invalid`.", body = Problem),
        (status = 409, description = "The export was deleted after its retention days; code `kernel.export_not_ready`.", body = Problem),
        (status = 503, description = "The tenant is still being prepared, or its database is being upgraded; code `tenant_maintenance`.", body = Problem),
    )
)]
async fn download_by_link(
    State(exports): State<Arc<TenantExports>>,
    origin: Option<axum::Extension<crate::http::OriginGrant>>,
    Query(query): Query<LinkQuery>,
) -> Result<Response, Error> {
    let origin = match origin {
        Some(axum::Extension(crate::http::OriginGrant::Tenant(owner))) => Some(owner),
        _ => None,
    };
    exports.content_by_token_for(&query.token, origin).await
}

// ---- MCP -------------------------------------------------------------------------------------

#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportTenantInput {
    /// Id or slug of the tenant; your own tenant when left out.
    tenant: Option<String>,
}

#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportRef {
    /// Id or slug of the tenant; your own tenant when left out.
    tenant: Option<String>,
    /// Id of the export.
    export_id: Uuid,
}

/// Which tenant's exports to list.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListExportsInput {
    /// Id or slug of the tenant; your own tenant when left out.
    tenant: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// Same permissions as the REST routes: `kernel.data.export`, or `kernel.tenants.operate` for platform staff;
/// [`allowed`] then decides on the tenant, exactly as for REST.
pub(crate) fn tools(exports: Arc<TenantExports>) -> Vec<crate::mcp::Tool> {
    use crate::mcp::Tool;
    // Hạn lưu file tính từ lúc lượt xuất xong, nên task (tính từ lúc tạo) sống ít nhất chừng này.
    let kept = exports.retention.unsigned_abs();
    let (start, get, cancel) = (exports.clone(), exports.clone(), exports.clone());
    let (list, link) = (exports.clone(), exports);
    let own = |principal: &Principal, tenant: Option<String>| {
        tenant.unwrap_or_else(|| principal.tenant_id().to_string())
    };
    vec![
        Tool::new(
            "export_tenant",
            "Start an export of all the data of a tenant (yours by default) into one JSON Lines file, \
             in the background; follow it with `kernel.get_tenant_export` until it is `ready`, \
             then get a download link with `kernel.create_tenant_export_link`. Needs a person who signed in a \
             moment ago: API keys and OAuth clients do not get this tool.",
            move |_tenant: TenantContext, principal: Principal, input: ExportTenantInput| {
                let exports = start.clone();
                async move {
                    let id = own(&principal, input.tenant);
                    fresh(&principal)?;
                    let tenant = allowed(&exports, &principal, &id).await?;
                    exports.request(Actor::from(&principal), tenant, "manual").await
                }
            },
        )
        .requires(DATA_EXPORT)
        .or_requires(crate::builtin::TENANTS_OPERATE)
        // `fresh` luôn từ chối API key và client OAuth: không mời một lời gọi chắc chắn hỏng.
        .not_for_api_keys()
        .runs_in_background(
            crate::mcp::Background::new("get_tenant_export", "status", |export| {
                Some(serde_json::json!({
                    "tenant": export.get("tenant_id")?,
                    "export_id": export.get("id")?,
                }))
            })
            .working(&["pending", "running"])
            .completed(&["ready"])
            .cancelled(&["cancelled"])
            .expired(&["expired"])
            .cancel_with("cancel_tenant_export")
            .kept_for(kept),
        ),
        Tool::new(
            "get_tenant_export",
            "Get a data export of a tenant: its `status` (`pending`, `running`, `ready`, `failed`, \
             `expired`), rows per table and size.",
            move |_tenant: TenantContext, principal: Principal, input: ExportRef| {
                let exports = get.clone();
                async move {
                    let id = own(&principal, input.tenant);
                    let tenant = allowed(&exports, &principal, &id).await?;
                    exports.get(tenant, input.export_id).await
                }
            },
        )
        .requires(DATA_EXPORT)
        .or_requires(crate::builtin::TENANTS_OPERATE)
        .read_only(),
        Tool::new(
            "cancel_tenant_export",
            "Cancel a data export of a tenant that is still `pending` or `running`: it stops within a \
             few seconds and its partial file is deleted. Only the person who asked for it, or platform \
             staff. Cancelling again returns it unchanged.",
            move |_tenant: TenantContext, principal: Principal, input: ExportRef| {
                let exports = cancel.clone();
                async move {
                    let id = own(&principal, input.tenant);
                    let tenant = allowed(&exports, &principal, &id).await?;
                    let operator = is_staff(&principal);
                    exports.cancel(Actor::from(&principal), operator, tenant, input.export_id).await
                }
            },
        )
        .requires(DATA_EXPORT)
        .or_requires(crate::builtin::TENANTS_OPERATE)
        .idempotent(),
        Tool::new(
            "list_tenant_exports",
            "List the data exports of a tenant (yours by default), newest first, with their status.",
            move |_tenant: TenantContext, principal: Principal, input: ListExportsInput| {
                let exports = list.clone();
                async move {
                    let page = crate::mcp::PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let id = own(&principal, input.tenant);
                    let tenant = allowed(&exports, &principal, &id).await?;
                    exports.page(tenant, &page).await
                }
            },
        )
        .requires(DATA_EXPORT)
        .or_requires(crate::builtin::TENANTS_OPERATE)
        .read_only(),
        // Tool không trả nội dung file (có thể rất lớn, nhị phân với agent): trả link tải 24 giờ, như REST.
        Tool::new(
            "create_tenant_export_link",
            "Create a download link for a `ready` data export of a tenant: it works without signing in for 24 \
             hours, and a new link replaces the previous one. This is how to get the file's content. An AI agent's \
             call waits for a person's approval; any other API key or OAuth client is refused \
             (`step_up_not_delegable`).",
            move |_tenant: TenantContext, principal: Principal, input: ExportRef| {
                let exports = link.clone();
                async move {
                    let id = own(&principal, input.tenant);
                    let tenant = allowed(&exports, &principal, &id).await?;
                    fresh(&principal)?;
                    exports.link(Actor::from(&principal), tenant, input.export_id).await
                }
            },
        )
        .requires(DATA_EXPORT)
        .or_requires(crate::builtin::TENANTS_OPERATE)
        // Link là quyền tải toàn bộ dữ liệu của khách: không lưu ở lớp idempotency, không cache; agent gọi thì phải
        // có người duyệt (như REST), để dữ liệu cá nhân của cả khách không tự đi vào ngữ cảnh của agent.
        .returns_secret()
        .requires_approval_for_agent(),
    ]
}
