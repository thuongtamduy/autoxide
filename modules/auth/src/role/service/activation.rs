//! Nâng quyền đúng lúc (bước 54 P6, như Entra PIM): membership "đủ điều kiện" (`eligible`) không có hiệu lực cho tới
//! khi người giữ nó kích hoạt — lý do bắt buộc, xác nhận lại danh tính (step-up), thời lượng không quá trần của role;
//! role đánh dấu "cần duyệt" thì kích hoạt tạo yêu cầu duyệt (cơ chế duyệt của kernel, bước 51 P12) và chỉ có hiệu lực
//! khi một người KHÁC có `auth.roles.manage` duyệt. Hết hạn thì mất quyền ở request kế (so `expires_at` khi nạp quyền);
//! job `auth.role_activation_sweep` ghi trạng thái `expired` và event để audit có mốc kết thúc.

use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Record, TenantKey};
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::DatabaseRegistry;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::approvals::{ApprovalDecided, NewApproval};

use super::*;

/// Trạng thái của một lần kích hoạt.
pub(crate) const PENDING: &str = "pending";
pub(crate) const ACTIVE: &str = "active";
const REJECTED: &str = "rejected";
const ENDED: &str = "ended";
const EXPIRED: &str = "expired";
const CANCELLED: &str = "cancelled";

/// Loại yêu cầu duyệt của kernel cho một lần kích hoạt.
pub(crate) const APPROVAL_KIND: &str = "auth.role_activation";

/// Lần kích hoạt chờ duyệt quá chừng này giờ thì hết hạn (như yêu cầu duyệt của kernel).
const PENDING_HOURS: i64 = 24;

/// Trần cứng của thời lượng một lần kích hoạt (24 giờ); trần của từng role nằm trong luật của role.
pub(crate) const MAX_MINUTES: i32 = 24 * 60;

/// Role nào kích hoạt được, tối đa bao lâu, có cần duyệt không.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_role_activation_rules", scope = tenant)]
pub(crate) struct ActivationRuleRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub role_id: Uuid,
    pub max_minutes: i32,
    pub requires_approval: bool,
    pub updated_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

/// Một lần kích hoạt role đủ điều kiện.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_role_activations", scope = tenant)]
pub(crate) struct ActivationRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    pub role_id: Uuid,
    pub org_id: Uuid,
    pub reason: String,
    pub minutes: i32,
    /// `pending`, `active`, `rejected`, `ended`, `expired`, `cancelled`.
    pub status: String,
    pub approval_id: Option<Uuid>,
    pub decided_by: Option<Uuid>,
    pub starts_at: Option<Timestamp>,
    pub expires_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

/// Lần kích hoạt người gọi xin.
pub(crate) struct ActivationInput {
    pub role_id: Uuid,
    pub org_id: Uuid,
    pub reason: String,
    pub minutes: i32,
}

