//! Endpoint REST của module `organizations`, dưới `/api/v1/organizations`. Handler chỉ: lấy dữ
//! liệu vào → kiểm permission → gọi service → trả envelope. Phạm vi theo nút do service kiểm.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageQuery, PageRequest, page_of};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::permissions::{TYPES_MANAGE, UNITS_MANAGE, UNITS_READ, UNITS_WRITE};
use crate::service::{
    NewUnit, NewUnitType, OrgService, UnitChanges, UnitFilter, UnitRow, UnitTypeRow,
};

pub(crate) fn routes(service: Arc<OrgService>) -> Routes {
    routes![
        list_units,
        create_unit,
        get_unit,
        update_unit,
        list_ancestors,
        move_unit,
        change_unit_status,
        list_unit_types,
        create_unit_type,
        get_unit_type,
        update_unit_type,
        delete_unit_type,
    ]
    .merge(crate::http_groups::routes())
    .merge(crate::http_settings::routes())
    .with_state(service)
}

/// Status of a unit. Only an `active` unit whose units above are all `active` can be written to.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UnitStatusValue {
    Pending,
    Active,
    Suspended,
    Archived,
}

/// A unit of the organization tree of the tenant (head office, region, store, warehouse…).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UnitResponse {
    /// Id of the unit. The root unit has the id of the tenant.
    id: Uuid,
    /// The unit above; `null` only for the root.
    parent_id: Option<Uuid>,
    /// Code of the unit type (see `GET /api/v1/organizations/unit-types`); `tenant` for the root.
    #[schema(example = "store")]
    unit_type: String,
    #[schema(example = "Store District 1")]
    name: String,
    /// Internal code, unique in the tenant when set.
    #[schema(example = "HCM-001")]
    code: Option<String>,
    #[schema(value_type = UnitStatusValue)]
    status: String,
    /// Why the status was last changed, when given.
    status_reason: Option<String>,
    /// Postal address of the unit, checked against the official administrative units; `null` when none.
    address: Option<autoxide_address::api::Address>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the unit (it changes with every edit): the `ETag` of the REST responses. Send it back as `version` of
    /// the MCP tool `update_unit`.
    #[schema(example = "1796112000000000")]
    version: String,
}

/// One step of the path from the root to a unit (for a breadcrumb such as "Company › Branch › Department").
///
/// Only identifies the unit. Status, code and the rest need read access to that unit itself
/// (`GET /units/{id}`).
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UnitCrumb {
    /// Id of the unit.
    id: Uuid,
    /// Code of the unit type.
    #[schema(example = "region")]
    unit_type: String,
    /// Name of the unit.
    #[schema(example = "Region North")]
    name: String,
}

impl From<UnitRow> for UnitCrumb {
    fn from(row: UnitRow) -> Self {
        UnitCrumb { id: row.id, unit_type: row.unit_type, name: row.name }
    }
}

impl From<UnitRow> for UnitResponse {
    fn from(row: UnitRow) -> Self {
        UnitResponse {
            id: row.id,
            parent_id: row.parent_id,
            unit_type: row.unit_type,
            name: row.name,
            code: row.code,
            status: row.status,
            status_reason: row.status_reason,
            address: crate::service::stored_address(row.address.as_deref()),
            created_at: row.created_at,
            updated_at: row.updated_at,
            version: autoxide_kernel::unstable::version::text(row.updated_at),
        }
    }
}

/// A kind of unit the tenant uses, e.g. `store` or `warehouse`.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UnitTypeResponse {
    #[schema(example = "store")]
    code: String,
    #[schema(example = "Store")]
    name: String,
    description: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the unit type (it changes with every edit): the `ETag` of the REST responses. Send it back as `version`
    /// of the MCP tools that change or delete the type.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<UnitTypeRow> for UnitTypeResponse {
    fn from(row: UnitTypeRow) -> Self {
        UnitTypeResponse {
            code: row.code,
            name: row.name,
            description: row.description,
            created_at: row.created_at,
            updated_at: row.updated_at,
            version: autoxide_kernel::unstable::version::text(row.updated_at),
        }
    }
}

