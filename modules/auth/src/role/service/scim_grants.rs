//! Membership do SCIM cấp (bước 66): nhóm của hệ thống danh tính → role ở nút theo luật ánh xạ
//! của khách. Chỉ dòng membership SCIM tự tạo (ID ghi ở `auth_scim_grants.user_role_id`) bị SCIM gỡ;
//! membership gán tay — kể cả khi trùng (nút, role), kể cả khi người quản trị gán lại đúng role SCIM
//! đã cấp — không bao giờ bị đụng.

use super::*;
use crate::scim::entity::{grant, scim_user};

/// Trạng thái liên kết SCIM của một tài khoản mà lần đồng bộ đã xét khi quyết có thu hồi cửa vào cũ hay không
/// (`ScimService::guard_link_raise`, D-20261128-scim-owners): người tạo liên kết và email. Lần cấp kiểm lại nó DƯỚI
/// khoá dòng người dùng — đổi email qua SCIM cũng khoá dòng đó, nên hai việc nối đuôi nhau: email / người tạo đổi
/// giữa lúc xét và lúc cấp thì không cấp (`auth.scim_link_changed`), lần đồng bộ xét lại từ đầu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScimLink {
    pub created_by: Option<Uuid>,
    pub email: String,
}

/// Đích của một lần đồng bộ membership SCIM cho một người: (nút, role) muốn giữ, (nút, role) chờ duyệt (không cấp,
/// không gỡ), và trạng thái liên kết đã xét ([`ScimLink`]).
pub(crate) struct ScimTarget<'a> {
    pub wanted: BTreeSet<(Uuid, Uuid)>,
    pub waiting: &'a BTreeSet<(Uuid, Uuid)>,
    /// Dòng thành viên nhóm (id) làm căn cứ cho từng cặp của `wanted`: chỉ thêm cặp còn ít nhất một dòng căn cứ.
    pub basis: &'a std::collections::BTreeMap<(Uuid, Uuid), Vec<Uuid>>,
    pub link: Option<&'a ScimLink>,
}

/// Liên kết SCIM hay email của tài khoản đổi trong lúc đồng bộ role (bên gọi thử lại từ đầu).
pub(crate) fn scim_link_changed() -> Error {
    Error::conflict(
        "auth.scim_link_changed",
        "The account's email or SCIM link changed while its roles were being synced; send the \
         request again.",
    )
}

