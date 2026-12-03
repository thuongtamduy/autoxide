//! Gán role cho người dùng và membership theo nút; đếm người theo role và theo nút.

use super::*;
use crate::role::conditions::Conditions;

impl RoleService {
    /// Các role của người dùng `user_id`, theo thứ tự tên.
    pub(crate) async fn user_roles(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Vec<Role>, Error> {
        let connection = &tenant.db().read();
        if !connection.find::<UserRow>().filter(UserRow::ID.eq(user_id)).exists().await? {
            return Err(crate::user::user_not_found(user_id));
        }
        roles_of_user(connection, user_id).await
    }

    /// Một trang role của người dùng `user_id`, theo tên (trừ `order=desc`); keyset trên unique (tenant_id,
    /// name) của bảng role.
    pub(crate) async fn user_roles_page(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Role>, Error> {
        let connection = &tenant.db().read();
        if !connection.find::<UserRow>().filter(UserRow::ID.eq(user_id)).exists().await? {
            return Err(crate::user::user_not_found(user_id));
        }
        let held = connection.sub(UserRoleRow::ROLE_ID).filter(UserRoleRow::USER_ID.eq(user_id));
        let page = connection
            .find::<RoleRow>()
            .filter(RoleRow::ID.in_sub(held))
            .page_by(RoleRow::NAME, |row| row.name.clone(), RoleRow::ID, page)
            .await?;
        let mut permissions =
            permissions_of(connection, page.data.iter().map(|row| row.id)).await?;
        Ok(page.map(|row| {
            let granted = permissions.remove(&row.id).unwrap_or_default();
            to_role(row, granted)
        }))
    }

    /// Thay toàn bộ role của người dùng `user_id` bằng `role_ids` (đường hệ thống, không kiểm người gán) — chỉ
    /// để test dựng dữ liệu; code chạy thật dùng [`set_user_roles_as`](Self::set_user_roles_as).
    #[cfg(test)]
    pub(crate) async fn set_user_roles(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        role_ids: Vec<Uuid>,
    ) -> Result<Vec<Role>, Error> {
        self.set_user_roles_checked(tenant, actor, None, user_id, role_ids).await
    }

    /// Như `set_user_roles` (đường chỉ có trong test), do `principal` làm (REST, MCP): role được thêm hay bị
    /// gỡ phải là role họ cấp được — cùng luật với membership, lời mời và SCIM (PT-9); không thì 403 `auth.role_beyond_you`.
    pub(crate) async fn set_user_roles_as(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user_id: Uuid,
        role_ids: Vec<Uuid>,
    ) -> Result<Vec<Role>, Error> {
        let actor = Actor::from(principal);
        self.set_user_roles_checked(tenant, actor, Some(principal), user_id, role_ids).await
    }

    async fn set_user_roles_checked(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        authority: Option<&Principal>,
        user_id: Uuid,
        role_ids: Vec<Uuid>,
    ) -> Result<Vec<Role>, Error> {
        let will_hold = !role_ids.is_empty();
        // Lần gán này luôn ghi (kể cả khi trùng role cũ): coi là "có đổi" cho hạn mức.
        let change = async {
            self.write_user_roles(tenant, actor, authority, user_id, role_ids)
                .await
                .map(|roles| (roles, true))
        };
        self.with_member_limit(tenant, user_id, will_hold, change).await
    }

    pub(super) async fn write_user_roles(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        authority: Option<&Principal>,
        user_id: Uuid,
        role_ids: Vec<Uuid>,
    ) -> Result<Vec<Role>, Error> {
        let role_ids: BTreeSet<Uuid> = role_ids.into_iter().collect();
        if role_ids.len() > MAX_ROLES_PER_USER {
            return Err(Error::validation(vec![
                FieldError::new(
                    "role_ids",
                    "length",
                    "must list at most {max_roles_per_user} roles",
                )
                .with_param("max_roles_per_user", MAX_ROLES_PER_USER),
            ]));
        }
        let transaction = tenant.db().begin_write().await?;
        // Cập nhật dòng người dùng trước: khoá dòng đó tới hết transaction, nên hai
        // request gán role cho cùng một người chạy lần lượt (Postgres); SQLite vốn
        // chỉ một bên ghi. Đồng thời biết người dùng có tồn tại không.
        let touched = transaction
            .update::<UserRow>()
            .set(UserRow::UPDATED_AT, now())
            .filter(UserRow::ID.eq(user_id))
            // Người mua không có role: như không có người dùng này.
            .filter(UserRow::REALM.eq("staff".to_owned()))
            .exec()
            .await?;
        if touched == 0 {
            return Err(crate::user::user_not_found(user_id));
        }
        let found = transaction
            .find::<RoleRow>()
            .filter(RoleRow::ID.is_in(role_ids.iter().copied()))
            .count()
            .await?;
        if usize::try_from(found).ok() != Some(role_ids.len()) {
            return Err(Error::validation(vec![FieldError::new(
                "role_ids",
                "unknown",
                "every entry must be the id of an existing role",
            )]));
        }
        // Đường cũ (trước bước 34): role ở nút gốc. Membership ở nút khác giữ nguyên.
        let root = root_of(tenant.id()).as_uuid();
        if let Some(authority) = authority {
            // Chỉ cấp, giữ hay gỡ cái mình cấp được (PT-9): so role thêm / gỡ ở nút gốc, đọc dưới khoá dòng
            // người dùng ở trên nên không lệch với lần gán chạy song song.
            let held: BTreeSet<Uuid> = transaction
                .find::<UserRoleRow>()
                .filter(UserRoleRow::USER_ID.eq(user_id))
                .filter(UserRoleRow::ORG_ID.eq(Some(root)))
                .all()
                .await?
                .into_iter()
                .map(|row| row.role_id)
                .collect();
            let give: Vec<(Uuid, Uuid)> =
                role_ids.difference(&held).map(|role| (root, *role)).collect();
            if authority.user_id() == user_id
                && !give.is_empty()
                && holds_conditions(&transaction, user_id).await?
            {
                transaction.rollback().await?;
                return Err(own_conditions());
            }
            let take: Vec<(Uuid, Uuid)> =
                held.difference(&role_ids).map(|role| (root, *role)).collect();
            if let Err(error) =
                require_grantable(&transaction, tenant, authority, &give, &take).await
            {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        let admins_before = count_active_admins(&transaction).await?;
        let before = role_names(&roles_of_user(&transaction, user_id).await?);
        let conditions = unit_conditions(&transaction, user_id, root).await?;
        transaction
            .delete::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(user_id))
            .filter(UserRoleRow::ORG_ID.eq(Some(root)))
            .exec()
            .await?;
        let now = now();
        for role_id in &role_ids {
            transaction
                .insert(UserRoleRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    user_id,
                    role_id: *role_id,
                    org_id: Some(root),
                    created_at: now,
                    conditions: conditions.clone(),
                })
                .exec()
                .await?;
        }
        // Chỉ chặn khi thay đổi này lấy đi admin cuối cùng. Lúc mới cài chưa có admin
        // nào thì việc gán role vẫn được phép.
        if admins_before > 0 && count_active_admins(&transaction).await? == 0 {
            transaction.rollback().await?;
            return Err(last_admin());
        }
        let after = roles_of_user(&transaction, user_id).await?;
        let event =
            events::UserRolesChanged { before: Some(before), after: Some(role_names(&after)) };
        self.outbox
            .record(&transaction, tenant, actor, events::user_subject(user_id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, roles = role_ids.len(), "user roles changed");
        Ok(after)
    }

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
            })
            .collect();
        let next_cursor = has_more
            .then(|| {
                orgs.last().map(|org| {
                    autoxide_kernel::pagination::text_key_cursor(ORG_CURSOR, &org.to_string())
                })
            })
            .flatten();
        Ok(Page { data, pagination: Pagination::new(page.limit(), next_cursor).with_total(total) })
    }

