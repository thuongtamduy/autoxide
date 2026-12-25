//! Cài đặt theo nút (`/api/v1/organizations/settings`, `/units/{id}/settings`): phần của REST module `organizations`,
//! tách khỏi `http.rs` cho file ngắn. Handler chỉ: lấy dữ liệu vào → kiểm permission → gọi service → trả envelope.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest, page_of};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, MaybeTagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::permissions::{SETTINGS_WRITE, UNITS_READ};
use crate::service::OrgService;
use crate::settings::UnitSetting;

pub(crate) fn routes() -> Routes<Arc<OrgService>> {
    routes![
        list_settings,
        get_unit_settings,
        get_unit_setting,
        set_unit_setting,
        clear_unit_setting
    ]
}

/// A setting that units can set and the units below them inherit.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SettingResponse {
    /// `<module>.<name>`, e.g. `organizations.timezone`.
    #[schema(example = "organizations.timezone")]
    key: String,
    /// What it is for and which values it takes.
    description: String,
    /// The value when no unit sets it; `null`: none.
    default: Option<serde_json::Value>,
    /// The shape of the value as a JSON Schema (`type`: `string`, `boolean`, `integer`, `number`,
    /// `array` or `object`, with `enum`, `pattern`, `items`… where they apply), for building the
    /// right input; `null` when the module does not say. The server checks every value anyway.
    #[schema(value_type = Option<Object>, example = json!({"type": "string", "enum": ["en", "vi"]}))]
    schema: Option<serde_json::Value>,
}

/// The value of a setting at a unit.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UnitSettingResponse {
    /// Key of the setting.
    #[schema(example = "organizations.timezone")]
    key: String,
    /// The value in force; `null` when nothing sets it and it has no default.
    #[schema(example = "Asia/Ho_Chi_Minh")]
    value: Option<serde_json::Value>,
    /// The unit that set this value (this unit or one above it); `null`: the default.
    source_unit_id: Option<Uuid>,
    /// `true` when the value comes from a unit above or the default, not from this unit.
    inherited: bool,
}

impl From<crate::api::EffectiveSetting> for UnitSettingResponse {
    fn from(setting: crate::api::EffectiveSetting) -> Self {
        UnitSettingResponse {
            key: setting.key,
            value: setting.value,
            source_unit_id: setting.source_unit_id.map(|org| org.as_uuid()),
            inherited: setting.inherited,
        }
    }
}

/// The value of one setting at a unit, with the version of the unit's own value.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UnitSettingRecord {
    /// Key of the setting.
    #[schema(example = "organizations.timezone")]
    key: String,
    /// The value in force; `null` when nothing sets it and it has no default.
    #[schema(example = "Asia/Ho_Chi_Minh")]
    value: Option<serde_json::Value>,
    /// The unit that set this value (this unit or one above it); `null`: the default.
    source_unit_id: Option<Uuid>,
    /// `true` when the value comes from a unit above or the default, not from this unit.
    inherited: bool,
    /// Version of the value this unit sets itself: the `ETag` of the REST responses. Send it back as `version` of the
    /// MCP tools that set or clear the setting; `null` while the unit inherits.
    #[schema(example = "1796112000000000")]
    version: Option<String>,
}

impl From<UnitSetting> for UnitSettingRecord {
    fn from(setting: UnitSetting) -> Self {
        UnitSettingRecord {
            key: setting.effective.key,
            value: setting.effective.value,
            source_unit_id: setting.effective.source_unit_id.map(|org| org.as_uuid()),
            inherited: setting.effective.inherited,
            version: setting.version.map(autoxide_kernel::unstable::version::text),
        }
    }
}

fn tagged(setting: UnitSetting) -> MaybeTagged<UnitSettingRecord> {
    MaybeTagged { version: setting.version, data: setting.into() }
}

/// A new value for a setting.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingValueRequest {
    /// The value, checked by the setting (see its description).
    #[schema(example = "Asia/Ho_Chi_Minh")]
    value: serde_json::Value,
}