impl RoleService {
    /// Đặt membership do SCIM cấp của người `user_id` thành đúng `wanted` (nút, role). Trả `true`
    /// khi có thay đổi. Giữ hạn mức số nhân sự của gói như mọi lần gán role; không gỡ được admin
    /// cuối cùng (`auth.last_admin`). Tài khoản không có (vừa bị xoá) hay là người mua: bỏ qua.
    ///
    /// `authority`: người chịu trách nhiệm cho lần đổi này — người tạo token SCIM (tính lúc dùng
    /// token) hay người đổi luật ánh xạ. Chỉ thêm / gỡ (nút, role) mà `authority` cấp được
    /// (`grantable`, D-20261125-scim-grant-cover); phần còn lại giữ nguyên, ghi log.
    ///
    /// `waiting`: (nút, role) do nhóm cấp nhưng thành viên còn chờ duyệt (D-20261128-scim-owners) — không cấp, và
    /// dòng SCIM đã cấp trước đó cho cặp này không bị gỡ. `link`: trạng thái liên kết lúc xét thu hồi ([`ScimLink`]);
    /// khác dưới khoá dòng người dùng thì không ghi gì, trả `auth.scim_link_changed`.
    pub(crate) async fn sync_scim_grants(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        authority: &Principal,
        user_id: Uuid,
        target: ScimTarget<'_>,
    ) -> Result<bool, Error> {
        let ScimTarget { wanted, waiting, basis, link } = target;
        // Kết nối GHI: chạy ngay sau commit nhóm / luật (read replica có thể trễ).
        let read = tenant.database().write();
        let grants = grant::Entity::find()
            .filter(grant::Column::UserId.eq(user_id))
            .scoped(tenant)
            .all(read)
            .await?;
        let rows = user_role::Entity::find()
            .filter(user_role::Column::UserId.eq(user_id))
            .scoped(tenant)
            .all(read)
            .await?;
        // Còn giữ role nào sau lần này không (cho hạn mức số nhân sự), tính theo phần lần đồng bộ
        // SẼ áp được — không theo `wanted`: phần `authority` không cấp / gỡ được thì để nguyên
        // (D-20261125-scim-sync-report). Giữ khi: có membership không do SCIM tạo; hay một role muốn
        // mà đã có, hay cấp được; hay một role SCIM đã cấp mà không gỡ được. Đọc ngoài transaction như
        // `set_memberships`; chỉ để quyết có giữ chỗ trước hay không — sau khi đổi, hạn mức đối chiếu
        // với trạng thái thật.
        let granted_ids: BTreeSet<Uuid> = grants.iter().map(|row| row.user_role_id).collect();
        let manual = rows.iter().any(|row| !granted_ids.contains(&row.id));
        let held: BTreeSet<Uuid> = rows.iter().map(|row| row.id).collect();
        let live: BTreeSet<(Uuid, Uuid)> = grants
            .iter()
            .filter(|row| held.contains(&row.user_role_id))
            .map(|row| (row.org_id, row.role_id))
            .collect();
        let mut will_hold = manual || live.iter().any(|pair| waiting.contains(pair));
        for pair in &wanted {
            if will_hold {
                break;
            }
            will_hold =
                live.contains(pair) || grantable(read, tenant, authority, *pair, true).await?;
        }
        for pair in live.iter().filter(|pair| !wanted.contains(pair) && !waiting.contains(pair)) {
            if will_hold {
                break;
            }
            will_hold = !grantable(read, tenant, authority, *pair, false).await?;
        }
        let change = async {
            let changed = self
                .write_scim_grants(
                    tenant,
                    actor,
                    authority,
                    user_id,
                    ScimTarget { wanted, waiting, basis, link },
                )
                .await;
            changed.map(|changed| (changed, changed))
        };
        self.with_member_limit(tenant, user_id, will_hold, change).await
    }

