//! Người chịu trách nhiệm cho dữ liệu SCIM.
//!
//! - **Thành viên nhóm** (`auth_scim_group_members.added_by`): người tạo token SCIM đã đưa người vào nhóm, hay người
//!   đã duyệt. Luật ánh xạ của nhóm chỉ cấp role cho thành viên mà người này cấp được role đó (quyền LÚC NÀY); còn
//!   lại là "chờ duyệt" — token quyền thấp đưa người vào nhóm chưa có luật thì luật admin đặt sau không biến họ thành
//!   admin. Thành viên chờ duyệt không bị gỡ role họ đã có (không đổi gì cho người đang giữ).
//! - **Liên kết tài khoản** (`auth_scim_users.created_by`): người tạo token đã tạo hay nhận về liên kết, hay đã đổi
//!   email của nó qua SCIM, hay đã duyệt tài khoản — người BẢO LÃNH tài khoản và email của nó. Luật nhóm chỉ cấp
//!   (nút, role) mà người bảo lãnh cũng cấp được; còn lại chờ duyệt. Duyệt chuyển bảo lãnh
//!   sang người duyệt và thu hồi mọi cửa vào cũ khi người bảo lãnh cũ không cấp được role của nhóm.
//!
//! NULL (dòng trước m0049): không biết ai — không cấp được gì.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::ScimService;
use super::entity::{ScimMappingRow, ScimMemberRow, ScimUserRow};
use crate::role::{ScimBatch, ScimLink};

/// (Nút, role).
pub(super) type Pair = (Uuid, Uuid);

/// Hỏi "người `owner` cấp được (nút, role) này không" trong một lần đồng bộ, nhớ kết quả: một nhóm thường có ít người
/// đưa vào và ít luật.
pub(super) struct Owners<'a> {
    service: &'a ScimService,
    tenant: &'a TenantContext,
    principals: HashMap<Option<Uuid>, Principal>,
    answers: HashMap<(Option<Uuid>, Pair), bool>,
}

impl<'a> Owners<'a> {
    pub(super) fn new(service: &'a ScimService, tenant: &'a TenantContext) -> Self {
        Owners { service, tenant, principals: HashMap::new(), answers: HashMap::new() }
    }

    /// `owner` (người chịu trách nhiệm, tính quyền lúc này như token SCIM — `authority_of`) cấp được `pair` không.
    pub(super) async fn can_give(
        &mut self,
        owner: Option<Uuid>,
        pair: Pair,
    ) -> Result<bool, Error> {
        if let Some(answer) = self.answers.get(&(owner, pair)) {
            return Ok(*answer);
        }
        let principal = match self.principals.get(&owner) {
            Some(principal) => principal,
            None => {
                let principal = self.service.authority_of(self.tenant, owner).await?;
                self.principals.entry(owner).or_insert(principal)
            }
        };
        // Kết nối GHI (transaction ngắn chỉ đọc): chạy ngay sau commit nhóm / luật (read replica có thể trễ).
        let transaction = self.tenant.db().begin_write().await?;
        let answer = crate::role::grantable(
            &transaction,
            self.tenant,
            self.service.roles.catalog(),
            principal,
            pair,
            true,
        )
        .await?;
        transaction.commit().await?;
        self.answers.insert((owner, pair), answer);
        Ok(answer)
    }
}

/// (Nút, role) một người phải giữ theo nhóm và luật ánh xạ: `give` — có ít nhất một nhóm mà người đưa họ vào cấp
/// được VÀ người bảo lãnh liên kết SCIM của họ cấp được; `waiting` — còn lại (chờ duyệt: không cấp, cũng không gỡ).
/// `basis`: các dòng thành viên nhóm (id) làm căn cứ cho từng cặp của `give` — lần cấp kiểm lại dưới khoá dòng người
/// dùng rằng một dòng căn cứ còn nguyên (gỡ rồi thêm lại là dòng mới, phải xét lại). `link`: liên kết đã xét.
#[derive(Debug, Default)]
pub(super) struct Wanted {
    pub give: BTreeSet<Pair>,
    pub waiting: BTreeSet<Pair>,
    pub basis: BTreeMap<Pair, Vec<Uuid>>,
    pub link: Option<ScimLink>,
}

