//! REST handlers and MCP tools of tenant management: they call exactly the `TenantAdmin` functions.
//! Moved out of `admin.rs` unchanged.

use super::*;

// --- REST -----------------------------------------------------------------------------------

/// Get my tenant.
///
/// Requires signing in, no permission. The tenant the request is for — the one of the caller, or
/// the one entered with `Autoxide-Tenant` by platform staff — and the mode of the installation.
#[utoipa::path(
    get,
    path = "/tenant",
    extensions(("x-permissions" = json!([]))),
    operation_id = "get_current_tenant",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The tenant of the request.", body = Data<CurrentTenant>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
    )
)]
async fn get_current_tenant(
    State(admin): State<Arc<TenantAdmin>>,
    tenant: TenantContext,
    _principal: Principal,
) -> Data<CurrentTenant> {
    Data { data: admin.current(&tenant) }
}

/// List the tenants of the platform.
///
/// Requires `kernel.tenants.read` and an account of the platform tenant (not one entered with
/// `Autoxide-Tenant`). Newest first unless `order=asc`.
#[utoipa::path(
    get,
    path = "/tenants",
    extensions(("x-permissions" = json!(["kernel.tenants.read"]))),
    operation_id = "list_tenants",
    security(("bearer" = [])),
    params(PageQuery, TenantFilter),
    responses(
        (status = 200, description = "One page of tenants.", body = Page<Tenant>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.tenants.read` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 422, description = "A filter or paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_tenants(
    State(admin): State<Arc<TenantAdmin>>,
    principal: Principal,
    Query(page): Query<PageQuery>,
    Query(filter): Query<TenantFilter>,
) -> Result<Page<Tenant>, Error> {
    principal.require(&TENANTS_READ)?;
    require_platform(&principal)?;
    admin.list(&filter, &PageRequest::try_from(page)?).await
}

/// Create a tenant.
///
/// Requires `kernel.tenants.manage` and an account of the platform tenant. Creates the tenant and
/// prepares it (every module sets up what a new tenant needs) before answering. Retry safely with
/// an `Idempotency-Key` header.
#[utoipa::path(
    post,
    path = "/tenants",
    extensions(("x-permissions" = json!(["kernel.tenants.manage"]))),
    operation_id = "create_tenant",
    security(("bearer" = [])),
    request_body = NewTenant,
    responses(
        (status = 201, description = "The tenant, ready to use.", body = Data<Tenant>),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.tenants.manage` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such placement or parent; code `tenant_placement_not_found` or `tenant_not_found`.", body = Problem),
        (status = 409, description = "The slug is taken (`tenant_slug_taken`), the installation runs one tenant (`tenant_single_mode`), the placement has migrations to apply (`tenant_placement_behind`), the parent is not set up yet, merged, deleted or set aside to be deleted (`tenant_parent_unavailable`) or being deleted (`tenant_provisioning_busy`), or the parent is at the deepest level of the tenant tree (`tenant_too_deep`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_tenant(
    State(admin): State<Arc<TenantAdmin>>,
    principal: Principal,
    crate::http::ValidJson(input): crate::http::ValidJson<NewTenant>,
) -> Result<Created<Tenant>, Error> {
    principal.require(&TENANTS_MANAGE)?;
    require_platform(&principal)?;
    let tenant = admin.create(Actor::from(&principal), input).await?;
    Ok(Created::new(format!("/kernel/tenants/{}", tenant.id), tenant))
}

/// Get a tenant.
///
/// Requires `kernel.tenants.read` and an account of the platform tenant.
#[utoipa::path(
    get,
    path = "/tenants/{id}",
    extensions(("x-permissions" = json!(["kernel.tenants.read"]))),
    operation_id = "get_tenant",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant.")),
    responses(
        (status = 200, description = "The tenant.", body = Data<Tenant>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.tenants.read` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such tenant; code `tenant_not_found`.", body = Problem),
    )
)]
async fn get_tenant(
    State(admin): State<Arc<TenantAdmin>>,
    principal: Principal,
    Path(id): Path<String>,
) -> Result<Tagged<Tenant>, Error> {
    principal.require(&TENANTS_READ)?;
    require_platform(&principal)?;
    let tenant = admin.get(&id).await?;
    Ok(Tagged { version: tenant.updated_at, data: tenant })
}

/// Rename, suspend or resume a tenant.
///
/// Requires `kernel.tenants.manage` and an account of the platform tenant. A suspended tenant
/// answers every request with `403 tenant_suspended` (other servers see the change within
/// `AUTOXIDE_TENANCY_CACHE_SECONDS`). The platform tenant cannot be suspended. A deleted or merged
/// tenant cannot be changed (final status); only an `active` or `suspended` tenant changes status by
/// hand (a provisioning tenant becomes active only once provisioned, or can be deleted as it is).
#[utoipa::path(
    patch,
    path = "/tenants/{id}",
    extensions(("x-permissions" = json!(["kernel.tenants.manage"]))),
    operation_id = "update_tenant",
    security(("bearer" = [])),
    params(("id" = String, Path, description = "Id or slug of the tenant."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = TenantChanges,
    responses(
        (status = 200, description = "The tenant after the change.", body = Data<Tenant>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; code `unauthorized` or the code of the authentication module.", body = Problem),
        (status = 403, description = "Missing permission `kernel.tenants.manage` (`permission_denied`), or not an account of the platform tenant (`tenant_platform_only`).", body = Problem),
        (status = 404, description = "No such tenant; code `tenant_not_found`.", body = Problem),
        (status = 409, description = "The tenant cannot change now: it is being moved (`tenant_moving`); it is deleted, merged into another tenant or set aside to be deleted (`abandoned`), a final status (`tenant_status_final`); its status is driven by provisioning or a split / merge (`tenant_status_locked`); or it cannot be made `active` while its data, or a copy of it, is being deleted (`tenant_provisioning_busy`).", body = Problem),
        (status = 412, description = "`If-Match` does not match, or another change of the tenant was saved while this one was being made; code `precondition_failed`. Read the tenant again and retry.", body = Problem),
        (status = 422, description = "A value is invalid; every problem is listed in `errors` (code `validation_failed`). Making the platform tenant read-only or suspending it is refused this way, on the field `read_only` or `status`.", body = Problem),
    )
)]
async fn update_tenant(
    State(admin): State<Arc<TenantAdmin>>,
    principal: Principal,
    Path(id): Path<String>,
    if_match: IfMatch,
    crate::http::ValidJson(changes): crate::http::ValidJson<TenantChanges>,
) -> Result<Tagged<Tenant>, Error> {
    principal.require(&TENANTS_MANAGE)?;
    require_platform(&principal)?;
    let expected = if_match.expected()?;
    // ID hay slug, như `GET /tenants/{id}`, `…/settings` và `…/move`.
    let id = admin.get(&id).await?.id;
    let tenant = admin.update(Actor::from(&principal), id, changes, expected).await?;
    Ok(Tagged { version: tenant.updated_at, data: tenant })
}

/// Routes under `/api/v1/kernel`.
pub(crate) fn routes(admin: Arc<TenantAdmin>) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(get_current_tenant))
        .routes(routes!(list_tenants, create_tenant))
        .routes(routes!(get_tenant, update_tenant))
        .routes(routes!(placement_list::list_placements))
        .merge(super::super::erasure::routes())
        .with_state(admin)
}

// Đầu vào của tool `get_tenant`.
/// Which tenant to get.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TenantRef {
    /// Id or slug of the tenant.
    #[validate(length(min = 1, max = 63))]
    tenant: String,
}

// Đầu vào của tool `list_tenants`: bộ lọc và tham số trang của `GET /tenants`, phẳng.
/// Which tenants to list, and what to add to each.
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTenantsInput {
    /// Only tenants in this state: `provisioning`, `active`, `suspended`, `maintenance`, `moving`, `abandoned`,
    /// `merged` or `deleted`.
    status: Option<String>,
    /// Only children of this tenant.
    parent_id: Option<Uuid>,
    /// Only read-only tenants (`true`) or writable ones (`false`).
    read_only: Option<bool>,
    /// Only tenants whose placement is of this kind: `shared` or `dedicated`.
    placement_kind: Option<String>,
    /// Only tenants whose placement is in this state: `ready`, `behind` (migrations pending) or `migrating`.
    schema_state: Option<String>,
    /// Only tenants whose subscription is in this state: `trialing`, `active`, `past_due`, `suspended`, `canceled` or
    /// `deleted`. Subscriptions come with a billing module; without one the page is empty.
    subscription_status: Option<String>,
    /// `true`: only tenants using 80% or more of a limit of their plan. `false` filters nothing.
    near_limit: Option<bool>,
    /// Related records to add to each tenant under `expanded`, comma-separated: `placement`, `subscription`, `usage`.
    #[schema(example = "placement,usage")]
    expand: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

// Đầu vào của tool `update_tenant`: các trường của `PATCH /tenants/{id}`.
/// Which tenant to change, and how; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateTenantInput {
    /// Id or slug of the tenant.
    #[validate(length(min = 1, max = 63))]
    tenant: String,
    /// New name, 1 to 200 characters.
    name: Option<String>,
    /// `active` or `suspended`. A suspended tenant refuses every request, reads included.
    status: Option<String>,
    /// `true`: the tenant can only read; `false`: writable again.
    read_only: Option<bool>,
    /// Why (1 to 500 characters), kept with the change in the audit log.
    reason: Option<String>,
    /// The version of the tenant you read (its `updated_at`, the `ETag` of REST). When given, the change is made only
    /// if nobody changed the tenant since; otherwise `precondition_failed`. Omit to change it without checking.
    version: Option<String>,
}

/// MCP tools: call exactly the functions REST uses.
pub(crate) fn tools(admin: Arc<TenantAdmin>) -> Vec<Tool> {
    let (current, list, get) = (admin.clone(), admin.clone(), admin.clone());
    let (create, update, placements) = (admin.clone(), admin.clone(), admin.clone());
    let mut tools = vec![
        Tool::new(
            "current_tenant",
            "Tell which tenant (customer) this request is for, and whether the installation runs \
             one tenant or many.",
            move |tenant: TenantContext, _principal: Principal, _: NoInput| {
                let current = current.clone();
                async move { Ok::<_, Error>(current.current(&tenant)) }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "list_tenants",
            "List the tenants of the platform, newest first (platform staff only); filter by state, parent, \
             placement, subscription or use of their limits, and add related records with `expand`.",
            move |_tenant: TenantContext, principal: Principal, input: ListTenantsInput| {
                let list = list.clone();
                async move {
                    require_platform(&principal)?;
                    let page = crate::mcp::PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    // Ghi đủ mọi trường (không `..Default`): thêm bộ lọc ở REST mà quên tool thì không biên dịch được.
                    let filter = TenantFilter {
                        status: input.status,
                        parent_id: input.parent_id,
                        read_only: input.read_only,
                        placement_kind: input.placement_kind,
                        schema_state: input.schema_state,
                        subscription_status: input.subscription_status,
                        near_limit: input.near_limit,
                        expand: input.expand,
                    };
                    list.list(&filter, &page).await
                }
            },
        )
        .requires(TENANTS_READ)
        .read_only(),
        Tool::new(
            "get_tenant",
            "Get one tenant of the platform by id or slug (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: TenantRef| {
                let get = get.clone();
                async move {
                    require_platform(&principal)?;
                    get.get(&input.tenant).await
                }
            },
        )
        .requires(TENANTS_READ)
        .read_only(),
        Tool::new(
            "create_tenant",
            "Create a tenant of the platform and prepare it (platform staff only); `placement` names where its \
             data is kept (`main` when omitted).",
            move |_tenant: TenantContext, principal: Principal, input: NewTenant| {
                let create = create.clone();
                async move {
                    require_platform(&principal)?;
                    create.create(Actor::from(&principal), input).await
                }
            },
        )
        .requires(TENANTS_MANAGE),
        Tool::new(
            "update_tenant",
            "Rename, suspend, resume or make read-only one tenant of the platform (platform staff only). A \
             suspended tenant refuses every request; the platform tenant cannot be suspended or made read-only.",
            move |_tenant: TenantContext, principal: Principal, input: UpdateTenantInput| {
                let update = update.clone();
                async move {
                    require_platform(&principal)?;
                    // Cùng kiểm phiên bản như `If-Match` của REST (`version` thiếu = không kiểm), cùng lỗi 412.
                    let expected = crate::version::expected(input.version.as_deref())?;
                    // ID hay slug, như REST.
                    let id = update.get(&input.tenant).await?.id;
                    let changes = TenantChanges {
                        name: input.name,
                        status: input.status,
                        read_only: input.read_only,
                        reason: input.reason,
                    };
                    update.update(Actor::from(&principal), id, changes, expected).await
                }
            },
        )
        .idempotent()
        .requires(TENANTS_MANAGE),
        Tool::new(
            "list_placements",
            "List the placements (databases where tenants' data is kept) by name, without their connection \
             addresses (platform staff only).",
            move |_tenant: TenantContext, principal: Principal, input: crate::mcp::PageInput| {
                let placements = placements.clone();
                async move {
                    require_platform(&principal)?;
                    placements.placements_page(&input.natural_page()?).await
                }
            },
        )
        .requires(PLACEMENTS_READ)
        .read_only(),
    ];
    tools.extend(super::super::erasure::tools(admin));
    tools
}