    async fn write_scim_grants(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        authority: &Principal,
        user_id: Uuid,
        target: ScimTarget<'_>,
    ) -> Result<bool, Error> {
        let ScimTarget { wanted, waiting, basis, link } = target;
        let root = root_of(tenant.id()).as_uuid();
        let transaction = tenant.database().begin_write().await?;
        // Khoá dòng người dùng trước, role toàn quyền sau (cùng thứ tự với `set_memberships`).
        let locked = autoxide_kernel::rows::lock_one(
            &transaction,
            user::Entity::find_by_id(user_id)
                .filter(user::Column::Realm.eq("staff"))
                .scoped(tenant),
        )
        .await?;
        let Some(account) = locked else {
            transaction.rollback().await?;
            return Ok(false);
        };
        if let Some(expected) = link {
            let current = scim_user::Entity::find_by_id((tenant.id().as_uuid(), user_id))
                .one(&transaction)
                .await?;
            let seen = ScimLink {
                created_by: current.and_then(|row| row.created_by),
                email: account.email.clone(),
            };
            if seen != *expected {
                transaction.rollback().await?;
                tracing::warn!(%user_id, "SCIM link changed during a role sync; not applied");
                return Err(scim_link_changed());
            }
        }
        let held: HashMap<Uuid, (Uuid, Uuid)> = user_role::Entity::find()
            .filter(user_role::Column::UserId.eq(user_id))
            .scoped(tenant)
            .all(&transaction)
            .await?
            .into_iter()
            .map(|row| (row.id, (row.org_id.unwrap_or(root), row.role_id)))
            .collect();
        let grants = grant::Entity::find()
            .filter(grant::Column::UserId.eq(user_id))
            .scoped(tenant)
            .all(&transaction)
            .await?;
        // Dấu còn hiệu lực: dòng membership SCIM tạo vẫn còn. Dòng đã bị gỡ hay thay bằng tay thì
        // dấu hết hiệu lực — SCIM không gỡ thứ người khác đã đặt lại.
        let (live, stale): (Vec<&grant::Model>, Vec<&grant::Model>) =
            grants.iter().partition(|row| held.contains_key(&row.user_role_id));
        let granted: BTreeSet<(Uuid, Uuid)> =
            live.iter().map(|row| (row.org_id, row.role_id)).collect();
        let held_pairs: BTreeSet<(Uuid, Uuid)> = held.values().copied().collect();
        // Thêm: (nút, role) muốn mà chưa có membership nào. Đã có membership gán tay thì không
        // ghi nhận là của SCIM — để lần gỡ sau không lấy mất membership của người.
        let add: Vec<(Uuid, Uuid)> = wanted
            .iter()
            .filter(|pair| !granted.contains(pair) && !held_pairs.contains(pair))
            .copied()
            .collect();
        let remove: Vec<&grant::Model> = live
            .iter()
            .copied()
            .filter(|row| {
                let pair = (row.org_id, row.role_id);
                !wanted.contains(&pair) && !waiting.contains(&pair)
            })
            .collect();
        if add.is_empty() && remove.is_empty() && stale.is_empty() {
            transaction.rollback().await?;
            return Ok(false);
        }
        // "Chỉ cấp, giữ hay gỡ cái mình có": phần chênh mà `authority` không cấp / gỡ được thì để
        // nguyên (không bao giờ cấp vượt quyền). Request SCIM đổi thứ vượt quyền đã bị 403 ở bước
        // kiểm trước khi ghi nhóm; ở đây chỉ còn trạng thái do người khác đặt (luật mới đặt đồng
        // thời, lần đồng bộ trước lỗi) — để cho lần đồng bộ của người có quyền đó.
        let mut kept_add = Vec::new();
        for pair in add {
            if grantable(&transaction, tenant, authority, pair, true).await? {
                kept_add.push(pair);
            } else {
                tracing::warn!(%user_id, role_id = %pair.1, "SCIM sync left a role it may not give");
            }
        }
        // `wanted` tính NGOÀI khoá dòng người dùng: người đó có thể vừa bị gỡ khỏi nhóm (lần đồng bộ của lần gỡ đã chạy
        // xong, không còn gì để gỡ), hay bị gỡ rồi được token khác thêm lại (dòng mới, chưa được duyệt). Dưới khoá, chỉ
        // thêm cặp còn ít nhất một dòng thành viên làm căn cứ, nguyên như lúc xét, VÀ nhóm của dòng đó còn luật cấp cặp
        // này — người quản trị có thể vừa bỏ luật (D-20261128-scim-owners, D-20261129-scim-link-vouch).
        let add = if kept_add.is_empty() {
            kept_add
        } else {
            let live = live_pairs(&transaction, tenant, user_id, basis).await?;
            kept_add.into_iter().filter(|pair| live.contains(pair)).collect()
        };
        let mut kept_remove = Vec::new();
        for row in remove {
            if grantable(&transaction, tenant, authority, (row.org_id, row.role_id), false).await? {
                kept_remove.push(row);
            } else {
                tracing::warn!(%user_id, role_id = %row.role_id, "SCIM sync left a role it may not take away");
            }
        }
        let remove = kept_remove;
        if add.is_empty() && remove.is_empty() && stale.is_empty() {
            transaction.rollback().await?;
            return Ok(false);
        }
        let admins_before = count_active_admins(&transaction, tenant).await?;
        let before = memberships_json(&memberships_of(&transaction, tenant, user_id).await?);
        let now = now();
        for row in &stale {
            grant::Entity::delete_many()
                .filter(grant::Column::Id.eq(row.id))
                .scoped(tenant)
                .exec(&transaction)
                .await?;
        }
        for (org_id, role_id) in &add {
            let membership = Uuid::now_v7();
            user_role::ActiveModel {
                id: Set(membership),
                tenant_id: Set(tenant.id().as_uuid()),
                user_id: Set(user_id),
                role_id: Set(*role_id),
                org_id: Set(Some(*org_id)),
                created_at: Set(now),
            }
            .insert(&transaction)
            .await?;
            grant::ActiveModel {
                tenant_id: Set(tenant.id().as_uuid()),
                id: Set(Uuid::now_v7()),
                user_role_id: Set(membership),
                user_id: Set(user_id),
                org_id: Set(*org_id),
                role_id: Set(*role_id),
                created_at: Set(now),
            }
            .insert(&transaction)
            .await?;
        }
        for row in &remove {
            user_role::Entity::delete_many()
                .filter(user_role::Column::Id.eq(row.user_role_id))
                .scoped(tenant)
                .exec(&transaction)
                .await?;
            grant::Entity::delete_many()
                .filter(grant::Column::Id.eq(row.id))
                .scoped(tenant)
                .exec(&transaction)
                .await?;
        }
        if admins_before > 0 && count_active_admins(&transaction, tenant).await? == 0 {
            transaction.rollback().await?;
            return Err(last_admin());
        }
        let after = memberships_json(&memberships_of(&transaction, tenant, user_id).await?);
        let changed = before != after;
        if changed {
            let event = events::MembershipsChanged { before: Some(before), after: Some(after) };
            self.outbox
                .record(&transaction, tenant, actor, events::user_subject(user_id), &event)
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, changed, "SCIM memberships synced");
        Ok(changed)
    }
}

