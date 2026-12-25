//! Tool MCP cho cài đặt theo nút: cùng service, cùng permission với REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::http_settings::{
    SettingResponse, UnitSettingRecord, settings_catalog_page, unit_settings_page,
};
use crate::permissions::{SETTINGS_WRITE, UNITS_READ};
use crate::service::OrgService;
use crate::tools_types::natural_page;

/// Paging of the settings catalog.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CatalogInput {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (key order, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// A unit and a page of its settings.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingsInput {
    /// Id of the unit.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (key order, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// A setting to change at a unit.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetSettingInput {
    /// Id of the unit.
    id: Uuid,
    /// Key of the setting, e.g. `organizations.timezone` (see `list_available_settings`).
    key: String,
    /// The new value, checked by the setting. To clear it use `clear_setting`.
    value: serde_json::Value,
    /// The `version` of the value this unit sets itself, from `get_unit_setting`. When given, the change is made only if
    /// the unit still sets that value (otherwise `precondition_failed`). Omit to change it without checking.
    version: Option<String>,
}

/// One setting at a unit.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingInput {
    /// Id of the unit.
    id: Uuid,
    /// Key of the setting, e.g. `organizations.timezone`.
    key: String,
}

/// A setting to clear at a unit.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClearSettingInput {
    /// Id of the unit.
    id: Uuid,
    /// Key of the setting.
    key: String,
    /// The `version` of the value this unit sets itself, from `get_unit_setting`. When given, the change is made only if
    /// the unit still sets that value (otherwise `precondition_failed`). Omit to change it without checking.
    version: Option<String>,
}

pub(crate) fn all(service: &Arc<OrgService>) -> Vec<Tool> {
    let (catalog, settings, set, clear) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    let get = service.clone();
    vec![
        Tool::new(
            "list_available_settings",
            "List the settings organization units can set (key, description, default, JSON Schema \
             of the value), by key; follow `pagination.next_cursor`.",
            move |_tenant: TenantContext, _principal: Principal, input: CatalogInput| {
                let service = catalog.clone();
                async move {
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    let found: Page<SettingResponse> = settings_catalog_page(&service, &page)?;
                    Ok::<_, Error>(found)
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "get_settings",
            "Get the settings in force at an organization unit (time zone, currency, language…) and \
             where each value comes from: the unit, a unit above, or the default. By key; follow \
             `pagination.next_cursor`.",
            move |tenant: TenantContext, principal: Principal, input: SettingsInput| {
                let service = settings.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST `GET /units/{id}/settings`.
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    let found =
                        unit_settings_page(&service, &tenant, &principal, input.id, &page).await?;
                    Ok::<_, Error>(found)
                }
            },
        )
        .requires(UNITS_READ)
        .read_only(),
        Tool::new(
            "get_unit_setting",
            "Get one setting in force at an organization unit, with the `version` of the value the unit \
             sets itself (none while it inherits): send it back to `set_setting` or `clear_setting`.",
            move |tenant: TenantContext, principal: Principal, input: SettingInput| {
                let service = get.clone();
                async move {
                    let found =
                        service.unit_setting(&tenant, &principal, input.id, &input.key).await?;
                    Ok::<_, Error>(UnitSettingRecord::from(found))
                }
            },
        )
        .requires(UNITS_READ)
        .read_only(),
        Tool::new(
            "set_setting",
            "Set a setting of an organization unit (units below follow unless they set their own).",
            move |tenant: TenantContext, principal: Principal, input: SetSettingInput| {
                let service = set.clone();
                async move {
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let (id, key, value) = (input.id, &input.key, Some(input.value));
                    let found =
                        service.set_setting(&tenant, &principal, id, key, value, expected).await?;
                    Ok::<_, Error>(UnitSettingRecord::from(found))
                }
            },
        )
        .idempotent()
        .requires(SETTINGS_WRITE),
        Tool::new(
            "clear_setting",
            "Clear a setting of an organization unit so it inherits again; clearing a setting the \
             unit does not set changes nothing.",
            move |tenant: TenantContext, principal: Principal, input: ClearSettingInput| {
                let service = clear.clone();
                async move {
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let (id, key) = (input.id, &input.key);
                    let found =
                        service.set_setting(&tenant, &principal, id, key, None, expected).await?;
                    Ok::<_, Error>(UnitSettingRecord::from(found))
                }
            },
        )
        .idempotent()
        .requires(SETTINGS_WRITE)
        .requires_approval_for_agent(),
    ]
}