/// Which units to list.
#[derive(Debug, Default, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct UnitsQuery {
    /// Only the units directly below this unit.
    pub parent_id: Option<Uuid>,
    /// Only the units anywhere below this unit (every depth, not the unit itself), e.g. every store under a region.
    pub under: Option<Uuid>,
    /// Only units of this type (code).
    #[serde(rename = "type")]
    #[param(rename = "type")]
    pub unit_type: Option<String>,
    /// Only units with this status.
    #[param(value_type = Option<UnitStatusValue>, inline)]
    pub status: Option<String>,
    /// Search words: only units whose name or code has every word as the start of one of its words, ignoring case
    /// and accents (`cafe` finds `Café`, `san jose` finds `San José`). Best matches first (the words as whole words in the order typed, then as word starts in that order, then in any order), then by `order` within each group.
    pub q: Option<String>,
}

impl From<UnitsQuery> for UnitFilter {
    fn from(query: UnitsQuery) -> Self {
        UnitFilter {
            parent_id: query.parent_id,
            under: query.under,
            unit_type: query.unit_type,
            status: query.status,
            q: query.q,
        }
    }
}

/// A new unit.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateUnitRequest {
    /// The unit to place it under; you need `organizations.units.write` there.
    pub parent_id: Uuid,
    /// Code of an existing unit type (not `tenant`).
    #[schema(example = "store")]
    pub unit_type: String,
    /// 1 to 200 characters.
    #[schema(example = "Store District 1")]
    pub name: String,
    /// Internal code, 1 to 64 characters, unique in the tenant.
    pub code: Option<String>,
    /// Postal address; the commune must be in force today and in the province. Needs the `address` module
    /// (`organizations.address_unsupported` otherwise).
    #[schema(inline)]
    pub address: Option<autoxide_address::api::AddressInput>,
}

impl From<CreateUnitRequest> for NewUnit {
    fn from(input: CreateUnitRequest) -> Self {
        NewUnit {
            parent_id: input.parent_id,
            unit_type: input.unit_type,
            name: input.name,
            code: input.code.filter(|code| !code.trim().is_empty()),
            address: input.address,
        }
    }
}

/// Changes to a unit; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateUnitRequest {
    /// New name, 1 to 200 characters.
    pub name: Option<String>,
    /// New internal code, 1 to 64 characters; an empty string removes the code.
    pub code: Option<String>,
    /// New unit type (its code, see `GET /api/v1/organizations/unit-types`); not `tenant`, and not for the root.
    /// Counts against the new type's limit (`organizations.units.<type>`) and frees a slot of the old one.
    pub unit_type: Option<String>,
    /// New postal address (checked as on create).
    #[schema(inline)]
    pub address: Option<autoxide_address::api::AddressInput>,
    /// `true` removes the address; not together with `address`.
    pub remove_address: Option<bool>,
}

impl From<UpdateUnitRequest> for UnitChanges {
    fn from(input: UpdateUnitRequest) -> Self {
        UnitChanges {
            name: input.name,
            code: input.code.map(|code| Some(code).filter(|code| !code.trim().is_empty())),
            unit_type: input.unit_type,
            address: input.address,
            remove_address: input.remove_address.unwrap_or(false),
        }
    }
}

/// Where to move a unit.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveUnitRequest {
    /// The new parent; you need `organizations.units.write` there too.
    pub parent_id: Uuid,
}

/// A new status for a unit.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnitStatusRequest {
    #[schema(value_type = UnitStatusValue)]
    pub status: String,
    /// Why, up to 500 characters; kept with the unit and in the audit log.
    pub reason: Option<String>,
}

/// A new unit type.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateUnitTypeRequest {
    /// A lower-case letter, then up to 31 lower-case letters, digits or `_`. `tenant` is reserved.
    #[schema(example = "store")]
    pub code: String,
    /// 1 to 100 characters.
    #[schema(example = "Store")]
    pub name: String,
    /// Up to 1000 characters.
    #[serde(default)]
    pub description: String,
}

impl From<CreateUnitTypeRequest> for NewUnitType {
    fn from(input: CreateUnitTypeRequest) -> Self {
        NewUnitType { code: input.code, name: input.name, description: input.description }
    }
}

/// Changes to a unit type; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateUnitTypeRequest {
    /// 1 to 100 characters.
    pub name: Option<String>,
    /// Up to 1000 characters.
    pub description: Option<String>,
}