/// Xoá dấu "do SCIM cấp" của người `user_id` (xoá tài khoản; membership xoá theo foreign key).
pub(crate) async fn forget_scim_grants<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<(), Error> {
    grant::Entity::delete_many()
        .filter(grant::Column::UserId.eq(user_id))
        .scoped(tenant)
        .exec(connection)
        .await?;
    Ok(())
}

/// Xoá luật ánh xạ nhóm SCIM trỏ tới role `role_id` và dấu "do SCIM cấp" của nó (xoá role).
pub(super) async fn forget_role<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    role_id: Uuid,
) -> Result<(), Error> {
    use crate::scim::entity::mapping;
    mapping::Entity::delete_many()
        .filter(mapping::Column::RoleId.eq(role_id))
        .scoped(tenant)
        .exec(connection)
        .await?;
    grant::Entity::delete_many()
        .filter(grant::Column::RoleId.eq(role_id))
        .scoped(tenant)
        .exec(connection)
        .await?;
    Ok(())
}

/// Các cặp (nút, role) trong `basis` còn căn cứ (đọc trong `connection`): một dòng thành viên nhóm của người `user_id`
/// trong `basis` còn tồn tại, và nhóm của dòng đó còn luật ánh xạ cấp đúng cặp đó.
async fn live_pairs<C: ConnectionTrait>(
    connection: &C,
    tenant: &TenantContext,
    user_id: Uuid,
    basis: &std::collections::BTreeMap<(Uuid, Uuid), Vec<Uuid>>,
) -> Result<BTreeSet<(Uuid, Uuid)>, Error> {
    use crate::scim::entity::{mapping, member};
    let ids: BTreeSet<Uuid> = basis.values().flatten().copied().collect();
    let rows: HashMap<Uuid, Uuid> = member::Entity::find()
        .filter(member::Column::Id.is_in(ids))
        .filter(member::Column::UserId.eq(user_id))
        .scoped(tenant)
        .all(connection)
        .await?
        .into_iter()
        .map(|row| (row.id, row.group_id))
        .collect();
    let groups: BTreeSet<Uuid> = rows.values().copied().collect();
    let rules: BTreeSet<(Uuid, (Uuid, Uuid))> = mapping::Entity::find()
        .filter(mapping::Column::GroupId.is_in(groups))
        .scoped(tenant)
        .all(connection)
        .await?
        .into_iter()
        .map(|rule| (rule.group_id, (rule.org_id, rule.role_id)))
        .collect();
    Ok(basis
        .iter()
        .filter(|(pair, ids)| {
            ids.iter().any(|id| rows.get(id).is_some_and(|group| rules.contains(&(*group, **pair))))
        })
        .map(|(pair, _)| *pair)
        .collect())
}