/// List the settings units can set.
///
/// Any signed-in user. Modules declare them; each unit inherits the value of the nearest unit
/// above that sets it, or the default. By key unless `order=desc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/settings",
    signed_in,
    operation_id = "list_org_settings",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the settings, by key.", body = Page<SettingResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_settings(
    State(service): State<Arc<OrgService>>,
    _principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<SettingResponse>, Error> {
    settings_catalog_page(&service, &PageRequest::try_from(page)?)
}

/// Một trang sổ cài đặt (REST và tool `organizations.list_available_settings`). Sổ do module khai
/// trong code: phân trang trong bộ nhớ theo khoá.
pub(crate) fn settings_catalog_page(
    service: &OrgService,
    page: &PageRequest,
) -> Result<Page<SettingResponse>, Error> {
    let data: Vec<SettingResponse> = service
        .catalog
        .iter()
        .map(|setting| SettingResponse {
            key: setting.key().to_owned(),
            description: setting.description().to_owned(),
            default: setting.default_value(),
            schema: setting.schema(),
        })
        .collect();
    page_of(data, |setting| setting.key.clone(), page)
}

/// Get the settings in force at an organization unit.
///
/// Requires `organizations.units.read` covering the unit. Each value says where it comes from:
/// this unit, a unit above, or the default. By key unless `order=desc`; paged with `limit` /
/// `cursor`.
#[endpoint(
    get,
    path = "/units/{id}/settings",
    permission = "organizations.units.read",
    operation_id = "get_unit_settings",
    params(("id" = Uuid, Path, description = "Id of the unit."), NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the settings at this unit, by key.", body = Page<UnitSettingResponse>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.units.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such unit in your scope; code `organizations.unit_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn get_unit_settings(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<UnitSettingResponse>, Error> {
    principal.may_attempt(&UNITS_READ)?;
    let page = PageRequest::try_from(page)?;
    unit_settings_page(&service, &tenant, &principal, id, &page).await
}

/// Một trang cài đặt hiệu lực ở nút `id` (REST và tool `organizations.get_settings`). Không nằm trong
/// database: mỗi cài đặt module khai (trong code) một dòng, giá trị gộp theo chuỗi tổ tiên — phân trang
/// trong bộ nhớ theo khoá.
pub(crate) async fn unit_settings_page(
    service: &OrgService,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    page: &PageRequest,
) -> Result<Page<UnitSettingResponse>, Error> {
    let found = service.effective_settings(tenant, principal, id).await?;
    Ok(page_of(found, |setting| setting.key.clone(), page)?.map(UnitSettingResponse::from))
}

/// Get one setting in force at an organization unit.
///
/// Requires `organizations.units.read` covering the unit. Unlike the list, it is read without a cache and carries the
/// version of the value the unit sets itself, for a conditional change.
#[endpoint(
    get,
    path = "/units/{id}/settings/{key}",
    permission = "organizations.units.read",
    operation_id = "get_unit_setting",
    params(("id" = Uuid, Path, description = "Id of the unit."), ("key" = String, Path, description = "Key of the setting, e.g. `organizations.timezone`.")),
    responses(
        (status = 200, description = "The setting at this unit.", body = Data<UnitSettingRecord>, headers(("ETag" = String, description = "Version of the value this unit sets itself, to send back in `If-Match`; no header while the unit inherits."))),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission `organizations.units.read`; code `permission_denied`.", body = Problem),
        (status = 404, description = "No such unit in your scope (`organizations.unit_not_found`), or no such setting (`organizations.setting_unknown`).", body = Problem),
    )
)]
async fn get_unit_setting(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, key)): Path<(Uuid, String)>,
) -> Result<MaybeTagged<UnitSettingRecord>, Error> {
    principal.may_attempt(&UNITS_READ)?;
    Ok(tagged(service.unit_setting(&tenant, &principal, id, &key).await?))
}