/// List the organization units in your scope.
///
/// Requires `organizations.units.read`; you see the units your scope covers (your unit, the units
/// below it, or the whole tenant). Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/units",
    permission = "organizations.units.read",
    operation_id = "list_units",
    params(UnitsQuery, PageQuery),
    responses(
        (status = 200, description = "One page of units.", body = Page<UnitResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.units.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A filter or paging parameter is invalid, e.g. `parent_id` is not a UUID; code `validation_failed`, every problem in `errors`.", body = Problem),
    )
)]
async fn list_units(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<UnitsQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<UnitResponse>, Error> {
    principal.may_attempt(&UNITS_READ)?;
    let page =
        service.list(&tenant, &principal, &filter.into(), &PageRequest::try_from(page)?).await?;
    Ok(page.map(UnitResponse::from))
}

/// Create an organization unit.
///
/// Requires `organizations.units.write` at the parent. The unit is `active` when you also have
/// `organizations.units.manage` at the parent; otherwise it is `pending` until someone who has
/// approves it (`POST /units/{id}/status`).
#[endpoint(
    post,
    path = "/units",
    permission = "organizations.units.write",
    operation_id = "create_unit",
    request_body = CreateUnitRequest,
    responses(
        (status = 201, description = "Created.", body = Data<UnitResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.units.write` (`permission_denied`), the parent is outside your scope (`org_out_of_scope`), or the parent is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "The parent does not exist (`org_not_found`) or the unit type does not exist (`organizations.unit_type_not_found`).", body = Problem),
        (status = 409, description = "Another unit has this code; code `organizations.unit_code_taken`.", body = Problem),
        (status = 422, description = "A value is invalid (see `errors`), or the tree would be too deep (`org_depth_exceeded`).", body = Problem),
    )
)]
async fn create_unit(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateUnitRequest>,
) -> Result<Created<UnitResponse>, Error> {
    principal.may_attempt(&UNITS_WRITE)?;
    let row = service.create(&tenant, &principal, input.into()).await?;
    Ok(Created::new(format!("/organizations/units/{}", row.id), row.into()))
}

/// Get an organization unit.
///
/// Requires `organizations.units.read` covering the unit; a unit outside your scope answers 404.
#[endpoint(
    get,
    path = "/units/{id}",
    permission = "organizations.units.read",
    operation_id = "get_unit",
    params(("id" = Uuid, Path, description = "Id of the unit.")),
    responses(
        (status = 200, description = "The unit.", body = Data<UnitResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.units.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such unit in your scope; code `organizations.unit_not_found`.", body = Problem),
    )
)]
async fn get_unit(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<UnitResponse>, Error> {
    principal.may_attempt(&UNITS_READ)?;
    let row = service.get(&tenant, &principal, id).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Rename an organization unit, change its code or its unit type.
///
/// Requires `organizations.units.write` covering the unit; the unit and every unit above it must
/// be active. A new `unit_type` must exist in the tenant; the root keeps type `tenant`. The unit then
/// counts against the new type's limit instead of the old one's (the general unit limit does not change).
#[endpoint(
    patch,
    path = "/units/{id}",
    permission = "organizations.units.write",
    operation_id = "update_unit",
    params(("id" = Uuid, Path, description = "Id of the unit."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdateUnitRequest,
    responses(
        (status = 200, description = "The unit after the change.", body = Data<UnitResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.units.write` (`permission_denied`), the unit is not active (`org_frozen`), or the plan allows no more units of the new type (`limit_exceeded`).", body = Problem),
        (status = 404, description = "No such unit in your scope (`organizations.unit_not_found`), or no such unit type (`organizations.unit_type_not_found`).", body = Problem),
        (status = 409, description = "Another unit has this code (`organizations.unit_code_taken`), the root's type cannot change (`org_root_immutable`), or the unit changed while the request ran (`organizations.unit_changed`: get it again and retry).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid (`unit_type` `tenant` is reserved for the root); see `errors`.", body = Problem),
    )
)]
async fn update_unit(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateUnitRequest>,
) -> Result<Tagged<UnitResponse>, Error> {
    principal.may_attempt(&UNITS_WRITE)?;
    let expected = if_match.expected()?;
    let row = service.update(&tenant, &principal, id, input.into(), expected).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// List the path above an organization unit.
///
/// Requires `organizations.units.read` covering the unit. Returns only `id`, `name` and `unit_type`
/// of every unit above it, even those you cannot read, so you can show "Company › Branch › Department";
/// read a unit for its other fields. Nearest first, ending with the root (`order=desc`: from the root
/// down); paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/units/{id}/ancestors",
    permission = "organizations.units.read",
    operation_id = "list_unit_ancestors",
    params(("id" = Uuid, Path, description = "Id of the unit."), NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the units above, nearest first; empty for the root.", body = Page<UnitCrumb>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.units.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such unit in your scope; code `organizations.unit_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_ancestors(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<UnitCrumb>, Error> {
    principal.may_attempt(&UNITS_READ)?;
    unit_ancestors_page(&service, &tenant, &principal, id, &PageRequest::try_from(page)?).await
}

/// Một trang tổ tiên của nút `id` (REST và tool `organizations.list_unit_ancestors`).
pub(crate) async fn unit_ancestors_page(
    service: &OrgService,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    page: &PageRequest,
) -> Result<Page<UnitCrumb>, Error> {
    let rows = service.ancestors(tenant, principal, id).await?;
    // Chuỗi tổ tiên có trần theo độ sâu của cây (không lớn dần theo dữ liệu) và thứ tự là khoảng cách
    // tới nút, không phải cột nào: phân trang trong bộ nhớ, khoá là khoảng cách.
    let rows: Vec<(String, UnitRow)> =
        rows.into_iter().enumerate().map(|(step, row)| (format!("{step:05}"), row)).collect();
    Ok(page_of(rows, |(step, _)| step.clone(), page)?.map(|(_, row)| UnitCrumb::from(row)))
}

/// Move an organization unit, with everything below it, under another parent.
///
/// Requires `organizations.units.write` covering the unit and the new parent; both must be active. The move
/// must not give you a permission on the unit that you do not have now (for example one you hold only in
/// the new parent's branch): ask someone who already has it on the unit to move it.
#[endpoint(
    post,
    path = "/units/{id}/move",
    permission = "organizations.units.write",
    operation_id = "move_unit",
    params(("id" = Uuid, Path, description = "Id of the unit.")),
    request_body = MoveUnitRequest,
    responses(
        (status = 200, description = "The unit after the move.", body = Data<UnitResponse>),
        (status = 401, description = "Not signed in, or the move changes the inherited value of a setting that needs a recent sign-in (`step_up_required`); see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission (`permission_denied`), the new parent is outside your scope (`org_out_of_scope`), a unit is not active (`org_frozen`), the move would widen your own access, or that of the person behind an API key or app (`organizations.move_widens_access`; `organizations.move_needs_session` when it cannot tell), or it changes such a setting with an API key or OAuth client (`step_up_not_delegable`) or from an automation rule (`step_up_not_automatable`).", body = Problem),
        (status = 404, description = "No such unit in your scope (`organizations.unit_not_found`), or the new parent does not exist (`org_not_found`).", body = Problem),
        (status = 409, description = "The root cannot move; code `org_root_immutable`.", body = Problem),
        (status = 422, description = "The new parent is the unit itself or below it (`org_cycle`), the tree would be too deep (`org_depth_exceeded`), or the values the moved branch would inherit break a rule between settings (`validation_failed`, as when saving them).", body = Problem),
    )
)]
async fn move_unit(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<MoveUnitRequest>,
) -> Result<Data<UnitResponse>, Error> {
    principal.may_attempt(&UNITS_WRITE)?;
    let row = service.relocate(&tenant, &principal, id, input.parent_id).await?;
    Ok(Data { data: row.into() })
}

