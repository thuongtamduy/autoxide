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
