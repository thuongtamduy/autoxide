//! Đồng bộ membership sau khi ghi nhóm hay luật ánh xạ (tách từ [`super::groups`], chỉ di chuyển
//! code): người có thành viên đổi, người còn "chờ", kết quả từng người.

use std::collections::BTreeSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::Value;
use uuid::Uuid;

use super::entity::{ScimMappingRow, ScimMemberRow};
use super::error::ScimError;
use super::owners::{Owners, SyncBatch};
use super::{ScimCaller, ScimService};

/// Nhiều thành viên "chờ" nhất được đồng bộ lại sau một lần ghi nhóm: nhóm có hàng nghìn người chờ
/// (vd hết hạn mức nhân sự) không làm mỗi request chậm theo số người đó.
const PENDING_MAX: usize = 100;

/// Số người đọc trước trong một lô khi đồng bộ ([`SyncBatch`]). Lô càng lớn thì ảnh chụp càng cũ khi tới người cuối (cũ
/// thì xét lại, không sai); 50 đã đưa phần đọc chung về vài phần mười câu cho mỗi người.
const SYNC_BATCH: usize = 50;

/// Số lần xét lại một người khi liên kết SCIM / email của họ đổi giữa lúc xét và lúc cấp role.
const LINK_TRIES: u32 = 3;

/// Mọi ID người dùng (chuỗi là UUID) xuất hiện trong thân request: thành viên request nêu tên.
pub(super) fn named_users(body: &Value) -> BTreeSet<Uuid> {
    let mut found = BTreeSet::new();
    let mut stack = vec![body];
    while let Some(value) = stack.pop() {
        match value {
            Value::String(text) => {
                if let Ok(id) = Uuid::try_parse(text.trim()) {
                    found.insert(id);
                }
            }
            Value::Array(items) => stack.extend(items),
            Value::Object(fields) => stack.extend(fields.values()),
            _ => {}
        }
    }
    found
}

impl ScimService {
    /// Sau một lần ghi nhóm `group_id`: đồng bộ người có thành viên đổi (`changed`), cùng tối đa
    /// [`PENDING_MAX`] thành viên còn "chờ" (thiếu role mà luật của nhóm cấp — lần đồng bộ trước lỗi),
    /// ưu tiên người request nêu tên (`named`). Hệ thống danh tính gửi lại đúng request cũ thì không
    /// còn ai đổi, nhưng người chờ được nêu tên vẫn được đồng bộ lại. Trả lỗi chỉ khi người đổi hay
    /// người được nêu tên lỗi; người chờ cũ khác lỗi (vd vẫn hết chỗ) chỉ ghi log — không làm hỏng
    /// request không liên quan tới họ.
    pub(super) async fn sync_group_members(
        &self,
        caller: &ScimCaller,
        group_id: Uuid,
        changed: BTreeSet<Uuid>,
        named: &BTreeSet<Uuid>,
    ) -> Result<(), ScimError> {
        let authority = self.authority(caller).await?;
        let pending = pending_members(self, &caller.tenant, group_id, &authority).await?;
        let (first, rest): (Vec<Uuid>, Vec<Uuid>) =
            pending.into_iter().partition(|user_id| named.contains(user_id));
        let pending: BTreeSet<Uuid> = first.into_iter().chain(rest).take(PENDING_MAX).collect();
        let mut must = changed.clone();
        must.extend(pending.intersection(named).copied());
        let mut users = changed;
        users.extend(pending);
        if users.is_empty() {
            return Ok(());
        }
        let report = self.sync_in(&caller.tenant, caller.actor(), &authority, &users).await;
        match report.failed.into_iter().find(|(user_id, _)| must.contains(user_id)) {
            Some((_, error)) => Err(ScimError::from(error)),
            None => Ok(()),
        }
    }

