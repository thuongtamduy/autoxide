//! MCP tools of per-tenant settings: list, set NON-secret settings, remove a setting. They share the service
//! with REST.

use std::sync::Arc;

use crate::http::Validate;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{SETTINGS_MANAGE, SettingsService};
use crate::access::Principal;
use crate::error::Error;
use crate::mcp::Tool;
use crate::tenancy::TenantContext;
use crate::time::Timestamp;
use crate::version::IfMatch;

// Đầu vào của tool `list_settings`: cùng bộ lọc với REST.
/// Which settings to list.
#[derive(Debug, Default, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListSettings {
    /// Only settings of this group, e.g. `connection` (connections to partner services). Omit
    /// for every setting.
    #[schema(example = "connection")]
    group: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (by name, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

// Tool MCP: liệt kê, đặt cấu hình KHÔNG bí mật, bỏ cấu hình. Không có tool ghi secret: giá trị bí mật không đi qua ngữ cảnh của agent — đặt bằng REST.
/// Input of `kernel.set_setting`.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetSetting {
    /// Name of the setting, `<module>.<key>`.
    #[schema(example = "kernel.public_url")]
    name: String,
    /// The value.
    #[schema(example = "https://shop.example")]
    value: String,
}

/// Input of `kernel.delete_setting`.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteSetting {
    /// Name of the setting.
    #[schema(example = "kernel.public_url")]
    name: String,
    /// The `version` of the setting in `kernel.list_settings`. When given, the setting is removed only if nobody set or
    /// removed it since; otherwise `precondition_failed`. Omit to remove it without checking.
    version: Option<String>,
}

/// The answer of `kernel.delete_setting`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SettingDeleted {
    name: String,
    deleted: bool,
}

/// The version a tool was given, checked like the `If-Match` of REST (left out: no check), with the same 412.
fn expected(version: Option<&str>) -> Result<Option<Timestamp>, Error> {
    version.map_or(Ok(None), |version| IfMatch::from_value(version).expected())
}

pub(crate) fn tools(service: Arc<SettingsService>) -> Vec<Tool> {
    let (setter, remover) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "set_setting",
            "Set a setting of the current tenant that is not secret, e.g. a plain field of its \
             account at a partner (`<module>.connection.<kind>.<field>`). Secret settings (API \
             keys, passwords) are refused with `kernel.setting_secret_rest_only`: a person sets \
             them with `PUT /api/v1/kernel/settings/{name}`, so the value never passes through \
             an agent.",
            move |tenant: TenantContext, principal: Principal, input: SetSetting| {
                let service = setter.clone();
                async move {
                    // Cùng luật với REST: cấu hình là của cả khách, cần quyền ở nút gốc.
                    principal.require_at_root(&SETTINGS_MANAGE)?;
                    service.put_plain(&tenant, &principal, &input.name, &input.value).await
                }
            },
        )
        .idempotent()
        .requires(SETTINGS_MANAGE),
        Tool::new(
            "delete_setting",
            "Remove a setting of the current tenant; the module then works as when it was never \
             set (a partner connection stops working until it is set again).",
            move |tenant: TenantContext, principal: Principal, input: DeleteSetting| {
                let service = remover.clone();
                async move {
                    principal.require_at_root(&SETTINGS_MANAGE)?;
                    let expected = expected(input.version.as_deref())?;
                    service.delete(&tenant, &principal, &input.name, expected).await?;
                    Ok(SettingDeleted { name: input.name, deleted: true })
                }
            },
        )
        .idempotent()
        .requires(SETTINGS_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
        Tool::new(
            "list_settings",
            "List the settings of the current tenant: every setting the installed modules take \
             per tenant, whether it is set, and its value unless it is secret. `group: \
             \"connection\"` lists only the connections to partner services (mail server, SMS \
             gateway…).",
            move |tenant: TenantContext, _principal: Principal, filter: ListSettings| {
                let service = service.clone();
                async move {
                    // Cùng kiểu tham số trang và cùng hàm với REST.
                    let page =
                        crate::mcp::PageInput::new(filter.limit, filter.cursor, filter.order)
                            .with_count(filter.count.unwrap_or(false))
                            .natural_page()?;
                    service.page(&tenant, filter.group.as_deref(), &page).await
                }
            },
        )
        .requires(SETTINGS_MANAGE)
        .read_only(),
    ]
}