    /// Thay mọi membership của người dùng `user_id` bằng `memberships` (nút → role). Người gán
    /// phải làm việc ở từng nút và có mọi permission của role mình gán; role `admin` chỉ gán ở
    /// nút gốc.
    // Đường không điều kiện chỉ còn cho test; REST và MCP đi qua `set_conditional_memberships`.
    #[cfg(test)]
    pub(crate) async fn set_memberships(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        user_id: Uuid,
        memberships: Vec<(Uuid, Vec<Uuid>)>,
    ) -> Result<Vec<Membership>, Error> {
        let memberships = memberships
            .into_iter()
            .map(|(org, roles)| (org, roles, Conditions::default()))
            .collect();
        self.set_conditional_memberships(tenant, actor, user_id, memberships).await
    }

    /// Như [`Self::set_memberships`], mỗi nút kèm điều kiện theo ngữ cảnh (dải IP, khung giờ — bước 54 P5) cho
    /// các role ở nút đó.
    pub(crate) async fn set_conditional_memberships(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        user_id: Uuid,
        memberships: Vec<(Uuid, Vec<Uuid>, Conditions)>,
    ) -> Result<Vec<Membership>, Error> {
        let will_hold = memberships.iter().any(|(_, roles, _)| !roles.is_empty());
        let change = async {
            let written = self.write_memberships(tenant, actor, user_id, memberships).await;
            written.map(|memberships| (memberships, true))
        };
        self.with_member_limit(tenant, user_id, will_hold, change).await
    }

