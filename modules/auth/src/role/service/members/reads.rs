//! Đọc membership: của một người (mọi nút hay theo trang) và của cả khách theo nút / role.

use super::*;

impl RoleService {
    /// Mọi membership của người dùng `user_id`: mỗi nút một dòng, kèm role ở nút đó; nút theo ID. Chỉ cho
    /// test; API dùng [`memberships_page`](Self::memberships_page).
    #[cfg(test)]
    pub(crate) async fn memberships(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Vec<Membership>, Error> {
        let connection = &tenant.db().read();
        if !connection.find::<UserRow>().filter(UserRow::ID.eq(user_id)).exists().await? {
            return Err(crate::user::user_not_found(user_id));
        }
        memberships_of(connection, tenant, user_id).await
    }

    /// Một trang membership của người dùng `user_id`, mỗi nút một dòng kèm role ở nút đó (role theo tên); nút
    /// theo id (trừ `order=desc`). Keyset trên các nút khác nhau ngay trong database (unique (tenant_id,
    /// user_id, org_id, role_id)); con trỏ mang id nút cuối trang.
    pub(crate) async fn memberships_page(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Membership>, Error> {
        let connection = &tenant.db().read();
        if !connection.find::<UserRow>().filter(UserRow::ID.eq(user_id)).exists().await? {
            return Err(crate::user::user_not_found(user_id));
        }
        let after = match page.text_key_after(ORG_CURSOR)? {
            Some(raw) => Some(raw.parse::<Uuid>().map_err(|_| {
                Error::validation(vec![FieldError::new(
                    "cursor",
                    "invalid",
                    "must be the `next_cursor` value of a previous page, unchanged",
                )])
            })?),
            None => None,
        };
        // Cột `org_id` luôn có giá trị: service luôn ghi, m0047 gắn dòng NULL cũ về nút gốc (= id của khách). Keyset
        // theo nút ngay trong database: nhóm theo `org_id`, lọc sau con trỏ, lấy `limit + 1` nút (index unique
        // (tenant_id, user_id, org_id, role_id) phục vụ cả lọc lẫn sắp).
        let units = || {
            connection
                .find::<UserRoleRow>()
                .filter(UserRoleRow::USER_ID.eq(user_id))
                .filter(UserRoleRow::ORG_ID.is_not_null())
        };
        let total = if page.wants_total() {
            let groups = units()
                .select((UserRoleRow::ORG_ID,))
                .group_by(UserRoleRow::ORG_ID)
                .count_groups()
                .await?;
            Some(u64::try_from(groups).unwrap_or(0))
        } else {
            None
        };
        let limit = page.limit();
        let mut query = units();
        if let Some(after) = after {
            query = query.filter(match page.order() {
                Order::Asc => UserRoleRow::ORG_ID.gt(Some(after)),
                Order::Desc => UserRoleRow::ORG_ID.lt(Some(after)),
            });
        }
        let grouped = query.select((UserRoleRow::ORG_ID,)).group_by(UserRoleRow::ORG_ID);
        let grouped = match page.order() {
            Order::Asc => grouped.order_asc(UserRoleRow::ORG_ID),
            Order::Desc => grouped.order_desc(UserRoleRow::ORG_ID),
        };
        let mut orgs: Vec<Uuid> = grouped
            .limit(u64::from(limit) + 1)
            .all()
            .await?
            .into_iter()
            .filter_map(|(org,)| org)
            .collect();
        let limit = limit as usize;
        let has_more = orgs.len() > limit;
        orgs.truncate(limit);
        let rows = connection
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(user_id))
            .filter(UserRoleRow::ORG_ID.is_in(orgs.iter().map(|org| Some(*org))))
            .all()
            .await?;
        let roles = connection
            .find::<RoleRow>()
            .filter(RoleRow::ID.is_in(rows.iter().map(|row| row.role_id)))
            .order_asc(RoleRow::NAME)
            .all()
            .await?;
        let mut grants = permissions_of(connection, roles.iter().map(|row| row.id)).await?;
        let roles: Vec<Role> = roles
            .into_iter()
            .map(|row| {
                let granted = grants.remove(&row.id).unwrap_or_default();
                to_role(row, granted)
            })
            .collect();
        let data: Vec<Membership> = orgs
            .iter()
            .map(|org_id| Membership {
                user_id,
                org_id: *org_id,
                roles: roles
                    .iter()
                    .filter(|role| {
                        rows.iter().any(|row| row.role_id == role.id && row.org_id == Some(*org_id))
                    })
                    .cloned()
                    .collect(),
                conditions: rows
                    .iter()
                    .find(|row| row.org_id == Some(*org_id))
                    .and_then(|row| Conditions::from_stored(row.conditions.as_deref())),
                eligible_role_ids: rows
                    .iter()
                    .filter(|row| row.org_id == Some(*org_id) && row.eligible)
                    .map(|row| row.role_id)
                    .collect(),
            })
            .collect();
        let next_cursor = has_more
            .then(|| {
                orgs.last().map(|org| {
                    autoxide_kernel::unstable::pagination::text_key_cursor(
                        ORG_CURSOR,
                        &org.to_string(),
                        page.order(),
                    )
                })
            })
            .flatten();
        Ok(Page { data, pagination: Pagination::new(page.limit(), next_cursor).with_total(total) })
    }

    /// Một trang membership (người, nút, role) của khách, lọc theo nút / role. `inherited`: kể
    /// cả membership ở các nút TRÊN `org_id` (người có quyền ở nút đó nhờ nút cha). Chỉ của tài khoản `caller` thấy
    /// được ([`visible_accounts`]).
    pub(crate) async fn list_memberships(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        filter: &MembershipFilter,
        page: &PageRequest,
    ) -> Result<Page<MembershipRow>, Error> {
        let connection = &tenant.db().read();
        let root = root_of(tenant.id()).as_uuid();
        let mut select = connection.find::<UserRoleRow>().filter(visible_accounts(
            connection,
            tenant,
            caller,
            UserRoleRow::USER_ID,
        ));
        if let Some(org_id) = filter.org_id {
            let orgs: Vec<Uuid> = if filter.inherited {
                let lineage =
                    OrgTree::ancestors(connection, tenant.id(), OrgId::from_uuid(org_id)).await?;
                let mut orgs: Vec<Uuid> = lineage.iter().map(OrgId::as_uuid).collect();
                if !orgs.contains(&root) {
                    orgs.push(root);
                }
                if !orgs.contains(&org_id) {
                    orgs.push(org_id);
                }
                orgs
            } else {
                vec![org_id]
            };
            select = select.filter(UserRoleRow::ORG_ID.is_in(orgs.into_iter().map(Some)));
        }
        if let Some(role_id) = filter.role_id {
            select = select.filter(UserRoleRow::ROLE_ID.eq(role_id));
        }
        if let Some(user_id) = filter.user_id {
            select = select.filter(UserRoleRow::USER_ID.eq(user_id));
        }
        let page = select.page(UserRoleRow::ID, page).await?;
        let names: HashMap<Uuid, String> = connection
            .find::<RoleRow>()
            .filter(RoleRow::ID.is_in(page.data.iter().map(|row| row.role_id)))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, row.name))
            .collect();
        Ok(page.map(|row| {
            let org_id = row.org_id.unwrap_or(root);
            MembershipRow {
                id: row.id,
                user_id: row.user_id,
                org_id,
                role_id: row.role_id,
                role_name: names.get(&row.role_id).cloned().unwrap_or_default(),
                inherited: filter.org_id.is_some_and(|wanted| wanted != org_id),
                eligible: row.eligible,
                conditional: Conditions::from_stored(row.conditions.as_deref()).is_some(),
                created_at: row.created_at,
            }
        }))
    }
}
