//! Vì sao một người không gán được các role ở một nút, từng ô một (membership, lời mời, luật nhóm SCIM, OIDC).

use super::*;

/// Vì sao `actor` không gán được các role `roles` ở nút `org_id` (rỗng: gán được): nút phải có
/// trong khách và trong phạm vi của người gán, role phải có, `admin` chỉ ở gốc, và người gán phải
/// có mọi permission của role với phạm vi bao được phạm vi role sẽ phủ khi gán ở `org_id` (không
/// tự nâng quyền — cả về tên lẫn về độ rộng). `field`: tiền tố tên ô (`memberships[0].`).
/// Dùng cho membership, lời mời, luật nhóm SCIM và role mặc định của nhà cung cấp OIDC. Lệnh của agent mà riêng agent gán được,
/// chỉ người duyệt thì không: lỗi 403 `kernel.approval_too_narrow` thay vì danh sách.
pub(crate) async fn grant_problems<H: Handle<Access = InTenant> + autoxide_kernel::db::Executor>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    actor: &Principal,
    field: &str,
    org_id: Uuid,
    roles: &BTreeSet<Uuid>,
) -> Result<Vec<FieldError>, Error> {
    let problems =
        grant_problems_of(connection, tenant, catalog, actor, field, org_id, roles).await?;
    let Some(alone) = actor.alone().filter(|_| !problems.is_empty()) else { return Ok(problems) };
    let own = grant_problems_of(connection, tenant, catalog, alone, field, org_id, roles).await?;
    match refuse_grants(problems) {
        Err(refused) if own.is_empty() => Err(who_lacks(refused, Ok::<(), Error>(()))),
        _ => Ok(own),
    }
}

/// [`grant_problems`] của riêng `actor`.
async fn grant_problems_of<H: Handle<Access = InTenant> + autoxide_kernel::db::Executor>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    actor: &Principal,
    field: &str,
    org_id: Uuid,
    roles: &BTreeSet<Uuid>,
) -> Result<Vec<FieldError>, Error> {
    let unrailed = unrailed_of(connection, tenant, catalog, actor).await?;
    let covering = Covering { actor, unrailed: unrailed.as_ref() };
    grant_problems_in(connection, tenant, catalog, covering, field, org_id, roles).await
}

/// Thân của [`grant_problems_of`] với người làm đã nạp (`covering`).
pub(super) async fn grant_problems_in<
    H: Handle<Access = InTenant> + autoxide_kernel::db::Executor,
>(
    connection: &H,
    tenant: &TenantContext,
    catalog: &PermissionCatalog,
    covering: Covering<'_>,
    field: &str,
    org_id: Uuid,
    roles: &BTreeSet<Uuid>,
) -> Result<Vec<FieldError>, Error> {
    let actor = covering.actor;
    let mut problems = Vec::new();
    let root = root_of(tenant.id());
    let org = OrgId::from_uuid(org_id);
    let ancestors = OrgTree::ancestors(connection, tenant.id(), org).await?;
    if org != root && ancestors.is_empty() {
        problems.push(FieldError::new(
            format!("{field}org_id"),
            "unknown",
            "is not an organization unit of this tenant",
        ));
        return Ok(problems);
    }
    if !actor.reaches(connection, org).await? {
        problems.push(FieldError::new(
            format!("{field}org_id"),
            "out_of_scope",
            "must be a unit you work in (one of your roles covers it)",
        ));
    }
    // Chuỗi tổ tiên của nút (kể cả chính nó và gốc — gốc có thể chưa có dòng trong cây).
    let mut chain = ancestors;
    chain.extend([org, root]);
    let found =
        connection.find::<RoleRow>().filter(RoleRow::ID.is_in(roles.iter().copied())).all().await?;
    let mut grants = permissions_of(connection, found.iter().map(|row| row.id)).await?;
    for role_id in roles {
        let Some(row) = found.iter().find(|row| row.id == *role_id) else {
            problems.push(FieldError::new(
                format!("{field}role_ids"),
                "unknown",
                "every entry must be the id of an existing role",
            ));
            continue;
        };
        if row.all_permissions && org != root {
            problems.push(FieldError::new(
                format!("{field}role_ids"),
                "root_only",
                "the `admin` role can only be given at the root unit",
            ));
        }
        let covers =
            if row.all_permissions {
                // Role `admin` phủ mọi thứ cho cả khách: chỉ người toàn quyền, không bị rào nút, cấp được.
                covers_everything(catalog, covering)
            } else {
                grants.remove(&row.id).unwrap_or_default().grants.iter().all(
                    |(permission, scope)| actor_covers(covering, org, &chain, permission, *scope),
                )
            };
        if !covers {
            problems.push(
                FieldError::new(
                    format!("{field}role_ids"),
                    MORE_THAN_YOU_HAVE,
                    "role `{role}` has permissions you do not have, or has them more widely \
                     than you do; you cannot give it",
                )
                .with_param("role", &row.name)
                // Cho [`refuse_grants`] dựng lỗi 403, và cho máy biết đúng role nào ở nút nào.
                .with_param("role_id", row.id)
                .with_param("org_id", org_id),
            );
        }
    }
    Ok(problems)
}
