//! Số người giữ từng role, theo nút.

use super::*;

impl RoleService {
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

/// Hạn mức số nhân sự của một khách: người khác nhau có ít nhất một role ở khách.
pub(crate) const MEMBERS_LIMIT: autoxide_kernel::unstable::entitlement::Limit =
    autoxide_kernel::unstable::entitlement::Limit::count(
        "auth.members",
        "People who hold at least one role in the tenant (staff accounts with access).",
    );

/// Số lượt tối đa [`RoleService::settle_member`] đọc lại trạng thái thật trước khi để job đối soát làm tiếp.
pub(super) const SETTLE_ROUNDS: usize = 4;

/// Mã giữ chỗ hạn mức của người dùng `user_id`.
pub(crate) fn member_reference(user_id: Uuid) -> String {
    format!("auth.member:{user_id}")
}

/// Người dùng `user_id` có giữ role nào ở khách `tenant` không.
pub(crate) async fn has_membership(tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error> {
    // Đọc qua kết nối GHI, không qua `read()`: kết quả quyết định giữ hay trả chỗ trong hạn mức số
    // nhân sự ngay sau một lần ghi; kết nối đọc có thể là read replica trễ hơn bản chính — đọc ở đó
    // thì vừa gán role xong vẫn thấy "chưa giữ" và trả chỗ (gói bị vượt hạn mức).
    let transaction = tenant.db().begin_write().await?;
    let found =
        transaction.find::<UserRoleRow>().filter(UserRoleRow::USER_ID.eq(user_id)).exists().await?;
    transaction.rollback().await?;
    Ok(found)
}

/// Người dùng `user_id` có giữ một trong các role `roles` ở khách `tenant` không (ở nút nào cũng được).
pub(crate) async fn holds_any_role(
    tenant: &TenantContext,
    user_id: Uuid,
    roles: &[Uuid],
) -> Result<bool, Error> {
    if roles.is_empty() {
        return Ok(false);
    }
    tenant
        .db()
        .read()
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::ROLE_ID.is_in(roles.iter().copied()))
        .exists()
        .await
}

/// Bộ đếm thật cho job đối soát của `plans`: số người khác nhau giữ role ở khách.
pub(crate) struct MemberCounter;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::UsageCounter for MemberCounter {
    async fn count(&self, tenant: &TenantContext) -> Result<i64, Error> {
        let read = tenant.db().read();
        // Tài khoản dịch vụ không chiếm ghế (như `with_member_limit`).
        let people =
            read.sub(UserRow::ID).filter(UserRow::KIND.eq(crate::user::entity::PERSON.to_owned()));
        let users: BTreeSet<Uuid> = read
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.in_sub(people))
            .select((UserRoleRow::USER_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(user_id,)| user_id)
            .collect();
        Ok(i64::try_from(users.len()).unwrap_or(i64::MAX))
    }
}
