//! Gán role cho người dùng và membership theo nút; đếm người theo role và theo nút.

mod reads;

use super::activation::{eligible_problems, eligible_roles, own_eligible_role, self_activates};
use super::*;
use crate::role::conditions::{
    Conditions, holds_conditions, own_conditions, self_loosens, unit_conditions,
};

/// Một nút khi ghi lại membership của một người: role ở đó, điều kiện, role nào chỉ đủ điều kiện.
pub(crate) struct MembershipWrite {
    pub org_id: Uuid,
    pub role_ids: Vec<Uuid>,
    /// `None`: giữ điều kiện membership đang có ở nút này (không có thì không điều kiện) — client gửi lại danh sách mà
    /// quên trường này không lặng lẽ gỡ rào. `Some(Conditions::default())`: gỡ.
    pub conditions: Option<crate::role::conditions::Conditions>,
    /// Tập con của `role_ids`; role phải có luật kích hoạt.
    pub eligible: Vec<Uuid>,
}

impl From<(Uuid, Vec<Uuid>)> for MembershipWrite {
    fn from((org_id, role_ids): (Uuid, Vec<Uuid>)) -> Self {
        MembershipWrite {
            org_id,
            role_ids,
            conditions: Some(crate::role::conditions::Conditions::default()),
            eligible: Vec::new(),
        }
    }
}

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
        let set = self.set_user_roles_checked(tenant, actor, None, user_id, role_ids, None).await?;
        Ok(set.0)
    }

    /// Như [`replace_user_roles`](Self::replace_user_roles), không nêu phiên bản đã đọc — chỉ để test.
    #[cfg(test)]
    pub(crate) async fn set_user_roles_as(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user_id: Uuid,
        role_ids: Vec<Uuid>,
    ) -> Result<Vec<Role>, Error> {
        Ok(self.replace_user_roles(tenant, principal, user_id, role_ids, None).await?.0)
    }

    /// Thay toàn bộ role ở nút gốc của người dùng `user_id`, do `principal` làm (REST, MCP): role được thêm hay bị
    /// gỡ phải là role họ cấp được — cùng luật với membership và lời mời (PT-9); không thì 403 `auth.role_beyond_you`.
    /// `expected`: phiên bản tài khoản (`auth_user.updated_at`) người gọi đã đọc trước danh sách role; khác thì 412. Trả
    /// kèm phiên bản mới.
    pub(crate) async fn replace_user_roles(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user_id: Uuid,
        role_ids: Vec<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<(Vec<Role>, Timestamp), Error> {
        let actor = Actor::from(principal);
        self.set_user_roles_checked(tenant, actor, Some(principal), user_id, role_ids, expected)
            .await
    }

    async fn set_user_roles_checked(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        authority: Option<&Principal>,
        user_id: Uuid,
        role_ids: Vec<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<(Vec<Role>, Timestamp), Error> {
        if let Some(authority) = authority {
            // Trước hạn mức: hết chỗ thì câu trả lời cũng không nói ID nào có thật (dưới khoá xét lại, `lock_target`).
            self.require_own_branch(tenant, authority, user_id).await?;
        }
        let will_hold = !role_ids.is_empty();
        // Lần gán này luôn ghi (kể cả khi trùng role cũ): coi là "có đổi" cho hạn mức.
        let change = async {
            self.write_user_roles(tenant, actor, authority, user_id, role_ids, expected)
                .await
                .map(|written| (written, true))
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
        expected: Option<Timestamp>,
    ) -> Result<(Vec<Role>, Timestamp), Error> {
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
        // chỉ một bên ghi. Đồng thời biết người dùng có tồn tại không, và người gọi có đang sửa đúng bản đã đọc không.
        // Rồi role toàn quyền (thứ tự khoá chung, `lock_admin_roles`), TRƯỚC khi xét role: lần sửa / xoá role chạy song
        // song nối đuôi — role vừa bị xoá thì báo "không có role này", không lỗi ràng buộc hay deadlock.
        let version = self.lock_target(&transaction, tenant, authority, user_id, expected).await?;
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
        let named: Vec<_> = role_ids.iter().map(|role| ("role_ids".to_owned(), *role)).collect();
        super::service_accounts::require_service_roles(&transaction, user_id, &named).await?;
        // Đường không nêu nút: role ở nút gốc. Membership ở nút khác giữ nguyên.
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
            if acts_for(authority, user_id)
                && !give.is_empty()
                && holds_conditions(&transaction, user_id).await?
            {
                transaction.rollback().await?;
                return Err(authority.refusal_about(user_id, own_conditions()));
            }
            let take: Vec<(Uuid, Uuid)> =
                held.difference(&role_ids).map(|role| (root, *role)).collect();
            if let Err(error) =
                require_grantable(&transaction, tenant, authority, &give, &take).await
            {
                transaction.rollback().await?;
                return Err(error);
            }
            if let Err(error) = self
                .require_own_lasting(&transaction, tenant, authority, user_id, &give, &take)
                .await
            {
                transaction.rollback().await?;
                return Err(error);
            }
            // Trao role rủi ro cao (hay gỡ role cấm permission nhạy cảm): người trao vừa xác nhận lại (step-up).
            let given = give.iter().map(|(_, role)| *role);
            let taken = take.iter().map(|(_, role)| *role);
            if let Err(error) =
                self.require_fresh_grant(&transaction, authority, given, taken).await
            {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        let admins = AdminsBefore::before(&transaction).await?;
        let before = role_names(&roles_of_user(&transaction, user_id).await?);
        let given = given_at(&transaction, root, user_id).await?;
        let conditions = unit_conditions(&transaction, user_id, root).await?;
        let eligible = eligible_roles(&transaction, user_id, root).await?;
        transaction
            .delete::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(user_id))
            .filter(UserRoleRow::ORG_ID.eq(Some(root)))
            .exec()
            .await?;
        let now = Timestamp::now();
        for role_id in &role_ids {
            transaction
                .insert(UserRoleRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    user_id,
                    role_id: *role_id,
                    org_id: Some(root),
                    created_at: given.get(&(root, *role_id)).copied().unwrap_or(now),
                    conditions: conditions.clone(),
                    eligible: eligible.contains(role_id),
                })
                .exec()
                .await?;
        }
        if let Err(error) = admins.ensure_kept(&transaction, tenant, &self.mfa_policy).await {
            transaction.rollback().await?;
            return Err(error);
        }
        // Membership đủ điều kiện bị gỡ: lần kích hoạt dựa trên nó kết thúc luôn.
        self.end_unbacked(&transaction, tenant, actor, None, Some(user_id), false).await?;
        let after = roles_of_user(&transaction, user_id).await?;
        let event = events::UserRolesChanged(Change::updated(before, role_names(&after)));
        self.outbox
            .record(&transaction, tenant, actor, events::user_subject(user_id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, roles = role_ids.len(), "user roles changed");
        Ok((after, version))
    }

    /// Thay mọi membership của người dùng `user_id` bằng `memberships` (nút → role). Người gán
    /// phải làm việc ở từng nút và có mọi permission của role mình gán; role `admin` chỉ gán ở
    /// nút gốc.
    // Đường không điều kiện chỉ còn cho test; REST và MCP đi qua `replace_memberships`.
    #[cfg(test)]
    pub(crate) async fn set_memberships(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        user_id: Uuid,
        memberships: Vec<(Uuid, Vec<Uuid>)>,
    ) -> Result<Vec<Membership>, Error> {
        let memberships = memberships.into_iter().map(|(org, roles)| (org, roles).into()).collect();
        self.set_conditional_memberships(tenant, actor, user_id, memberships).await
    }

    /// Như [`replace_memberships`](Self::replace_memberships), không nêu phiên bản đã đọc — chỉ để test.
    #[cfg(test)]
    pub(crate) async fn set_conditional_memberships(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        user_id: Uuid,
        memberships: Vec<MembershipWrite>,
    ) -> Result<Vec<Membership>, Error> {
        Ok(self.replace_memberships(tenant, actor, user_id, memberships, None).await?.0)
    }

    /// Thay mọi membership của người dùng `user_id`: mỗi nút kèm role ở đó và điều kiện theo ngữ cảnh (dải IP, khung giờ).
    /// `expected` và phiên bản trả về: như [`replace_user_roles`](Self::replace_user_roles).
    pub(crate) async fn replace_memberships(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        user_id: Uuid,
        memberships: Vec<MembershipWrite>,
        expected: Option<Timestamp>,
    ) -> Result<(Vec<Membership>, Timestamp), Error> {
        // Trước hạn mức, như `set_user_roles_checked`.
        self.require_own_branch(tenant, actor, user_id).await?;
        let will_hold = memberships.iter().any(|entry| !entry.role_ids.is_empty());
        let change = async {
            let written =
                self.write_memberships(tenant, actor, user_id, memberships, expected).await;
            written.map(|written| (written, true))
        };
        self.with_member_limit(tenant, user_id, will_hold, change).await
    }

    pub(super) async fn write_memberships(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        user_id: Uuid,
        memberships: Vec<MembershipWrite>,
        expected: Option<Timestamp>,
    ) -> Result<(Vec<Membership>, Timestamp), Error> {
        // Quá số nút cho phép: báo ngay, không kiểm tiếp từng phần tử — mỗi phần tử tốn vài câu truy vấn trong transaction
        // ghi (SQLite: giữ quyền ghi của cả máy chủ), và dò trùng là O(n²).
        if memberships.len() > MAX_ROLES_PER_USER {
            return Err(Error::validation(vec![
                FieldError::new("memberships", "length", "must list at most {max} units")
                    .with_param("max", MAX_ROLES_PER_USER),
            ]));
        }
        // Như trên cho số role của từng nút.
        let crowded: Vec<FieldError> = memberships
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.role_ids.len() > MAX_ROLES_PER_USER)
            .map(|(index, _)| {
                FieldError::new(
                    format!("memberships[{index}].role_ids"),
                    "length",
                    "must list at most {max_roles_per_user} roles",
                )
                .with_param("max_roles_per_user", MAX_ROLES_PER_USER)
            })
            .collect();
        if !crowded.is_empty() {
            return Err(Error::validation(crowded));
        }
        let mut problems = Vec::new();
        let mut wanted: Vec<(Uuid, BTreeSet<Uuid>)> = Vec::new();
        let mut conditions_of: Vec<Option<String>> = Vec::new();
        let mut eligible_of: Vec<BTreeSet<Uuid>> = Vec::new();
        let mut keep: Vec<usize> = Vec::new();
        for (index, entry) in memberships.into_iter().enumerate() {
            let MembershipWrite { org_id, role_ids, conditions, eligible } = entry;
            eligible_of.push(eligible.into_iter().collect());
            match conditions
                .map(|given| given.checked(&format!("memberships[{index}].conditions.")))
            {
                // Giữ như đang có: điền sau khi đọc membership đang giữ (dưới khoá dòng người dùng).
                None => {
                    keep.push(index);
                    conditions_of.push(None);
                }
                Some(Ok(conditions)) => conditions_of.push(conditions.stored()),
                Some(Err(found)) => {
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
            wanted.push((org_id, roles));
        }
        // Lỗi ở trên chưa trả ngay: kiểm tiếp nút và role để báo mọi lỗi một lần.
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng (như `set_user_roles`): hai lần gán cho cùng người nối đuôi nhau.
        // Rồi role toàn quyền, trước khi xét role (như `set_user_roles`).
        let version =
            self.lock_target(&transaction, tenant, Some(actor), user_id, expected).await?;
        for (index, (org_id, roles)) in wanted.iter().enumerate() {
            let field = format!("memberships[{index}].");
            problems
                .extend(grant_problems(&transaction, tenant, actor, &field, *org_id, roles).await?);
            let eligible = &eligible_of[index];
            problems.extend(eligible_problems(&transaction, &field, roles, eligible).await?);
        }
        let problems =
            super::service_accounts::with_service_roles(&transaction, user_id, &wanted, problems)
                .await?;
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
        // Mọi dòng của một nút cùng điều kiện: lấy của dòng đầu.
        for index in keep {
            let org = wanted[index].0;
            conditions_of[index] = held
                .iter()
                .find(|row| row.org_id.unwrap_or_else(|| root_of(tenant.id()).as_uuid()) == org)
                .and_then(|row| row.conditions.clone());
        }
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
        // Trao role rủi ro cao — kể cả chỉ "đủ điều kiện", hay đổi điều kiện / bỏ "đủ điều kiện" của role đang giữ —
        // hoặc gỡ role cấm permission nhạy cảm: người trao vừa xác nhận lại (step-up). Dòng giữ nguyên y hệt không tính.
        let root = root_of(tenant.id()).as_uuid();
        let changed = changed_pairs(&held, &wanted, &conditions_of, &eligible_of, root);
        // Membership thêm hay đổi phải ở nút còn hoạt động (nút và các nút cha): nút lưu trữ / tạm dừng → `org_frozen`,
        // như lời mời. Dòng giữ nguyên hay bị gỡ ở nút đó thì được (gỡ chỉ làm yếu).
        let frozen_check: BTreeSet<Uuid> = changed.iter().map(|(org, _)| *org).collect();
        for org in frozen_check {
            if let Err(error) =
                OrgTree::ensure_writable(&transaction, tenant.id(), OrgId::from_uuid(org)).await
            {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        let given: BTreeSet<Uuid> = changed.iter().map(|(_, role)| *role).collect();
        let taken = take.iter().map(|(_, role)| *role);
        if let Err(error) = self.require_fresh_grant(&transaction, actor, given, taken).await {
            transaction.rollback().await?;
            return Err(error);
        }
        // Không ai tự nới điều kiện của chính mình.
        if acts_for(actor, user_id)
            && self_loosens(&held, &wanted, &conditions_of, root_of(tenant.id()).as_uuid())
        {
            transaction.rollback().await?;
            return Err(actor.refusal_about(user_id, own_conditions()));
        }
        // Không ai tự biến role đủ điều kiện của mình thành role thường (bỏ qua kích hoạt, duyệt).
        if acts_for(actor, user_id)
            && self_activates(&held, &wanted, &eligible_of, root_of(tenant.id()).as_uuid())
        {
            transaction.rollback().await?;
            return Err(actor.refusal_about(user_id, own_eligible_role()));
        }
        // Tự đổi membership của mình: mọi dòng thêm hay đổi, và mọi dòng gỡ, còn phải nằm trong quyền lâu dài đọc lại
        // ở đây (xem `require_own_lasting`).
        if let Err(error) =
            self.require_own_lasting(&transaction, tenant, actor, user_id, &changed, &take).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        let admins = AdminsBefore::before(&transaction).await?;
        let before = memberships_json(&memberships_of(&transaction, tenant, user_id).await?);
        let given = given_times(&held, root);
        transaction.delete::<UserRoleRow>().filter(UserRoleRow::USER_ID.eq(user_id)).exec().await?;
        let now = Timestamp::now();
        for (((org_id, roles), conditions), eligible) in
            wanted.iter().zip(&conditions_of).zip(&eligible_of)
        {
            for role_id in roles {
                transaction
                    .insert(UserRoleRow {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        user_id,
                        role_id: *role_id,
                        org_id: Some(*org_id),
                        created_at: given.get(&(*org_id, *role_id)).copied().unwrap_or(now),
                        conditions: conditions.clone(),
                        eligible: eligible.contains(role_id),
                    })
                    .exec()
                    .await?;
            }
        }
        if let Err(error) = admins.ensure_kept(&transaction, tenant, &self.mfa_policy).await {
            transaction.rollback().await?;
            return Err(error);
        }
        // Membership đủ điều kiện bị gỡ: lần kích hoạt dựa trên nó kết thúc luôn.
        self.end_unbacked(&transaction, tenant, Actor::from(actor), None, Some(user_id), false)
            .await?;
        let after = memberships_of(&transaction, tenant, user_id).await?;
        let event = events::MembershipsChanged(Change::updated(before, memberships_json(&after)));
        self.outbox
            .record(&transaction, tenant, Actor::from(actor), events::user_subject(user_id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, units = after.len(), "memberships changed");
        Ok((after, version))
    }
}

/// Lúc trao từng (nút, role) đang giữ. Ghi lại cả danh sách tạo dòng mới (ID mới),
/// nhưng role vẫn giữ thì ngày trao không đổi.
fn given_times(held: &[UserRoleRow], root: Uuid) -> HashMap<(Uuid, Uuid), Timestamp> {
    held.iter().map(|row| ((row.org_id.unwrap_or(root), row.role_id), row.created_at)).collect()
}

/// [`given_times`] của người dùng `user_id`, đọc trong `transaction`.
async fn given_at(
    transaction: &TenantTx,
    root: Uuid,
    user_id: Uuid,
) -> Result<HashMap<(Uuid, Uuid), Timestamp>, Error> {
    let held =
        transaction.find::<UserRoleRow>().filter(UserRoleRow::USER_ID.eq(user_id)).all().await?;
    Ok(given_times(&held, root))
}

/// Khoá dòng nhân sự `user_id` tới hết `transaction` và đổi phiên bản của nó (`updated_at`), vì role của họ sắp đổi; trả phiên
/// bản mới. Khác `expected`: 412. Người dùng cuối không có role: như không có người dùng này.
async fn touch_staff(
    transaction: &TenantTx,
    user_id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Timestamp, Error> {
    let staff =
        Cond::all().with(UserRow::ID.eq(user_id)).with(UserRow::REALM.eq("staff".to_owned()));
    let now = Timestamp::now();
    let mut update = transaction.update::<UserRow>().set(UserRow::UPDATED_AT, now);
    if let Some(expected) = expected {
        update = update.filter(UserRow::UPDATED_AT.eq(expected));
    }
    if update.filter(staff.clone()).exec().await? > 0 {
        return Ok(now);
    }
    if expected.is_some() && transaction.find::<UserRow>().filter(staff).exists().await? {
        return Err(autoxide_kernel::version::changed());
    }
    Err(crate::user::user_not_found(user_id))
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
    Ok(group_memberships(user_id, root, &rows, &roles))
}

/// Gom các dòng membership `rows` của người `user_id` theo nút; `roles`: các role của chúng, theo thứ tự tên.
pub(super) fn group_memberships(
    user_id: Uuid,
    root: Uuid,
    rows: &[UserRoleRow],
    roles: &[Role],
) -> Vec<Membership> {
    let mut by_org: std::collections::BTreeMap<Uuid, Vec<Role>> = std::collections::BTreeMap::new();
    for role in roles {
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
    by_org
        .into_iter()
        .map(|(org_id, roles)| Membership {
            user_id,
            org_id,
            roles,
            conditions: conditions_at(org_id),
            eligible_role_ids: rows
                .iter()
                .filter(|row| row.org_id.unwrap_or(root) == org_id && row.eligible)
                .map(|row| row.role_id)
                .collect(),
        })
        .collect()
}

/// Membership cho audit: nút → tên role.
pub(super) fn memberships_json(memberships: &[Membership]) -> events::Memberships {
    let map = memberships
        .iter()
        .map(|membership| {
            let roles = role_names(&membership.roles);
            // Membership có điều kiện: audit ghi cả điều kiện (đổi điều kiện cũng là đổi quyền).
            let value = match &membership.conditions {
                Some(conditions) => events::UnitRoles::Conditional(events::ConditionalRoles {
                    roles,
                    conditions: conditions.clone(),
                }),
                None => events::UnitRoles::Plain(roles),
            };
            (membership.org_id.to_string(), value)
        })
        .collect();
    events::Memberships(map)
}

/// Đổi phiên bản (`updated_at`) của tài khoản `user_id` vì membership của nó vừa đổi: người đang sửa danh sách role theo bản
/// đọc trước đó nhận 412. Bên gọi đã khoá dòng người dùng.
pub(super) async fn bump_version(
    transaction: &TenantTx,
    user_id: Uuid,
    now: Timestamp,
) -> Result<(), Error> {
    transaction
        .update::<UserRow>()
        .set(UserRow::UPDATED_AT, now)
        .filter(UserRow::ID.eq(user_id))
        .exec()
        .await?;
    Ok(())
}

/// Thêm các role `roles` ở nút `org_id` cho người dùng `user_id` (bỏ qua role đã có ở nút đó),
/// trong `transaction` của bên gọi (chấp nhận lời mời, đăng ký qua nhà cung cấp ngoài), đã khoá dòng người dùng. Có thêm thì
/// đổi phiên bản của tài khoản, như mọi lần đổi membership.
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
    let now = Timestamp::now();
    if roles.is_subset(&held) {
        return Ok(());
    }
    bump_version(transaction, user_id, now).await?;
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
                eligible: false,
            })
            .exec()
            .await?;
    }
    Ok(())
}

impl RoleService {
    /// Khoá dòng người dùng `user_id` rồi role toàn quyền; trả phiên bản mới của dòng. Key gắn đơn vị (`authority`) xét nhánh
    /// dưới khoá, trước khi tra dòng: ID không có thật hay phiên bản sai không trả lời khác đi, và lần gán chạy song song có thể
    /// vừa đưa người đó ra khỏi nhánh. Quyền của người gán cũng xét lại dưới khoá: vừa bị rút thì không trao được bằng quyền cũ.
    /// Lỗi thì transaction bị bỏ (rollback khi drop).
    async fn lock_target(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        authority: Option<&Principal>,
        user_id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Timestamp, Error> {
        if let Some(authority) = authority {
            branch::recheck_own_branch(transaction, tenant, authority, user_id).await?;
        }
        let version = touch_staff(transaction, user_id, expected).await?;
        lock_admin_roles(transaction).await?;
        if let Some(authority) = authority {
            self.require_still_held(transaction, tenant, authority).await?;
        }
        Ok(version)
    }
}
