//! Số người giữ từng role, theo nút.

use super::*;

impl RoleService {
    /// Một trang số người giữ mỗi role (ở bất kỳ nút nào, mỗi người một lần), cùng thứ tự với danh sách role
    /// (mới tạo trước trừ `order=asc`), kể cả role không ai giữ (0). Hai câu: trang role (keyset trên khoá
    /// chính), rồi `COUNT(DISTINCT user_id)` theo role của trang (index (tenant_id, role_id)). Chỉ đếm tài khoản
    /// `caller` thấy được ([`visible_accounts`]).
    pub(crate) async fn role_member_counts_page(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        page: &PageRequest,
    ) -> Result<Page<(Uuid, usize)>, Error> {
        let connection = tenant.db().read();
        let roles = connection.find::<RoleRow>().page(RoleRow::ID, page).await?;
        let counts: HashMap<Uuid, i64> = connection
            .find::<UserRoleRow>()
            .filter(UserRoleRow::ROLE_ID.is_in(roles.data.iter().map(|row| row.id)))
            .filter(visible_accounts(&connection, tenant, caller, UserRoleRow::USER_ID))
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

    /// Một trang số người ở mỗi nút của cây, theo id nút (trang của [`OrgTree::units_page`]): `direct` = người có
    /// membership ở chính nút, `total` = người có membership ở nút hay ở một nút trên nó (cùng nghĩa với
    /// `inherited=true` của danh sách). Mỗi người tính một lần dù có nhiều role; nút không có ai cũng có dòng.
    /// Ba câu, mọi câu chỉ chạm các nút của trang và tổ tiên của chúng: trang nút (khoá chính), tổ tiên
    /// (index (tenant_id, descendant_id, depth) của closure), các cặp (nút, người) khác nhau ở những nút đó
    /// (index (tenant_id, org_id, …)). Key gắn đơn vị: chỉ các nút trong nhánh của nó, chỉ đếm tài khoản nó thấy.
    pub(crate) async fn member_counts_page(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        page: &PageRequest,
    ) -> Result<Page<MemberCount>, Error> {
        use std::collections::{BTreeMap, BTreeSet};
        let connection = &tenant.db().read();
        let root = root_of(tenant.id()).as_uuid();
        let units = match caller.fence() {
            None => OrgTree::units_page(tenant, page).await?,
            // Trang nút của kernel không lọc theo nhánh; một nhánh là vài nút tới vài nghìn nút, chỉ đọc ID.
            Some(branch) => {
                let inside = OrgTree::descendants(connection, tenant.id(), &[branch]).await?;
                page_of(inside, |unit| unit.as_uuid().to_string(), page)?
            }
        };
        // Tổ tiên (gồm chính nó) của từng nút trong trang; nút gốc luôn có, kể cả khi cây chưa được tạo.
        let mut ancestors: BTreeMap<Uuid, BTreeSet<Uuid>> =
            units.data.iter().map(|id| (id.as_uuid(), BTreeSet::from([id.as_uuid()]))).collect();
        for (descendant, ancestor) in
            OrgTree::ancestors_of(connection, tenant.id(), &units.data).await?
        {
            ancestors.entry(descendant.as_uuid()).or_default().insert(ancestor.as_uuid());
        }
        let wanted: BTreeSet<Uuid> = ancestors.values().flatten().copied().collect();
        // Không chia lô: `wanted` tối đa (trang tối đa 200 nút) × (độ sâu cây tổ chức tối đa 32 + gốc) = 6.600 giá trị,
        // dưới trần bound value của SQLite (32.766) và Postgres (65.535). Nâng một trong hai trần thì chia lô ở đây.
        // Membership ở gốc có thể mang `org_id` rỗng (dữ liệu cũ): tính như ở gốc, như mọi chỗ đọc membership.
        let mut at = Cond::any().with(UserRoleRow::ORG_ID.is_in(wanted.iter().copied().map(Some)));
        if wanted.contains(&root) {
            at = at.with(UserRoleRow::ORG_ID.is_null());
        }
        let rows: Vec<(Option<Uuid>, Uuid)> = connection
            .find::<UserRoleRow>()
            .filter(at)
            .filter(visible_accounts(connection, tenant, caller, UserRoleRow::USER_ID))
            .select((UserRoleRow::ORG_ID, UserRoleRow::USER_ID))
            .group_by(UserRoleRow::ORG_ID)
            .group_by(UserRoleRow::USER_ID)
            .all()
            .await?;
        let mut people: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for (org, user) in rows {
            people.entry(org.unwrap_or(root)).or_default().insert(user);
        }
        Ok(units.map(|id| {
            let org = id.as_uuid();
            let reach: BTreeSet<&Uuid> = ancestors
                .get(&org)
                .into_iter()
                .flatten()
                .filter_map(|above| people.get(above))
                .flatten()
                .collect();
            MemberCount {
                org_id: org,
                direct: people.get(&org).map_or(0, BTreeSet::len),
                total: reach.len(),
            }
        }))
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
    // `read_latest()`, không `read()`: kết quả quyết định giữ hay trả chỗ trong hạn mức số nhân sự ngay sau một lần
    // ghi; `read()` có thể là read replica trễ hơn bản chính — đọc ở đó thì vừa gán role xong vẫn thấy "chưa giữ" và
    // trả chỗ (khách vượt được hạn mức). Một câu, không mở transaction: hàm này chạy ba lần cho mỗi người đổi role.
    tenant
        .db()
        .read_latest()
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .exists()
        .await
}

/// Bộ đếm thật cho job đối soát hạn mức: số người khác nhau giữ role ở khách. Đọc bản vừa commit: kernel đếm lại
/// ngay sau khi đổi ghế, bản sao trễ thì đếm thiếu và sổ hạn mức nhận số sai.
pub(crate) struct MemberCounter;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::UsageCounter for MemberCounter {
    async fn count(&self, tenant: &TenantContext) -> Result<i64, Error> {
        let read = tenant.db().read_latest();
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

#[cfg(test)]
mod tests {
    use autoxide_kernel::event::Actor;
    use autoxide_kernel::unstable::entitlement::UsageCounter as _;
    use autoxide_testkit::TestDatabase;

    use super::MemberCounter;
    use crate::user::NewUser;

    /// Bản đọc trễ (đông cứng) chưa thấy người vừa được gán role: bộ đếm vẫn đếm đủ (đọc bản vừa commit).
    #[tokio::test]
    async fn dem_ghe_doc_ban_vua_commit() {
        TestDatabase::run(async |test| {
            let services = crate::testing::services(test).await;
            let tenant = &services.tenant;
            let before = MemberCounter.count(tenant).await.unwrap();
            test.freeze_reads(&services.database).await.unwrap();
            let input = NewUser {
                email: "seat@example.com".to_owned(),
                name: "Seat".to_owned(),
                password: Some("correct horse battery staple".to_owned()),
            };
            let user = services.users.create(tenant, Actor::system(), input).await.unwrap().id;
            crate::testing::grant_admin(tenant, user).await;
            assert_eq!(MemberCounter.count(tenant).await.unwrap(), before + 1);
        })
        .await
        .unwrap();
    }
}