/// (role, nút) đang có hiệu lực nhờ kích hoạt của người `user_id` lúc này — câu nạp quyền chỉ gọi khi người đó có
/// membership đủ điều kiện. Index `auth_role_activations_user_idx`.
pub(super) async fn active_pairs(
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<std::collections::HashMap<(Uuid, Uuid), Timestamp>, Error> {
    let now = Timestamp::now();
    // `read_latest`: kết thúc sớm có hiệu lực ngay ở request kế, không chờ bản sao đọc.
    Ok(tenant
        .db()
        .read_latest()
        .find::<ActivationRow>()
        .filter(ActivationRow::USER_ID.eq(user_id))
        .filter(ActivationRow::STATUS.eq(ACTIVE.to_owned()))
        .filter(ActivationRow::STARTS_AT.lte(Some(now)))
        .filter(ActivationRow::EXPIRES_AT.gt(Some(now)))
        .all()
        .await?
        .into_iter()
        .filter_map(|row| row.expires_at.map(|end| ((row.role_id, row.org_id), end)))
        .collect())
}

fn activation_not_found(id: Uuid) -> Error {
    Error::not_found(
        "auth.role_activation_not_found",
        "There is no role activation `{id}` for you.",
    )
    .with_param("id", id)
}

fn summary(row: &ActivationRow, role: &str) -> events::ActivationSnapshot {
    events::ActivationSnapshot {
        activation_id: row.id,
        user_id: row.user_id,
        role_id: row.role_id,
        role: role.to_owned(),
        org_id: row.org_id,
        minutes: row.minutes,
        reason: row.reason.clone(),
        status: row.status.clone(),
        approval_id: row.approval_id,
        starts_at: row.starts_at,
        expires_at: row.expires_at,
        approved_by: None,
    }
}

impl RoleService {
    /// Luật kích hoạt của role `role_id` (`None`: role không kích hoạt được).
    pub(crate) async fn activation_rule(
        &self,
        tenant: &TenantContext,
        role_id: Uuid,
    ) -> Result<Option<ActivationRuleRow>, Error> {
        tenant
            .db()
            .read()
            .find::<ActivationRuleRow>()
            .filter(ActivationRuleRow::ROLE_ID.eq(role_id))
            .one()
            .await
    }

    /// Đặt (`Some((phút tối đa, cần duyệt))`) hay bỏ (`None`) luật kích hoạt của role `role_id`. Người đặt phải cấp
    /// được role đó ở nút gốc (như gán role). Bỏ luật: membership đủ điều kiện của role không kích hoạt được nữa,
    /// lần kích hoạt đang chờ / đang chạy kết thúc ngay.
    pub(crate) async fn set_activation_rule(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        role_id: Uuid,
        rule: Option<(i32, bool)>,
    ) -> Result<Option<ActivationRuleRow>, Error> {
        if let Some((minutes, _)) = rule
            && !(1..=MAX_MINUTES).contains(&minutes)
        {
            return Err(Error::validation(vec![
                FieldError::new("max_minutes", "range", "must be between 1 and {max}")
                    .with_param("max", MAX_MINUTES),
            ]));
        }
        let transaction = tenant.db().begin_write().await?;
        let role = transaction.find::<RoleRow>().filter(RoleRow::ID.eq(role_id)).one().await?;
        let Some(role) = role else {
            transaction.rollback().await?;
            return Err(role_not_found(role_id));
        };
        let root = root_of(tenant.id()).as_uuid();
        // Không ai đổi luật kích hoạt của role chính mình chỉ đủ điều kiện (vd bỏ "cần duyệt" trong lúc đang kích hoạt
        // nó). Người giữ role đó thường trực (vd admin đặt luật cho `admin`) thì được.
        let holds = transaction
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(actor.user_id()))
            .filter(UserRoleRow::ROLE_ID.eq(role_id))
            .filter(UserRoleRow::ELIGIBLE.eq(true))
            .exists()
            .await?;
        if holds {
            transaction.rollback().await?;
            return Err(own_eligible_role());
        }
        if let Err(error) =
            require_grantable(&transaction, tenant, actor, &[(root, role_id)], &[]).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        // Đổi luật kích hoạt của role rủi ro cao (vd bỏ "cần duyệt") là nới quyền cho mọi người đủ điều kiện: người đặt
        // vừa xác nhận lại (step-up).
        if let Err(error) = self.require_fresh_grant(&transaction, actor, [role_id], []).await {
            transaction.rollback().await?;
            return Err(error);
        }
        let before = transaction
            .find::<ActivationRuleRow>()
            .filter(ActivationRuleRow::ROLE_ID.eq(role_id))
            .one()
            .await?;
        transaction
            .delete::<ActivationRuleRow>()
            .filter(ActivationRuleRow::ROLE_ID.eq(role_id))
            .exec()
            .await?;
        let after = match rule {
            Some((max_minutes, requires_approval)) => {
                let row = ActivationRuleRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    role_id,
                    max_minutes,
                    requires_approval,
                    updated_by: Some(actor.user_id()),
                    updated_at: now(),
                };
                transaction.insert(row.clone()).exec().await?;
                Some(row)
            }
            None => None,
        };
        // Bỏ luật: lần kích hoạt đang chờ / đang chạy của role kết thúc ngay (không giữ tới hết hạn).
        if after.is_none() {
            self.end_unbacked(&transaction, tenant, Actor::from(actor), Some(role_id), None, true)
                .await?;
        }
        let view = |row: &ActivationRuleRow| events::ActivationRuleSnapshot {
            role_id: row.role_id,
            role: role.name.clone(),
            max_minutes: row.max_minutes,
            requires_approval: row.requires_approval,
        };
        let event = events::RoleActivationRuleSet(Change::new(
            before.as_ref().map(view),
            after.as_ref().map(view),
        ));
        self.outbox
            .record(&transaction, tenant, Actor::from(actor), role_subject(role_id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Người gọi kích hoạt role đủ điều kiện của mình. Chỉ phiên đăng nhập, vừa xác nhận lại danh tính (step-up);
    /// trả lần kích hoạt (`active`, hay `pending` khi role cần duyệt).
    pub(crate) async fn activate(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: ActivationInput,
    ) -> Result<ActivationRow, Error> {
        crate::access::require_session(principal)?;
        principal.require_fresh_named(APPROVAL_KIND)?;
        let mut problems = Vec::new();
        let reason = input.reason.trim().to_owned();
        let length = reason.chars().count();
        if !(10..=500).contains(&length) {
            problems.push(FieldError::new(
                "reason",
                "length",
                "must be 10 to 500 characters: say why you need the role now",
            ));
        }
        let rule = self.activation_rule(tenant, input.role_id).await?;
        let Some(rule) = rule else {
            return Err(Error::validation(vec![FieldError::new(
                "role_id",
                "not_activatable",
                "is not a role that can be activated",
            )]));
        };
        if !(1..=rule.max_minutes).contains(&input.minutes) {
            problems.push(
                FieldError::new("minutes", "range", "must be between 1 and {max}")
                    .with_param("max", rule.max_minutes),
            );
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let user_id = principal.user_id();
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng: hai lần kích hoạt đồng thời của cùng người nối đuôi nhau (không tạo hai lần sống).
        let locked = transaction
            .update::<UserRow>()
            .set(UserRow::UPDATED_AT, now())
            .filter(UserRow::ID.eq(user_id))
            .exec()
            .await?;
        let eligible = transaction
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(user_id))
            .filter(UserRoleRow::ROLE_ID.eq(input.role_id))
            .filter(UserRoleRow::ORG_ID.eq(Some(input.org_id)))
            .filter(UserRoleRow::ELIGIBLE.eq(true))
            .exists()
            .await?;
        // Luật đọc lại trong transaction, có khoá dòng: lệnh bỏ / đổi luật chạy cùng lúc nối đuôi với lần kích hoạt này
        // (bỏ luật xong mới tới thì không kích hoạt được; tới trước thì lệnh bỏ luật thấy và kết thúc nó).
        let rule = transaction
            .find::<ActivationRuleRow>()
            .filter(ActivationRuleRow::ROLE_ID.eq(input.role_id))
            .for_update()
            .one()
            .await?;
        let Some(rule) = rule else {
            transaction.rollback().await?;
            return Err(Error::validation(vec![FieldError::new(
                "role_id",
                "not_activatable",
                "is not a role that can be activated",
            )]));
        };
        if input.minutes > rule.max_minutes {
            transaction.rollback().await?;
            return Err(Error::validation(vec![
                FieldError::new("minutes", "range", "must be between 1 and {max}")
                    .with_param("max", rule.max_minutes),
            ]));
        }
        if locked == 0 || !eligible {
            transaction.rollback().await?;
            return Err(Error::forbidden(
                "auth.role_not_eligible",
                "You are not eligible for this role in this unit; an administrator makes you \
                 eligible with `PUT /api/v1/auth/users/{id}/memberships` (`eligible_role_ids`).",
            ));
        }
        let now = now();
        let live = transaction
            .find::<ActivationRow>()
            .filter(ActivationRow::USER_ID.eq(user_id))
            .filter(ActivationRow::ROLE_ID.eq(input.role_id))
            .filter(ActivationRow::ORG_ID.eq(input.org_id))
            .filter(
                Cond::any()
                    .with(Cond::all().with(ActivationRow::STATUS.eq(PENDING.to_owned())).with(
                        ActivationRow::CREATED_AT.gt(now - Duration::from_hours(PENDING_HOURS)),
                    ))
                    .with(
                        Cond::all()
                            .with(ActivationRow::STATUS.eq(ACTIVE.to_owned()))
                            .with(ActivationRow::EXPIRES_AT.gt(Some(now))),
                    ),
            )
            .exists()
            .await?;
        if live {
            transaction.rollback().await?;
            return Err(Error::conflict(
                "auth.role_activation_exists",
                "This role is already active or waiting for approval for you in this unit; end it \
                 first with `DELETE /api/v1/auth/me/role-activations/{id}`.",
            ));
        }
        let role =
            transaction.find::<RoleRow>().filter(RoleRow::ID.eq(input.role_id)).one().await?;
        let role_name = role.map(|role| role.name).unwrap_or_default();
        let id = Uuid::now_v7();
        let mut row = ActivationRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            user_id,
            role_id: input.role_id,
            org_id: input.org_id,
            reason,
            minutes: input.minutes,
            status: ACTIVE.to_owned(),
            approval_id: None,
            decided_by: None,
            starts_at: Some(now),
            expires_at: Some(now + Duration::from_mins(i64::from(input.minutes))),
            ended_at: None,
            created_at: now,
        };
        if rule.requires_approval {
            row.status = PENDING.to_owned();
            row.starts_at = None;
            row.expires_at = None;
            let request = NewApproval::new(
                APPROVAL_KIND,
                id.to_string(),
                format!(
                    "Activate role `{role_name}` for {} minutes: {}",
                    input.minutes, row.reason
                ),
                user_id,
                vec![crate::permissions::ROLES_MANAGE.name().to_owned()],
            );
            row.approval_id = Some(
                autoxide_kernel::unstable::approvals::raise(&transaction, tenant, request).await?,
            );
        }
        transaction.insert(row.clone()).exec().await?;
        let after = summary(&row, &role_name);
        let subject = events::user_subject(user_id);
        if rule.requires_approval {
            let event = events::RoleActivationRequested(Change::created(after));
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), subject, &event)
                .await?;
        } else {
            let event = events::RoleActivated(Change::created(after));
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), subject, &event)
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(activation_id = %id, status = %row.status, "role activation");
        Ok(row)
    }

    /// Lần kích hoạt `id` của người `user_id`.
    pub(crate) async fn my_activation(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        id: Uuid,
    ) -> Result<ActivationRow, Error> {
        tenant
            .db()
            .read()
            .find::<ActivationRow>()
            .filter(ActivationRow::ID.eq(id))
            .filter(ActivationRow::USER_ID.eq(user_id))
            .one()
            .await?
            .ok_or_else(|| activation_not_found(id))
    }

    /// Một trang lần kích hoạt, mới nhất trước trừ `order=asc`: của người `user_id`, hay của cả khách (`None`).
    pub(crate) async fn activations_page(
        &self,
        tenant: &TenantContext,
        user_id: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<ActivationRow>, Error> {
        let read = tenant.db().read();
        let mut select = read.find::<ActivationRow>();
        if let Some(user_id) = user_id {
            select = select.filter(ActivationRow::USER_ID.eq(user_id));
        }
        select.page(ActivationRow::ID, page).await
    }

    /// Người gọi kết thúc sớm lần kích hoạt của mình (đang chờ duyệt: huỷ).
    pub(crate) async fn end_activation(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ActivationRow, Error> {
        let user_id = principal.user_id();
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<ActivationRow>()
            .filter(ActivationRow::ID.eq(id))
            .filter(ActivationRow::USER_ID.eq(user_id))
            .for_update()
            .one()
            .await?;
        let Some(row) = row else {
            transaction.rollback().await?;
            return Err(activation_not_found(id));
        };
        let now = now();
        let live = row.status == PENDING
            || (row.status == ACTIVE && row.expires_at.is_some_and(|at| at > now));
        if !live {
            transaction.rollback().await?;
            return Ok(row);
        }
        let row = self.end_one(&transaction, tenant, Actor::from(principal), row, now).await?;
        transaction.commit().await?;
        Ok(row)
    }

    async fn end_one(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        row: ActivationRow,
        now: Timestamp,
    ) -> Result<ActivationRow, Error> {
        end_one(transaction, tenant, &self.outbox, actor, row, now).await
    }

    /// Kết thúc trong `transaction` mọi lần kích hoạt còn sống của role `role_id` (luật kích hoạt vừa bị bỏ, role bị
    /// xoá) hay của người `user_id` (membership vừa viết lại) mà không còn membership đủ điều kiện khớp (role, nút):
    /// quyền tạm không sống lâu hơn thứ cho phép nó, và không "sống lại" khi membership được thêm lại trong hạn.
    pub(super) async fn end_unbacked(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        role_id: Option<Uuid>,
        user_id: Option<Uuid>,
        rule_removed: bool,
    ) -> Result<(), Error> {
        let now = now();
        let mut select = transaction
            .find::<ActivationRow>()
            .filter(ActivationRow::STATUS.is_in([PENDING.to_owned(), ACTIVE.to_owned()]));
        if let Some(role_id) = role_id {
            select = select.filter(ActivationRow::ROLE_ID.eq(role_id));
        }
        if let Some(user_id) = user_id {
            select = select.filter(ActivationRow::USER_ID.eq(user_id));
        }
        for row in select.for_update().all().await? {
            if row.status == ACTIVE && row.expires_at.is_none_or(|at| at <= now) {
                continue;
            }
            let backed = !rule_removed
                && eligible_roles(transaction, row.user_id, row.org_id)
                    .await?
                    .contains(&row.role_id);
            if !backed {
                self.end_one(transaction, tenant, actor, row, now).await?;
            }
        }
        Ok(())
    }

    /// Kết quả duyệt (event `kernel.approval_decided` loại [`APPROVAL_KIND`]): duyệt → có hiệu lực từ lúc duyệt; từ
    /// chối → `rejected`. Chỉ đổi lần kích hoạt còn `pending` (nhận lại event, người xin đã huỷ: không làm gì).
    async fn decided(
        &self,
        tenant: &TenantContext,
        decision: &ApprovalDecided,
        guardrails: &crate::guardrail::GuardrailService,
    ) -> Result<(), Error> {
        let Some(id) = decision.reference.as_deref().and_then(|raw| raw.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<ActivationRow>()
            .filter(ActivationRow::ID.eq(id))
            .filter(ActivationRow::STATUS.eq(PENDING.to_owned()))
            .filter(ActivationRow::APPROVAL_ID.eq(Some(decision.approval_id)))
            .for_update()
            .one()
            .await?;
        let Some(mut row) = row else {
            transaction.rollback().await?;
            return Ok(());
        };
        let now = now();
        let mut approved = decision.status == "approved";
        row.decided_by = decision.decided_by;
        // Người duyệt phải cấp được đúng role đó ở đúng nút (như gán role): quản lý một chi nhánh không mở được admin
        // ở nút gốc. Không cấp được → coi như từ chối (kernel không biết role nào đang được xin). Quyền của người duyệt
        // là quyền LÚC BẤM DUYỆT, kernel giữ lại (đã qua rào của khách cha, điều kiện membership của request đó) — không
        // dựng lại ở đây, ngoài request (điều kiện IP coi như thoả, không có rào). Yêu cầu quyết trước khi kernel giữ:
        // dựng như một request không biết địa chỉ (điều kiện IP không thoả — phía chặt), rồi áp rào.
        let mut out_of_scope = false;
        if approved {
            let kept = autoxide_kernel::unstable::approvals::decider(
                &transaction,
                tenant,
                APPROVAL_KIND,
                decision.approval_id,
            )
            .await?;
            let decider = match (kept, decision.decided_by) {
                (Some(kept), Some(id)) if kept.user_id() == id => Some(kept),
                (Some(_), _) => None,
                (None, Some(id)) => {
                    let facts = crate::role::conditions::RequestFacts::new(None);
                    match self.user_principal_at(tenant, id, &facts).await? {
                        Some((_, principal)) => Some(guardrails.apply(principal).await?),
                        None => None,
                    }
                }
                (None, None) => None,
            };
            let pair = [(row.org_id, row.role_id)];
            let allowed = match &decider {
                Some(decider) => {
                    require_grantable(&transaction, tenant, decider, &pair, &[]).await.is_ok()
                }
                None => false,
            };
            if !allowed {
                approved = false;
                out_of_scope = true;
            }
        }
        if approved {
            row.status = ACTIVE.to_owned();
            row.starts_at = Some(now);
            row.expires_at = Some(now + Duration::from_mins(i64::from(row.minutes)));
        } else {
            row.status = REJECTED.to_owned();
            row.ended_at = Some(now);
        }
        transaction
            .update::<ActivationRow>()
            .set(ActivationRow::STATUS, row.status.clone())
            .set(ActivationRow::DECIDED_BY, row.decided_by)
            .set(ActivationRow::STARTS_AT, row.starts_at)
            .set(ActivationRow::EXPIRES_AT, row.expires_at)
            .set(ActivationRow::ENDED_AT, row.ended_at)
            .filter(ActivationRow::ID.eq(id))
            .exec()
            .await?;
        let mut after = summary(&row, "");
        after.approved_by = Some(row.decided_by);
        if out_of_scope {
            after.reason = "approver_out_of_scope".to_owned();
        }
        let actor = row.decided_by.map_or_else(Actor::system, Actor::user);
        let subject = events::user_subject(row.user_id);
        if approved {
            let event = events::RoleActivated(Change::created(after));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        } else {
            let event = events::RoleActivationEnded(Change::created(after));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        }
        transaction.commit().await
    }

    /// Ghi `expired` cho lần kích hoạt đã hết hạn của khách `tenant` (tối đa `limit` lần), kèm event. Quyền đã mất từ
    /// lúc hết hạn; đây chỉ là mốc cho audit.
    async fn expire(&self, tenant: &TenantContext, ids: &[Uuid]) -> Result<(), Error> {
        let now = now();
        for id in ids {
            let transaction = tenant.db().begin_write().await?;
            let expired = Cond::any()
                .with(
                    Cond::all()
                        .with(ActivationRow::STATUS.eq(ACTIVE.to_owned()))
                        .with(ActivationRow::EXPIRES_AT.lte(Some(now))),
                )
                .with(Cond::all().with(ActivationRow::STATUS.eq(PENDING.to_owned())).with(
                    ActivationRow::CREATED_AT.lte(now - Duration::from_hours(PENDING_HOURS)),
                ));
            let row = transaction
                .find::<ActivationRow>()
                .filter(ActivationRow::ID.eq(*id))
                .filter(expired)
                .for_update()
                .one()
                .await?;
            let Some(mut row) = row else {
                transaction.rollback().await?;
                continue;
            };
            row.status = EXPIRED.to_owned();
            row.ended_at = row.expires_at.or(Some(now));
            transaction
                .update::<ActivationRow>()
                .set(ActivationRow::STATUS, row.status.clone())
                .set(ActivationRow::ENDED_AT, row.ended_at)
                .filter(ActivationRow::ID.eq(*id))
                .exec()
                .await?;
            let event = events::RoleActivationEnded(Change::created(summary(&row, "")));
            let subject = events::user_subject(row.user_id);
            self.outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
            transaction.commit().await?;
        }
        Ok(())
    }
}

/// Lỗi khi người gán tự biến role đủ điều kiện của mình thành role thường.
pub(super) fn own_eligible_role() -> Error {
    Error::forbidden(
        "auth.own_eligible_role",
        "You cannot turn a role you are only eligible for into a role you always hold: activate it \
         with `POST /api/v1/auth/me/role-activations`, or ask another administrator.",
    )
}

// Kết thúc một lần kích hoạt còn sống (đang chờ duyệt → `cancelled`, đang chạy → `ended`) trong `transaction`: rút
// yêu cầu duyệt còn chờ của kernel (không ai duyệt được nữa), ghi event `auth.role_activation_ended`.
async fn end_one(
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    actor: Actor,
    mut row: ActivationRow,
    now: Timestamp,
) -> Result<ActivationRow, Error> {
    let pending = row.status == PENDING;
    row.status = if pending { CANCELLED } else { ENDED }.to_owned();
    row.ended_at = Some(now);
    transaction
        .update::<ActivationRow>()
        .set(ActivationRow::STATUS, row.status.clone())
        .set(ActivationRow::ENDED_AT, Some(now))
        .filter(ActivationRow::ID.eq(row.id))
        .exec()
        .await?;
    if pending && let Some(approval) = row.approval_id {
        autoxide_kernel::unstable::approvals::withdraw(transaction, tenant, approval).await?;
    }
    let event = events::RoleActivationEnded(Change::created(summary(&row, "")));
    let subject = events::user_subject(row.user_id);
    outbox.record(transaction, tenant, actor, subject, &event).await?;
    Ok(row)
}

/// Kết thúc trong `transaction` mọi lần kích hoạt còn sống của người `user_id` (tài khoản bị xoá): không còn ai dùng
/// được quyền tạm hay duyệt yêu cầu còn chờ của nó.
pub(crate) async fn end_all_of_user(
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    actor: Actor,
    user_id: Uuid,
) -> Result<(), Error> {
    let now = now();
    let rows = transaction
        .find::<ActivationRow>()
        .filter(ActivationRow::USER_ID.eq(user_id))
        .filter(ActivationRow::STATUS.is_in([PENDING.to_owned(), ACTIVE.to_owned()]))
        .for_update()
        .all()
        .await?;
    for row in rows {
        end_one(transaction, tenant, outbox, actor, row, now).await?;
    }
    Ok(())
}

/// Role đủ điều kiện của người `user_id` ở nút `org_id`.
pub(super) async fn eligible_roles<H: Handle<Access = InTenant>>(
    connection: &H,
    user_id: Uuid,
    org_id: Uuid,
) -> Result<BTreeSet<Uuid>, Error> {
    Ok(connection
        .find::<UserRoleRow>()
        .filter(UserRoleRow::USER_ID.eq(user_id))
        .filter(UserRoleRow::ORG_ID.eq(Some(org_id)))
        .filter(UserRoleRow::ELIGIBLE.eq(true))
        .all()
        .await?
        .into_iter()
        .map(|row| row.role_id)
        .collect())
}

/// Lỗi của `eligible_role_ids` ở một nút: phải nằm trong `role_ids` và role phải có luật kích hoạt.
pub(super) async fn eligible_problems<H: Handle<Access = InTenant>>(
    connection: &H,
    field: &str,
    roles: &BTreeSet<Uuid>,
    eligible: &BTreeSet<Uuid>,
) -> Result<Vec<FieldError>, Error> {
    if eligible.is_empty() {
        return Ok(Vec::new());
    }
    let ruled: BTreeSet<Uuid> = connection
        .find::<ActivationRuleRow>()
        .filter(ActivationRuleRow::ROLE_ID.is_in(eligible.iter().copied()))
        .all()
        .await?
        .into_iter()
        .map(|row| row.role_id)
        .collect();
    let bad = eligible.iter().any(|role| !roles.contains(role) || !ruled.contains(role));
    Ok(if bad {
        vec![FieldError::new(
            format!("{field}eligible_role_ids"),
            "invalid",
            "must list only roles of `role_ids` that can be activated (see `PUT /api/v1/auth/roles/{id}/activation`)",
        )]
    } else {
        Vec::new()
    })
}

/// Lần gán `wanted` cho CHÍNH người đang giữ `held` có biến một role đủ điều kiện của họ thành role thường không.
pub(super) fn self_activates(
    held: &[UserRoleRow],
    wanted: &[(Uuid, BTreeSet<Uuid>)],
    eligible_of: &[BTreeSet<Uuid>],
    root: Uuid,
) -> bool {
    held.iter().filter(|row| row.eligible).any(|row| {
        let org = row.org_id.unwrap_or(root);
        wanted.iter().zip(eligible_of).any(|((wanted_org, roles), eligible)| {
            *wanted_org == org && roles.contains(&row.role_id) && !eligible.contains(&row.role_id)
        })
    })
}

/// Nghe `kernel.approval_decided`: lần kích hoạt cần duyệt.
pub(crate) struct ActivationDecisions {
    pub roles: Arc<RoleService>,
    pub guardrails: Arc<crate::guardrail::GuardrailService>,
}

#[autoxide_kernel::async_trait]
impl EventHandler for ActivationDecisions {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Ok(decision) = serde_json::from_value::<ApprovalDecided>(event.payload.clone()) else {
            return Ok(());
        };
        if decision.kind.as_deref() != Some(APPROVAL_KIND) {
            return Ok(());
        }
        self.roles.decided(&event.tenant, &decision, &self.guardrails).await
    }
}

/// Đăng ký nghe kết quả duyệt.
pub(crate) fn subscriptions(
    roles: Arc<RoleService>,
    guardrails: Arc<crate::guardrail::GuardrailService>,
) -> Vec<Subscription> {
    let decisions = ActivationDecisions { roles, guardrails };
    vec![Subscription::new("kernel.approval_decided", Arc::new(decisions))]
}

/// Loại job (cũng là tên lịch) ghi `expired` cho lần kích hoạt hết hạn.
pub(crate) const SWEEP: &str = "auth.role_activation_sweep";

/// Chạy 5 phút một lần.
pub(crate) fn sweep_schedule() -> Schedule {
    Schedule::new(SWEEP, SWEEP, std::time::Duration::from_secs(300))
}

/// Quét mọi khách trên một database (index `auth_role_activations_sweep_idx`), rồi ghi từng lần ở khách của nó.
pub(crate) struct ActivationSweep {
    pub roles: Arc<RoleService>,
    pub databases: DatabaseRegistry,
}

/// Số lần kích hoạt tối đa mỗi lượt quét; còn thì lượt sau.
const SWEEP_LIMIT: u64 = 500;

#[autoxide_kernel::async_trait]
impl JobHandler for ActivationSweep {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep: AllTenants<'_> = job.all_tenants("expired role activations of every tenant");
        // tenant-scope: job định kỳ của cả database, ghi từng dòng ở đúng khách của nó.
        let now = now();
        let mut due = sweep
            .read()
            .find::<ActivationRow>()
            .filter(ActivationRow::STATUS.eq(ACTIVE.to_owned()))
            .filter(ActivationRow::EXPIRES_AT.lte(Some(now)))
            .limit(SWEEP_LIMIT)
            .all()
            .await?;
        // Chờ duyệt quá hạn: hết hạn như yêu cầu duyệt của kernel.
        due.extend(
            sweep
                .read()
                .find::<ActivationRow>()
                .filter(ActivationRow::STATUS.eq(PENDING.to_owned()))
                .filter(ActivationRow::CREATED_AT.lte(now - Duration::from_hours(PENDING_HOURS)))
                .limit(SWEEP_LIMIT)
                .all()
                .await?,
        );
        let mut by_tenant: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for row in due {
            by_tenant.entry(row.tenant_id.as_uuid()).or_default().push(row.id);
        }
        for (tenant, ids) in by_tenant {
            let tenant = self
                .databases
                .tenant(autoxide_kernel::tenancy::TenantId::from_uuid(tenant))
                .await?;
            self.roles.expire(&tenant, &ids).await?;
        }
        Ok(())
    }
}