    pub(super) async fn write_memberships(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        user_id: Uuid,
        memberships: Vec<(Uuid, Vec<Uuid>, Conditions)>,
    ) -> Result<Vec<Membership>, Error> {
        let mut problems = Vec::new();
        let mut wanted: Vec<(Uuid, BTreeSet<Uuid>)> = Vec::new();
        let mut conditions_of: Vec<Option<String>> = Vec::new();
        for (index, (org_id, role_ids, conditions)) in memberships.into_iter().enumerate() {
            match conditions.checked(&format!("memberships[{index}].conditions.")) {
                Ok(conditions) => conditions_of.push(conditions.stored()),
                Err(found) => {
                    problems.extend(found);
                    conditions_of.push(None);
                }
            }
            if wanted.iter().any(|(org, _)| *org == org_id) {
                problems.push(FieldError::new(
                    format!("memberships[{index}].org_id"),
                    "duplicate",
                    "each unit may appear once; list all its roles together",
                ));
            }
            let roles: BTreeSet<Uuid> = role_ids.into_iter().collect();
            if roles.len() > MAX_ROLES_PER_USER {
                problems.push(
                    FieldError::new(
                        format!("memberships[{index}].role_ids"),
                        "length",
                        "must list at most {max_roles_per_user} roles",
                    )
                    .with_param("max_roles_per_user", MAX_ROLES_PER_USER),
                );
            }
            wanted.push((org_id, roles));
        }
        if wanted.len() > MAX_ROLES_PER_USER {
            problems.push(
                FieldError::new("memberships", "length", "must list at most {max} units")
                    .with_param("max", MAX_ROLES_PER_USER),
            );
        }
        // Lỗi ở trên chưa trả ngay: kiểm tiếp nút và role để báo mọi lỗi một lần.
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng (như `set_user_roles`): hai lần gán cho cùng người nối đuôi nhau.
        let touched = transaction
            .update::<UserRow>()
            .set(UserRow::UPDATED_AT, now())
            .filter(UserRow::ID.eq(user_id))
            // Người mua không có role: như không có người dùng này.
            .filter(UserRow::REALM.eq("staff".to_owned()))
            .exec()
            .await?;
        if touched == 0 {
            return Err(crate::user::user_not_found(user_id));
        }
        for (index, (org_id, roles)) in wanted.iter().enumerate() {
            let field = format!("memberships[{index}].");
            problems
                .extend(grant_problems(&transaction, tenant, actor, &field, *org_id, roles).await?);
        }
        if let Err(error) = refuse_grants(problems) {
            transaction.rollback().await?;
            return Err(error);
        }
        // Membership bị bỏ (nút, role) cũng phải là thứ người gán gỡ được — kể cả permission cấm của role;
        // đọc dưới khoá dòng người dùng ở trên.
        let held = transaction
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(user_id))
            .all()
            .await?;
        let take: Vec<(Uuid, Uuid)> = held
            .iter()
            .filter_map(|row| {
                let org = row.org_id.unwrap_or_else(|| root_of(tenant.id()).as_uuid());
                let kept = wanted
                    .iter()
                    .any(|(wanted_org, roles)| *wanted_org == org && roles.contains(&row.role_id));
                (!kept).then_some((org, row.role_id))
            })
            .collect();
        if let Err(error) = require_grantable(&transaction, tenant, actor, &[], &take).await {
            transaction.rollback().await?;
            return Err(error);
        }
        // Không ai tự nới điều kiện của chính mình (bước 54 P5). Người đang giữ membership có điều kiện thì không tự
        // cấp thêm role ở đâu cả (cấp ở nút khác không điều kiện là đường vòng) và không tự đổi điều kiện nào — kể cả
        // thu hẹp: nhờ quản trị viên khác. Tự gỡ role vẫn được.
        if actor.user_id() == user_id && held.iter().any(|row| row.conditions.is_some()) {
            let root = root_of(tenant.id()).as_uuid();
            let changed = wanted.iter().zip(&conditions_of).any(|((org, roles), conditions)| {
                let at_unit: Vec<&UserRoleRow> =
                    held.iter().filter(|row| row.org_id.unwrap_or(root) == *org).collect();
                let gives =
                    roles.iter().any(|role| !at_unit.iter().any(|row| row.role_id == *role));
                let before = at_unit.first().and_then(|row| row.conditions.clone());
                gives || (!at_unit.is_empty() && before != *conditions)
            });
            if changed {
                transaction.rollback().await?;
                return Err(own_conditions());
            }
        }
        let admins_before = count_active_admins(&transaction).await?;
        let before = memberships_json(&memberships_of(&transaction, tenant, user_id).await?);
        transaction.delete::<UserRoleRow>().filter(UserRoleRow::USER_ID.eq(user_id)).exec().await?;
        let now = now();
        for ((org_id, roles), conditions) in wanted.iter().zip(&conditions_of) {
            for role_id in roles {
                transaction
                    .insert(UserRoleRow {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        user_id,
                        role_id: *role_id,
                        org_id: Some(*org_id),
                        created_at: now,
                        conditions: conditions.clone(),
                    })
                    .exec()
                    .await?;
            }
        }
        if admins_before > 0 && count_active_admins(&transaction).await? == 0 {
            transaction.rollback().await?;
            return Err(last_admin());
        }
        let after = memberships_of(&transaction, tenant, user_id).await?;
        let event = events::MembershipsChanged {
            before: Some(before),
            after: Some(memberships_json(&after)),
        };
        self.outbox
            .record(&transaction, tenant, Actor::from(actor), events::user_subject(user_id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, units = after.len(), "memberships changed");
        Ok(after)
    }