/// Dữ liệu đọc trước cho một lô người của một lần đồng bộ: số câu cố định cho cả lô, không vài câu mỗi người. Là ảnh
/// chụp, có thể cũ khi tới lượt người cuối: chỉ để tính [`Wanted`] và giữ chỗ hạn mức; mọi quyết định cấp / gỡ được kiểm
/// lại dưới khoá dòng người dùng (`RoleService::sync_scim_grants`), lệch thì đọc lại đúng người đó.
pub(super) struct SyncBatch {
    members: HashMap<Uuid, Vec<ScimMemberRow>>,
    rules: Vec<ScimMappingRow>,
    links: HashMap<Uuid, ScimUserRow>,
    /// Membership, dấu "do SCIM cấp" và tài khoản của từng người.
    pub held: ScimBatch,
}

impl ScimService {
    /// Đọc [`SyncBatch`] của những người `users`. Kết nối GHI: đọc ngay sau commit nhóm / luật, read replica có thể trễ
    /// — thấy người đã bị gỡ khỏi nhóm vẫn còn thì không gỡ role.
    pub(super) async fn sync_batch(
        &self,
        tenant: &TenantContext,
        users: &[Uuid],
    ) -> Result<SyncBatch, Error> {
        let transaction = tenant.db().begin_write().await?;
        let mut members: HashMap<Uuid, Vec<ScimMemberRow>> = HashMap::new();
        for row in transaction
            .find::<ScimMemberRow>()
            .filter(ScimMemberRow::USER_ID.is_in(users.iter().copied()))
            .all()
            .await?
        {
            members.entry(row.user_id).or_default().push(row);
        }
        let groups: BTreeSet<Uuid> = members.values().flatten().map(|row| row.group_id).collect();
        let rules = transaction
            .find::<ScimMappingRow>()
            .filter(ScimMappingRow::GROUP_ID.is_in(groups))
            .all()
            .await?;
        let links = transaction
            .find::<ScimUserRow>()
            .filter(ScimUserRow::ID.is_in(users.iter().copied()))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, row))
            .collect();
        transaction.commit().await?;
        let held = self.roles.scim_batch(tenant, users).await?;
        Ok(SyncBatch { members, rules, links, held })
    }
}

impl SyncBatch {
    /// [`Wanted`] của người `user_id` (một người của lô).
    pub(super) async fn wanted(
        &self,
        owners: &mut Owners<'_>,
        user_id: Uuid,
    ) -> Result<Wanted, Error> {
        let mut wanted = Wanted::default();
        let Some(rows) = self.members.get(&user_id) else { return Ok(wanted) };
        let link = self.links.get(&user_id);
        let voucher = link.and_then(|link| link.created_by);
        if let (Some(_), Some(account)) = (link, self.held.account(user_id)) {
            wanted.link = Some(ScimLink { created_by: voucher, email: account.email.clone() });
        }
        for rule in &self.rules {
            let pair = (rule.org_id, rule.role_id);
            for row in rows.iter().filter(|row| row.group_id == rule.group_id) {
                // Người đưa vào nhóm VÀ người bảo lãnh tài khoản (cùng email của nó) đều phải cấp được cặp này: token
                // quyền thấp tạo tài khoản với email của mình rồi người khác đưa vào nhóm admin thì không cấp
                // (biến thể (i)).
                if owners.can_give(row.added_by, pair).await?
                    && owners.can_give(voucher, pair).await?
                {
                    wanted.give.insert(pair);
                    wanted.basis.entry(pair).or_default().push(row.id);
                } else {
                    wanted.waiting.insert(pair);
                }
            }
        }
        let give = &wanted.give;
        wanted.waiting.retain(|pair| !give.contains(pair));
        Ok(wanted)
    }
}

pub(crate) fn member_not_found(group_id: Uuid, user_id: Uuid) -> Error {
    Error::not_found(
        "auth.scim_member_not_found",
        "User `{user_id}` is not a member of SCIM group `{group_id}`.",
    )
    .with_param("group_id", group_id)
    .with_param("user_id", user_id)
}

pub(crate) fn member_email_changed(user_id: Uuid) -> Error {
    Error::conflict(
        "auth.scim_member_email_changed",
        "The email of user `{user_id}` is not the one you approved: it changed. Look at the account \
         again and approve with its current email if you vouch for it.",
    )
    .with_param("user_id", user_id)
}