    /// Đồng bộ membership do SCIM cấp của những người `users` theo nhóm hiện tại của họ.
    pub(crate) async fn sync_users(
        &self,
        caller: &ScimCaller,
        users: &BTreeSet<Uuid>,
    ) -> Result<(), ScimError> {
        if users.is_empty() {
            return Ok(());
        }
        let authority = self.authority(caller).await?;
        let report = self.sync_in(&caller.tenant, caller.actor(), &authority, users).await;
        // Đã đồng bộ mọi người được; còn lỗi thì báo lỗi đầu để hệ thống danh tính gửi lại. Gửi lại
        // đồng bộ lại người còn chờ (`pending_members`) dù thành viên nhóm không đổi thêm.
        match report.failed.into_iter().next() {
            Some((_, error)) => Err(ScimError::from(error)),
            None => Ok(()),
        }
    }

    /// Như [`sync_users`](Self::sync_users), cho bên gọi ngoài SCIM (đổi luật ánh xạ).
    /// `authority`: người chịu trách nhiệm — chỉ role người đó cấp / gỡ được mới được thêm / gỡ.
    /// Đồng bộ MỌI người dù có người lỗi (vd vượt hạn mức số nhân sự): một người lỗi không để những
    /// người sau thành "chờ"; trả ai đã đồng bộ xong và ai lỗi.
    pub(crate) async fn sync_in(
        &self,
        tenant: &TenantContext,
        actor: autoxide_kernel::event::Actor,
        authority: &autoxide_kernel::access::Principal,
        users: &BTreeSet<Uuid>,
    ) -> SyncReport {
        let mut report = SyncReport::default();
        // Một handle database cho cả lần đồng bộ (đọc qua kết nối ghi: ngay sau commit, replica có thể trễ).
        let mut owners = Owners::new(self, tenant);
        let users: Vec<Uuid> = users.iter().copied().collect();
        // Đọc trước theo lô; đọc lô hỏng thì mỗi người tự đọc phần của mình, để lỗi vẫn là lỗi của từng người.
        let mut batch: Option<SyncBatch> = None;
        for (index, user_id) in users.iter().enumerate() {
            if index % SYNC_BATCH == 0 {
                let end = users.len().min(index + SYNC_BATCH);
                batch = match self.sync_batch(tenant, &users[index..end]).await {
                    Ok(batch) => Some(batch),
                    Err(error) => {
                        tracing::warn!(code = error.code(), %error, "SCIM sync could not read a batch; reading user by user");
                        None
                    }
                };
            }
            let (owners, batch) = (&mut owners, &mut batch);
            let synced = async {
                // Liên kết / email / thành viên nhóm đổi giữa lúc xét và lúc ghi (`auth.scim_link_changed`): đọc lại
                // người này và xét từ đầu, vài lần; vẫn đổi thì trả lỗi để hệ thống danh tính gửi lại.
                let mut attempt = 0;
                let mut fresh;
                loop {
                    attempt += 1;
                    let batch = match batch.as_mut() {
                        Some(batch) if attempt == 1 => batch,
                        _ => {
                            fresh = self.sync_batch(tenant, &[*user_id]).await?;
                            &mut fresh
                        }
                    };
                    let wanted = batch.wanted(owners, *user_id).await?;
                    let target = crate::role::ScimTarget {
                        wanted: wanted.give.clone(),
                        waiting: &wanted.waiting,
                        basis: &wanted.basis,
                        link: wanted.link.as_ref(),
                    };
                    // `Box::pin`: future đồng bộ lớn, đặt trên heap (xem `sync_scim_grants`).
                    let result = Box::pin(self.roles.sync_scim_grants(
                        tenant,
                        actor,
                        authority,
                        &mut batch.held,
                        *user_id,
                        target,
                    ))
                    .await;
                    match result {
                        Ok(_) => break Ok::<_, autoxide_kernel::error::Error>(wanted.waiting),
                        Err(error)
                            if error.code() == "auth.scim_link_changed" && attempt < LINK_TRIES => {
                        }
                        Err(error) => break Err(error),
                    }
                }
            };
            match synced.await {
                Ok(waiting) => {
                    report.synced.push(*user_id);
                    if !waiting.is_empty() {
                        report.waiting.push((*user_id, waiting));
                    }
                }
                Err(error) => {
                    // `error` đầy đủ chỉ vào log (kể cả lỗi nội bộ); ra ngoài chỉ có mã và câu chung.
                    tracing::warn!(user_id = %user_id, code = error.code(), %error, "SCIM membership sync failed for a user");
                    report.failed.push((*user_id, error));
                }
            }
        }
        report
    }
}