    /// Một trang membership (người, nút, role) của khách, lọc theo nút / role. `inherited`: kể
    /// cả membership ở các nút TRÊN `org_id` (người có quyền ở nút đó nhờ nút cha).
    pub(crate) async fn list_memberships(
        &self,
        tenant: &TenantContext,
        filter: &MembershipFilter,
        page: &PageRequest,
    ) -> Result<Page<MembershipRow>, Error> {
        let connection = &tenant.db().read();
        let root = root_of(tenant.id()).as_uuid();
        let mut select = connection.find::<UserRoleRow>();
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
                created_at: row.created_at,
            }
        }))
    }

    /// Một trang số người giữ mỗi role (ở bất kỳ nút nào, mỗi người một lần), cùng thứ tự với danh sách role
    /// (mới tạo trước trừ `order=asc`), kể cả role không ai giữ (0). Hai câu: trang role (keyset trên khoá
    /// chính), rồi `COUNT(DISTINCT user_id)` theo role của trang (index (tenant_id, role_id)).
    pub(crate) async fn role_member_counts_page(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<(Uuid, usize)>, Error> {
        let connection = tenant.db().read();
        let roles = connection.find::<RoleRow>().page(RoleRow::ID, page).await?;
        let counts: HashMap<Uuid, i64> = connection
            .find::<UserRoleRow>()
            .filter(UserRoleRow::ROLE_ID.is_in(roles.data.iter().map(|row| row.id)))
            .select((UserRoleRow::ROLE_ID, count_distinct(UserRoleRow::USER_ID)))
            .group_by(UserRoleRow::ROLE_ID)
            .all()
            .await?
            .into_iter()
            .collect();
        Ok(roles.map(|row| {
            let members = counts.get(&row.id).copied().unwrap_or_default();
            (row.id, usize::try_from(members).unwrap_or_default())
        }))
    }

    /// Số người giữ mỗi role của khách (ở bất kỳ nút nào), mỗi người một lần; mọi role, kể cả role
    /// không ai giữ (0). Hai câu: các role, và các cặp (role, người) khác nhau. Chỉ cho test; API dùng
    /// [`role_member_counts_page`](Self::role_member_counts_page).
    #[cfg(test)]
    pub(crate) async fn role_member_counts(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<(Uuid, usize)>, Error> {
        use std::collections::{BTreeMap, BTreeSet};
        let connection = tenant.db().read();
        let roles: Vec<Uuid> = connection
            .find::<RoleRow>()
            .order_asc(RoleRow::ID)
            .all()
            .await?
            .into_iter()
            .map(|row| row.id)
            .collect();
        let pairs: Vec<(Uuid, Uuid)> = connection
            .find::<UserRoleRow>()
            .select((UserRoleRow::ROLE_ID, UserRoleRow::USER_ID))
            .group_by(UserRoleRow::ROLE_ID)
            .group_by(UserRoleRow::USER_ID)
            .all()
            .await?;
        let mut holders: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for (role, user) in pairs {
            holders.entry(role).or_default().insert(user);
        }
        Ok(roles
            .into_iter()
            .map(|role| (role, holders.get(&role).map_or(0, BTreeSet::len)))
            .collect())
    }

    /// Số người ở mỗi nút của cây: `direct` = người có membership ở chính nút, `total` = người có
    /// membership ở nút hay ở một nút trên nó (cùng nghĩa với `inherited=true` của danh sách). Mỗi
    /// người tính một lần dù có nhiều role. Mọi nút của cây (kể cả nút không có ai), nút gốc trước.
    /// Hai câu: các cặp (nút, người) khác nhau, và các cặp tổ tiên – con cháu của cây.
    pub(crate) async fn member_counts(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<MemberCount>, Error> {
        use std::collections::{BTreeMap, BTreeSet};
        let connection = &tenant.db().read();
        let root = root_of(tenant.id()).as_uuid();
        let rows: Vec<(Option<Uuid>, Uuid)> = connection
            .find::<UserRoleRow>()
            .select((UserRoleRow::ORG_ID, UserRoleRow::USER_ID))
            .group_by(UserRoleRow::ORG_ID)
            .group_by(UserRoleRow::USER_ID)
            .all()
            .await?;
        let mut people: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for (org, user) in rows {
            people.entry(org.unwrap_or(root)).or_default().insert(user);
        }
        let pairs = OrgTree::pairs(connection, tenant.id()).await?;
        // Tổ tiên (gồm chính nó) của từng nút; nút gốc luôn có, kể cả khi cây chưa được tạo.
        let mut ancestors: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::from([(root, vec![root])]);
        for (ancestor, descendant) in pairs {
            let list = ancestors.entry(descendant.as_uuid()).or_default();
            if !list.contains(&ancestor.as_uuid()) {
                list.push(ancestor.as_uuid());
            }
        }
        let mut counts: Vec<MemberCount> = ancestors
            .iter()
            .map(|(org, above)| {
                let reach: BTreeSet<&Uuid> =
                    above.iter().filter_map(|id| people.get(id)).flatten().collect();
                MemberCount {
                    org_id: *org,
                    direct: people.get(org).map_or(0, BTreeSet::len),
                    total: reach.len(),
                }
            })
            .collect();
        counts.sort_by_key(|count| (count.org_id != root, count.org_id));
        Ok(counts)
    }
}

/// Tên thứ tự trong con trỏ của trang membership theo nút.
const ORG_CURSOR: &str = "org_id";

pub(super) async fn roles_of_user<H: Handle<Access = InTenant>>(
    connection: &H,
    user_id: Uuid,
) -> Result<Vec<Role>, Error> {
    let held = connection.sub(UserRoleRow::ROLE_ID).filter(UserRoleRow::USER_ID.eq(user_id));
    let rows = connection
        .find::<RoleRow>()
        .filter(RoleRow::ID.in_sub(held))
        .order_asc(RoleRow::NAME)
        .all()
        .await?;
    let mut permissions = permissions_of(connection, rows.iter().map(|row| row.id)).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let granted = permissions.remove(&row.id).unwrap_or_default();
            to_role(row, granted)
        })
        .collect())
}