/// Set a setting of an organization unit.
///
/// Requires `organizations.settings.write` covering the unit; the unit must be active. Units
/// below it follow, unless they set their own value.
#[endpoint(
    put,
    path = "/units/{id}/settings/{key}",
    permission = "organizations.settings.write",
    operation_id = "set_unit_setting",
    params(("id" = Uuid, Path, description = "Id of the unit."), ("key" = String, Path, description = "Key of the setting, e.g. `organizations.timezone`."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if the unit still sets the value you read; otherwise `412`.")),
    request_body = SettingValueRequest,
    responses(
        (status = 200, description = "The setting at this unit after the change.", body = Data<UnitSettingRecord>, headers(("ETag" = String, description = "Version of the value this unit sets itself, to send back in `If-Match`; no header while the unit inherits."))),
        (status = 401, description = "Not signed in, or the setting needs a recent sign-in (`step_up_required`); see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission (`permission_denied`), it does not cover this unit (`org_out_of_scope`), the unit is not active (`org_frozen`), or the setting needs a recent sign-in that an API key or OAuth client cannot give (`step_up_not_delegable`) or an automation rule cannot give (`step_up_not_automatable`).", body = Problem),
        (status = 404, description = "No such unit in your scope (`organizations.unit_not_found`), or no such setting (`organizations.setting_unknown`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the unit's own value changed since you read it, or it sets none. Get it again and retry; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The value is not accepted by the setting; code `organizations.setting_invalid`.", body = Problem),
    )
)]
async fn set_unit_setting(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, key)): Path<(Uuid, String)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SettingValueRequest>,
) -> Result<MaybeTagged<UnitSettingRecord>, Error> {
    principal.may_attempt(&SETTINGS_WRITE)?;
    let expected = if_match.expected()?;
    let value = Some(input.value);
    Ok(tagged(service.set_setting(&tenant, &principal, id, &key, value, expected).await?))
}

/// Clear a setting of an organization unit, so it inherits again.
///
/// Requires `organizations.settings.write` covering the unit; the unit must be active. Clearing a
/// setting the unit does not set changes nothing.
///
/// An AI agent's call waits for a person's approval (202, see `x-approval`).
#[endpoint(
    delete,
    path = "/units/{id}/settings/{key}",
    permission = "organizations.settings.write",
    approval = "agent",
    operation_id = "clear_unit_setting",
    params(("id" = Uuid, Path, description = "Id of the unit."), ("key" = String, Path, description = "Key of the setting."), ("If-Match" = Option<String>, Header, description = "The `ETag` you read. When given, the change is made only if the unit still sets the value you read; otherwise `412`.")),
    responses(
        (status = 200, description = "The setting at this unit, now inherited.", body = Data<UnitSettingRecord>),
        (status = 401, description = "Not signed in, or the setting needs a recent sign-in (`step_up_required`); see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 403, description = "Missing permission (`permission_denied`), it does not cover this unit (`org_out_of_scope`), the unit is not active (`org_frozen`), or the setting needs a recent sign-in that an API key or OAuth client cannot give (`step_up_not_delegable`) or an automation rule cannot give (`step_up_not_automatable`).", body = Problem),
        (status = 404, description = "No such unit in your scope (`organizations.unit_not_found`), or no such setting (`organizations.setting_unknown`).", body = Problem),
        (status = 412, description = "`If-Match` does not match: the unit's own value changed since you read it, or it sets none. Get it again and retry; code `precondition_failed`.", body = Problem),
    )
)]
async fn clear_unit_setting(
    State(service): State<Arc<OrgService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, key)): Path<(Uuid, String)>,
    if_match: IfMatch,
) -> Result<Data<UnitSettingRecord>, Error> {
    principal.may_attempt(&SETTINGS_WRITE)?;
    let expected = if_match.expected()?;
    let setting = service.set_setting(&tenant, &principal, id, &key, None, expected).await?;
    Ok(Data { data: setting.into() })
}
