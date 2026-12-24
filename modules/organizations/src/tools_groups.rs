//! Tool MCP cho nhóm nút: cùng service, cùng permission với REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::groups::GroupView;
use crate::http_groups::{
    AddMembersRequest, CreateGroupRequest, GroupMemberResponse, GroupResponse, UpdateGroupRequest,
};
use crate::permissions::{GROUPS_MANAGE, UNITS_READ};
use crate::service::OrgService;

/// Which unit groups to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListGroupsInput {
    /// Words in the name; accents and case are ignored.
    q: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// A group to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GroupId {
    /// Id of the group.
    id: Uuid,
}

/// Changes to a unit group; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateGroupInput {
    /// Id of the group.
    id: Uuid,
    /// New name, 1 to 200 characters.
    name: Option<String>,
    /// New description, up to 1000 characters; an empty string removes it.
    description: Option<String>,
    /// The `version` of the group you read. When given, the change is made only if nobody changed the group since
    /// (otherwise `precondition_failed`). Omit to overwrite without checking.
    version: Option<String>,
}

/// A group to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteGroupInput {
    /// Id of the group.
    id: Uuid,
    /// The `version` of the group you read. When given, the deletion is done only if nobody changed the group since
    /// (otherwise `precondition_failed`). Omit to delete without checking.
    version: Option<String>,
}

/// A group and a page of its members.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListMembersInput {
    /// Id of the group.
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

/// Units to add to a group.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddMembersInput {
    /// Id of the group.
    id: Uuid,
    /// 1 to 200 unit ids of this tenant; units already in the group are skipped.
    org_ids: Vec<Uuid>,
}

/// A unit to remove from a group.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveMemberInput {
    /// Id of the group.
    id: Uuid,
    /// Id of the unit.
    org_id: Uuid,
}

/// Result of adding units to a group.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AddedOutput {
    /// Units that were not in the group before.
    added: u64,
    /// Units in the group now.
    member_count: u64,
}

/// Result of removing a unit.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RemovedOutput {
    /// Always `true`: the unit is not in the group (any more).
    removed: bool,
}

pub(crate) fn all(service: &Arc<OrgService>) -> Vec<Tool> {
    let (list, create, add, remove) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    let (get, update, delete, members) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "get_group",
            "Get one unit group; `member_count` counts only units in your scope and \
             `excluded_org_count` those outside it.",
            move |tenant: TenantContext, principal: Principal, input: GroupId| {
                let service = get.clone();
                async move {
                    let view = service.get_group(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(GroupResponse::from(view))
                }
            },
        )
        .requires(UNITS_READ)
        .read_only(),
        Tool::new(
            "update_group",
            "Rename a unit group or change its description. Send the `version` you read so that you do \
             not overwrite a change someone else made since (`precondition_failed`).",
            move |tenant: TenantContext, principal: Principal, input: UpdateGroupInput| {
                let service = update.clone();
                async move {
                    let request =
                        UpdateGroupRequest { name: input.name, description: input.description };
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    let view = service
                        .update_group(&tenant, &principal, input.id, request.into(), expected)
                        .await?;
                    Ok::<_, Error>(GroupResponse::from(view))
                }
            },
        )
        .idempotent()
        .requires(GROUPS_MANAGE),
        Tool::new(
            "delete_group",
            "Delete a unit group. The units stay; only the group and its member list go.",
            move |tenant: TenantContext, principal: Principal, input: DeleteGroupInput| {
                let service = delete.clone();
                async move {
                    let expected = autoxide_kernel::unstable::version::expected(input.version.as_deref())?;
                    service.delete_group(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .requires(GROUPS_MANAGE)
        .destructive()
        .requires_approval_for_agent(),
        Tool::new(
            "list_group_members",
            "List the units of a group that are within your scope (units outside it are never \
             listed); follow `pagination.next_cursor`.",
            move |tenant: TenantContext, principal: Principal, input: ListMembersInput| {
                let service = members.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let found = service.list_members(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<GroupMemberResponse>, Error>(found.map(GroupMemberResponse::from))
                }
            },
        )
        .requires(UNITS_READ)
        .read_only(),
        Tool::new(
            "list_groups",
            "List the unit groups of the tenant (free sets of units such as \"stores in the north\", \
             used to filter and group reports). `member_count` counts only units in your scope.",
            move |tenant: TenantContext, principal: Principal, input: ListGroupsInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order)
                        .with_count(input.count.unwrap_or(false))
                        .page()?;
                    let found =
                        service.list_groups(&tenant, &principal, input.q.as_deref(), &page).await?;
                    Ok::<Page<GroupResponse>, Error>(found.map(GroupResponse::from))
                }
            },
        )
        .requires(UNITS_READ)
        .read_only(),
        Tool::new(
            "create_group",
            "Create a unit group for reports. A group grants no access to its units.",
            move |tenant: TenantContext, principal: Principal, input: CreateGroupRequest| {
                let service = create.clone();
                async move {
                    let row = service
                        .create_group(&tenant, &principal, &input.name, input.description.as_deref())
                        .await?;
                    let view = GroupView { row, member_count: 0, excluded_org_count: 0 };
                    Ok::<_, Error>(GroupResponse::from(view))
                }
            },
        )
        .requires(GROUPS_MANAGE),
        Tool::new(
            "add_group_members",
            "Add units of the tenant (any branch) to a unit group; units already in it are skipped.",
            move |tenant: TenantContext, principal: Principal, input: AddMembersInput| {
                let service = add.clone();
                async move {
                    let request = AddMembersRequest { org_ids: input.org_ids };
                    let added =
                        service.add_members(&tenant, &principal, input.id, &request.org_ids).await?;
                    Ok::<_, Error>(AddedOutput {
                        added: added.added,
                        member_count: added.member_count,
                    })
                }
            },
        )
        .idempotent()
        .requires(GROUPS_MANAGE),
        Tool::new(
            "remove_group_member",
            "Remove one unit from a unit group (nothing happens when it is not in the group).",
            move |tenant: TenantContext, principal: Principal, input: RemoveMemberInput| {
                let service = remove.clone();
                async move {
                    service.remove_member(&tenant, &principal, input.id, input.org_id).await?;
                    Ok::<_, Error>(RemovedOutput { removed: true })
                }
            },
        )
        .idempotent()
        .requires(GROUPS_MANAGE)
        .requires_approval_for_agent(),
    ]
}