/// Membership của người `user_id`, gom theo nút (nút theo ID; role theo tên).
pub(super) async fn memberships_of<H: Handle<Access = InTenant>>(
    connection: &H,
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<Vec<Membership>, Error> {
    let root = root_of(tenant.id()).as_uuid();
    let rows =
        connection.find::<UserRoleRow>().filter(UserRoleRow::USER_ID.eq(user_id)).all().await?;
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
    let mut by_org: std::collections::BTreeMap<Uuid, Vec<Role>> = std::collections::BTreeMap::new();
    for role in &roles {
        for row in rows.iter().filter(|row| row.role_id == role.id) {
            by_org.entry(row.org_id.unwrap_or(root)).or_default().push(role.clone());
        }
    }
    // Mọi dòng của một nút ghi cùng điều kiện (`write_memberships`): lấy của dòng đầu.
    let conditions_at = |org: Uuid| {
        rows.iter()
            .find(|row| row.org_id.unwrap_or(root) == org)
            .and_then(|row| Conditions::from_stored(row.conditions.as_deref()))
    };
    Ok(by_org
        .into_iter()
        .map(|(org_id, roles)| Membership {
            user_id,
            org_id,
            roles,
            conditions: conditions_at(org_id),
        })
        .collect())
}

/// Membership cho audit: nút → tên role.
pub(super) fn memberships_json(memberships: &[Membership]) -> serde_json::Value {
    let map: serde_json::Map<String, serde_json::Value> = memberships
        .iter()
        .map(|membership| {
            let roles = role_names(&membership.roles);
            // Membership có điều kiện: audit ghi cả điều kiện (đổi điều kiện cũng là đổi quyền).
            let value = match &membership.conditions {
                Some(conditions) => serde_json::json!({"roles": roles, "conditions": conditions}),
                None => roles,
            };
            (membership.org_id.to_string(), value)
        })
        .collect();
    serde_json::Value::Object(map)
}

/// Lỗi khi người đang có membership có điều kiện tự cấp role hay tự đổi điều kiện của mình.
pub(crate) fn own_conditions() -> Error {
    Error::forbidden(
        "auth.own_conditions",
        "Your memberships have conditions (IP ranges, working hours), so you cannot give yourself roles \
         or change those conditions. Ask another administrator.",
    )
}

/// Người dùng `user_id` giữ ít nhất một membership có điều kiện.
pub(crate) async fn holds_conditions<H: Handle<Access = InTenant>>(
    connection: &H,
    user_id: Uuid,
) -> Result<bool, Error> {
    connection
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::CONDITIONS.is_not_null())
        .exists()
        .await
}