/// Kết quả đồng bộ membership của một nhóm người: ai xong, ai lỗi (kèm lỗi).
#[derive(Debug, Default)]
pub(crate) struct SyncReport {
    pub synced: Vec<Uuid>,
    /// Người còn chờ duyệt (đồng bộ xong) và các (nút, role) họ chờ: người đưa họ vào nhóm không cấp được.
    pub waiting: Vec<(Uuid, BTreeSet<(Uuid, Uuid)>)>,
    pub failed: Vec<(Uuid, autoxide_kernel::error::Error)>,
}

/// Thành viên của nhóm `group_id` còn thiếu một (nút, role) mà luật của nhóm cấp VÀ `authority`
/// cấp được VÀ người đưa họ vào cấp được (không thì họ chờ duyệt) — lần đồng bộ trước
/// của họ lỗi (vượt hạn mức…). Role `authority` không cấp được không
/// làm ai "chờ" đối với nó: không thì người chỉ thiếu role đó bị chọn lại mãi, chiếm hết
/// [`PENDING_MAX`] chỗ, người sau không bao giờ được đồng bộ. Mỗi luật một câu; đọc qua kết nối ghi
/// (ngay sau commit, read replica có thể trễ).
async fn pending_members(
    service: &ScimService,
    tenant: &TenantContext,
    group_id: Uuid,
    authority: &Principal,
) -> Result<BTreeSet<Uuid>, ScimError> {
    use crate::role::entity::UserRoleRow;
    let mut owners = Owners::new(service, tenant);
    let root = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
    // Đọc trong một transaction ngắn (kết nối ghi), rồi mới hỏi `owners` (nó tự mở transaction của nó).
    let transaction = tenant.db().begin_write().await?;
    let rules = transaction
        .find::<ScimMappingRow>()
        .filter(ScimMappingRow::GROUP_ID.eq(group_id))
        .all()
        .await?;
    let mut candidates = Vec::new();
    for rule in rules {
        let pair = (rule.org_id, rule.role_id);
        if !crate::role::grantable(
            &transaction,
            tenant,
            service.roles.catalog(),
            authority,
            pair,
            true,
        )
        .await?
        {
            continue;
        }
        // `org_id` NULL nghĩa là nút gốc.
        let at_node = if rule.org_id == root {
            Cond::any()
                .with(UserRoleRow::ORG_ID.eq(Some(rule.org_id)))
                .with(UserRoleRow::ORG_ID.is_null())
        } else {
            UserRoleRow::ORG_ID.eq(Some(rule.org_id))
        };
        let holders = transaction
            .sub(UserRoleRow::USER_ID)
            .filter(at_node)
            .filter(UserRoleRow::ROLE_ID.eq(rule.role_id));
        let missing = transaction
            .find::<ScimMemberRow>()
            .filter(ScimMemberRow::GROUP_ID.eq(group_id))
            .filter(!ScimMemberRow::USER_ID.in_sub(holders))
            .all()
            .await?;
        candidates.extend(missing.into_iter().map(|row| (row, pair)));
    }
    transaction.commit().await?;
    let mut pending = BTreeSet::new();
    for (row, pair) in candidates {
        if owners.can_give(row.added_by, pair).await? {
            pending.insert(row.user_id);
        }
    }
    Ok(pending)
}