/// Approve, reject, suspend, archive or reactivate an organization unit.
///
/// Requires `organizations.units.manage` covering the unit. Allowed: `pending → active` (approve),
/// `pending → archived` (reject; give the `reason`), `active ↔ suspended`, `active` or `suspended → archived`, `archived → active`. While a unit is
/// not active, nothing can be written to it or to any unit below it. A unit is archived only once
/// every child unit is archived (or moved away), and reactivated only under a parent that is not archived.
#[endpoint(
    post,
    path = "/units/{id}/status",
    permission = "organizations.units.manage",
    operation_id = "change_unit_status",
    params(("id" = Uuid, Path, description = "Id of the unit.")),
    request_body = UnitStatusRequest,
    responses(
        (status = 200, description = "The unit after the change.", body = Data<UnitResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.units.manage` (`permission_denied`), or it does not cover this unit (`org_out_of_scope`).", body = Problem),
        (status = 404, description = "No such unit in your scope; code `organizations.unit_not_found`.", body = Problem),
        (status = 409, description = "The change is not allowed from the current status (`organizations.invalid_transition`), the unit is the root (`org_root_immutable`), archiving a unit with child units not archived (`organizations.unit_has_children`), or reactivating a unit under an archived parent (`organizations.parent_archived`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn change_unit_status(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<UnitStatusRequest>,
) -> Result<Data<UnitResponse>, Error> {
    principal.may_attempt(&UNITS_MANAGE)?;
    let row = service.change_status(&tenant, &principal, id, &input.status, input.reason).await?;
    Ok(Data { data: row.into() })
}

/// List the unit types of the tenant.
///
/// Requires `organizations.units.read`. By code (in the database's text order) unless
/// `order=desc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/unit-types",
    permission = "organizations.units.read",
    operation_id = "list_unit_types",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the unit types of the tenant, by code.", body = Page<UnitTypeResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.units.read`; code `permission_denied`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_unit_types(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<UnitTypeResponse>, Error> {
    principal.may_attempt(&UNITS_READ)?;
    let page = PageRequest::try_from(page)?;
    let rows = service.list_types(&tenant, &principal, &page).await?;
    Ok(rows.map(UnitTypeResponse::from))
}

/// Create a unit type.
///
/// Requires `organizations.types.manage`.
#[endpoint(
    post,
    path = "/unit-types",
    permission = "organizations.types.manage",
    operation_id = "create_unit_type",
    request_body = CreateUnitTypeRequest,
    responses(
        (status = 201, description = "Created.", body = Data<UnitTypeResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.types.manage`; code `permission_denied`.", body = Problem),
        (status = 409, description = "A unit type with this code exists; code `organizations.unit_type_taken`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_unit_type(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateUnitTypeRequest>,
) -> Result<Created<UnitTypeResponse>, Error> {
    principal.require(&TYPES_MANAGE)?;
    let row = service.create_type(&tenant, &principal, input.into()).await?;
    Ok(Created::new(format!("/organizations/unit-types/{}", row.code), row.into()))
}

/// Get a unit type.
///
/// Requires `organizations.units.read` (any scope).
#[endpoint(
    get,
    path = "/unit-types/{code}",
    permission = "organizations.units.read",
    operation_id = "get_unit_type",
    params(("code" = String, Path, description = "Code of the unit type.")),
    responses(
        (status = 200, description = "The unit type.", body = Data<UnitTypeResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.units.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such unit type; code `organizations.unit_type_not_found`.", body = Problem),
    )
)]
async fn get_unit_type(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(code): Path<String>,
) -> Result<Tagged<UnitTypeResponse>, Error> {
    principal.may_attempt(&UNITS_READ)?;
    let row = service.get_type(&tenant, &principal, &code).await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Rename a unit type or change its description.
///
/// Requires `organizations.types.manage`.
#[endpoint(
    put,
    path = "/unit-types/{code}",
    permission = "organizations.types.manage",
    operation_id = "update_unit_type",
    params(("code" = String, Path, description = "Code of the unit type."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if nobody changed the record since; otherwise `412`.")),
    request_body = UpdateUnitTypeRequest,
    responses(
        (status = 200, description = "The unit type after the change.", body = Data<UnitTypeResponse>, headers(("ETag" = String, description = "Version of the record: send it back in `If-Match` when changing it."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.types.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such unit type; code `organizations.unit_type_not_found`.", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn update_unit_type(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(code): Path<String>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateUnitTypeRequest>,
) -> Result<Tagged<UnitTypeResponse>, Error> {
    principal.require(&TYPES_MANAGE)?;
    let expected = if_match.expected()?;
    let row = service
        .update_type(&tenant, &principal, &code, input.name, input.description, expected)
        .await?;
    Ok(Tagged { version: row.updated_at, data: row.into() })
}

/// Delete a unit type.
///
/// Requires `organizations.types.manage`. A type still used by a unit cannot be deleted.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/unit-types/{code}",
    permission = "organizations.types.manage",
    approval = "agent",
    operation_id = "delete_unit_type",
    params(("code" = String, Path, description = "Code of the unit type."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the record is deleted only if nobody changed it since; otherwise `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.types.manage`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such unit type; code `organizations.unit_type_not_found`.", body = Problem),
        (status = 409, description = "Units still use this type, so it stays (`organizations.unit_type_in_use`), or it is the type of the root (`organizations.unit_type_reserved`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the record changed since you read it. Get it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn delete_unit_type(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(code): Path<String>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.require(&TYPES_MANAGE)?;
    service.delete_type(&tenant, &principal, &code, if_match.expected()?).await?;
    Ok(NoContent)
}