/// Điều kiện (cột `conditions`) đang áp cho membership của người dùng `user_id` ở nút `org_id`: mọi dòng ở một
/// nút mang cùng điều kiện, nên role thêm vào nút đó (lời mời, SCIM, `PUT /users/{id}/roles`) nhận đúng điều kiện
/// ấy — thêm role không âm thầm bỏ điều kiện của nút.
pub(crate) async fn unit_conditions<H: Handle<Access = InTenant>>(
    connection: &H,
    user_id: Uuid,
    org_id: Uuid,
) -> Result<Option<String>, Error> {
    let row = connection
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::ORG_ID.eq(Some(org_id)))
        .filter(UserRoleRow::CONDITIONS.is_not_null())
        .one()
        .await?;
    Ok(row.and_then(|row| row.conditions))
}

/// Thêm các role `roles` ở nút `org_id` cho người dùng `user_id` (bỏ qua role đã có ở nút đó),
/// trong `transaction` của bên gọi (chấp nhận lời mời).
pub(crate) async fn add_roles(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
    org_id: Uuid,
    roles: &BTreeSet<Uuid>,
) -> Result<(), Error> {
    let held: BTreeSet<Uuid> = transaction
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::ORG_ID.eq(Some(org_id)))
        .all()
        .await?
        .into_iter()
        .map(|row| row.role_id)
        .collect();
    let conditions = unit_conditions(transaction, user_id, org_id).await?;
    let now = now();
    for role_id in roles.difference(&held) {
        transaction
            .insert(UserRoleRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                user_id,
                role_id: *role_id,
                org_id: Some(org_id),
                created_at: now,
                conditions: conditions.clone(),
            })
            .exec()
            .await?;
    }
    Ok(())
}

/// Role người dùng `user_id` giữ ở nút gốc của khách `tenant` (uỷ quyền theo cây khách hàng). Với `facts` (request
/// đang xác thực): bỏ role mà điều kiện của membership (bước 54 P5) không thoả — không thì vào khách con là đường
/// vòng qua điều kiện. `None` (liệt kê, không phải quyết định quyền): điều kiện coi như thoả.
pub(crate) async fn root_roles(
    tenant: &TenantContext,
    user_id: Uuid,
    facts: Option<&crate::role::conditions::RequestFacts>,
) -> Result<Vec<Uuid>, Error> {
    let root = root_of(tenant.id()).as_uuid();
    Ok(tenant
        .db()
        .read()
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::ORG_ID.eq(Some(root)))
        .all()
        .await?
        .into_iter()
        .filter(|row| match (facts, Conditions::from_stored(row.conditions.as_deref())) {
            (Some(facts), Some(conditions)) => conditions.hold(facts),
            _ => true,
        })
        .map(|row| row.role_id)
        .collect())
}