// --- Nhân sự nền tảng: cấu hình của một khách bất kỳ (như `/tenants/{id}/settings…` của REST) --------------------

/// Which tenant's settings to list.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTenantSettings {
    /// Id or slug of the tenant.
    #[validate(length(min = 1, max = 63))]
    tenant: String,
    /// Only settings of this group, e.g. `connection`. Omit for every setting.
    group: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (by name, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// A setting of a tenant to set.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetTenantSetting {
    /// Id or slug of the tenant.
    #[validate(length(min = 1, max = 63))]
    tenant: String,
    /// Name of the setting, `<module>.<key>`.
    #[schema(example = "kernel.public_url")]
    name: String,
    /// The value.
    value: String,
}

/// A setting of a tenant to remove.
#[derive(Debug, Deserialize, Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteTenantSetting {
    /// Id or slug of the tenant.
    #[validate(length(min = 1, max = 63))]
    tenant: String,
    /// Name of the setting.
    name: String,
    /// The `version` of the setting in `kernel.list_settings_of_tenant`. When given, the setting is removed only if nobody set or
    /// removed it since; otherwise `precondition_failed`. Omit to remove it without checking.
    version: Option<String>,
}

/// MCP tools of platform staff over the settings of any tenant: the same checks and service calls as REST
/// (`kernel.tenants.read` / `kernel.tenants.manage`, an account of the platform tenant). Secret values are refused, as
/// in `kernel.set_setting`: a person sets them over REST.
pub(crate) fn platform_tools(platform: super::rest::PlatformSettings) -> Vec<Tool> {
    use super::super::{TENANTS_MANAGE, TENANTS_READ, require_platform};
    let (list, set, remove) = (platform.clone(), platform.clone(), platform);
    vec![
        Tool::new(
            "list_settings_of_tenant",
            "List the settings of one tenant of the platform (platform staff only): every setting the installed \
             modules take per tenant and whether that tenant set it; secret values are never returned.",
            move |_tenant: TenantContext, principal: Principal, input: ListTenantSettings| {
                let platform = list.clone();
                async move {
                    require_platform(&principal)?;
                    let page = crate::mcp::PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .natural_page()?;
                    let tenant = platform.tenant(&input.tenant, false).await?;
                    platform.service.page(&tenant, input.group.as_deref(), &page).await
                }
            },
        )
        .requires(TENANTS_READ)
        .read_only(),
        Tool::new(
            "set_setting_of_tenant",
            "Set a setting of one tenant of the platform that is not secret (platform staff only); the tenant's \
             servers use it within `AUTOXIDE_TENANCY_CACHE_SECONDS`. Secret settings are refused with \
             `kernel.setting_secret_rest_only`: a person sets them with \
             `PUT /api/v1/kernel/tenants/{id}/settings/{name}`.",
            move |_tenant: TenantContext, principal: Principal, input: SetTenantSetting| {
                let platform = set.clone();
                async move {
                    require_platform(&principal)?;
                    let tenant = platform.tenant(&input.tenant, true).await?;
                    platform.service.put_plain(&tenant, &principal, &input.name, &input.value).await
                }
            },
        )
        .idempotent()
        .requires(TENANTS_MANAGE),
        Tool::new(
            "delete_setting_of_tenant",
            "Remove a setting of one tenant of the platform (platform staff only): the server-wide configuration \
             applies to it again. Removing a setting it never set changes nothing.",
            move |_tenant: TenantContext, principal: Principal, input: DeleteTenantSetting| {
                let platform = remove.clone();
                async move {
                    require_platform(&principal)?;
                    let expected = expected(input.version.as_deref())?;
                    let tenant = platform.tenant(&input.tenant, true).await?;
                    platform.service.delete(&tenant, &principal, &input.name, expected).await?;
                    Ok(SettingDeleted { name: input.name, deleted: true })
                }
            },
        )
        .idempotent()
        .requires(TENANTS_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
    ]
}

// --- Migration ------------------------------------------------------------------------------
