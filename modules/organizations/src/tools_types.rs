//! Tool MCP cho loại nút và chuỗi tổ tiên: cùng service, cùng permission với REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::{
    CreateUnitTypeRequest, UnitCrumb, UnitTypeResponse, UpdateUnitTypeRequest, unit_ancestors_page,
};
use crate::permissions::{TYPES_MANAGE, UNITS_READ};
use crate::service::OrgService;

/// Tham số trang của danh sách theo thứ tự tự nhiên: cùng kiểu với REST (`NaturalOrderPageQuery`).
pub(crate) fn natural_page(
    limit: Option<u32>,
    cursor: Option<String>,
    order: Option<String>,
    count: Option<bool>,
) -> Result<PageRequest, Error> {
    PageRequest::try_from(
        NaturalOrderPageQuery::new(limit.map(|limit| limit.to_string()), cursor, order)
            .with_count(count.unwrap_or(false)),
    )
}

/// A unit whose ancestors to list, with paging.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AncestorsInput {
    /// Id of the unit.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (nearest first, the default) or `desc` (from the root down).
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// Paging of the unit types.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTypesInput {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (by code, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` on the first page.
    count: Option<bool>,
}

/// Changes to a unit type; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateTypeInput {
    /// Code of the unit type.
    code: String,
    /// New name, 1 to 100 characters.
    name: Option<String>,
    /// New description, up to 1000 characters.
    description: Option<String>,
    /// The `version` of the unit type you read. When given, the change is made only if nobody changed the unit type since
    /// (otherwise `precondition_failed`). Omit to overwrite without checking.
    version: Option<String>,
}

/// A unit type to read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TypeCodeInput {
    /// Code of the unit type.
    code: String,
}

/// A unit type to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteTypeInput {
    /// Code of the unit type.
    code: String,
    /// The `version` of the unit type you read. When given, the deletion is done only if nobody changed the unit type since
    /// (otherwise `precondition_failed`). Omit to delete without checking.
    version: Option<String>,
}

/// Result of deleting a unit type.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DeletedType {
    /// Code of the deleted unit type.
    deleted: String,
}

pub(crate) fn all(service: &Arc<OrgService>) -> Vec<Tool> {
    let (ancestors, list, create, update, delete) =
        (service.clone(), service.clone(), service.clone(), service.clone(), service.clone());
    let get = service.clone();
    vec![
        Tool::new(
            "list_unit_ancestors",
            "List the path above an organization unit in your scope as `id`, `name` and `unit_type` \
             only (other fields need read access to that unit), nearest first and ending with the root (`order` desc: from the root down); empty for the root. Follow \
             `pagination.next_cursor`.",
            move |tenant: TenantContext, principal: Principal, input: AncestorsInput| {
                let service = ancestors.clone();
                async move {
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    let found: Page<UnitCrumb> =
                        unit_ancestors_page(&service, &tenant, &principal, input.id, &page).await?;
                    Ok::<_, Error>(found)
                }
            },
        )
        .requires(UNITS_READ)
        .read_only(),
        Tool::new(
            "list_unit_types",
            "List the unit types of the tenant (store, warehouse, region…), by code; follow \
             `pagination.next_cursor`.",
            move |tenant: TenantContext, principal: Principal, input: ListTypesInput| {
                let service = list.clone();
                async move {
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    let rows = service.list_types(&tenant, &principal, &page).await?;
                    Ok::<Page<UnitTypeResponse>, Error>(rows.map(UnitTypeResponse::from))
                }
            },
        )
        .requires(UNITS_READ)
        .read_only(),
        Tool::new(
            "get_unit_type",
            "Get one unit type of the tenant.",
            move |tenant: TenantContext, principal: Principal, input: TypeCodeInput| {
                let service = get.clone();
                async move {
                    let row = service.get_type(&tenant, &principal, &input.code).await?;
                    Ok::<_, Error>(UnitTypeResponse::from(row))
                }
            },
        )
        .requires(UNITS_READ)
        .read_only(),
        Tool::new(
            "create_unit_type",
            "Create a unit type (a kind of organization unit such as `store`).",
            move |tenant: TenantContext, principal: Principal, input: CreateUnitTypeRequest| {
                let service = create.clone();
                async move {
                    let row = service.create_type(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(UnitTypeResponse::from(row))
                }
            },
        )
        .requires(TYPES_MANAGE),
        Tool::new(
            "update_unit_type",
            "Rename a unit type or change its description.",
            move |tenant: TenantContext, principal: Principal, input: UpdateTypeInput| {
                let service = update.clone();
                async move {
                    let request =
                        UpdateUnitTypeRequest { name: input.name, description: input.description };
                    let row = service
                        .update_type(
                            &tenant,
                            &principal,
                            &input.code,
                            request.name,
                            request.description,
                            autoxide_kernel::unstable::version::expected(input.version.as_deref())?,
                        )
                        .await?;
                    Ok::<_, Error>(UnitTypeResponse::from(row))
                }
            },
        )
        .idempotent()
        .requires(TYPES_MANAGE),
        Tool::new(
            "delete_unit_type",
            "Delete a unit type that no unit uses (not the root's type).",
            move |tenant: TenantContext, principal: Principal, input: DeleteTypeInput| {
                let service = delete.clone();
                async move {
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    service.delete_type(&tenant, &principal, &input.code, expected).await?;
                    Ok::<_, Error>(DeletedType { deleted: input.code })
                }
            },
        )
        .idempotent()
        .requires(TYPES_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
    ]
}
