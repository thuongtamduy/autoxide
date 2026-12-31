//! Nâng quyền đúng lúc (như Entra PIM): membership "đủ điều kiện" (`eligible`) không có hiệu lực cho tới
//! khi người giữ nó kích hoạt — lý do bắt buộc, xác nhận lại danh tính (step-up), thời lượng không quá trần của role;
//! role đánh dấu "cần duyệt" thì kích hoạt tạo yêu cầu duyệt (cơ chế duyệt của kernel) và chỉ có hiệu lực
//! khi một người KHÁC có `auth.roles.manage` duyệt. Hết hạn thì mất quyền ở request kế (so `expires_at` khi nạp quyền);
//! job `auth.role_activation_sweep` ghi trạng thái `expired` và event để audit có mốc kết thúc.

use autoxide_kernel::unstable::version::Precondition;
use std::sync::Arc;

use autoxide_kernel::db::{AllTenants, Record, TenantKey};
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::approvals::{ApprovalDecided, NewApproval};

use super::*;

// Kết quả duyệt kích hoạt (event của kernel) và kết thúc lần kích hoạt hết hạn: file riêng theo trách nhiệm.
mod decision;

// Nghe kết quả duyệt và job quét hết hạn (tách file, chỉ di chuyển code).
mod jobs;
#[cfg(test)]
pub(crate) use jobs::expire_orphans;
pub(crate) use jobs::{ActivationSweep, SWEEP, subscriptions, sweep_schedule};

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

/// Lần kích hoạt tới hạn ghi `expired` lúc `now`: đang chạy mà đã hết giờ, hay chờ duyệt quá [`PENDING_HOURS`]. Lệnh
/// ghi kiểm lại điều kiện này trong chính transaction (dòng có thể đã đổi từ lúc đọc).
pub(super) fn due(now: Timestamp) -> Cond<ActivationRow> {
    Cond::any()
        .with(
            Cond::all()
                .with(ActivationRow::STATUS.eq(ACTIVE.to_owned()))
                .with(ActivationRow::EXPIRES_AT.lte(Some(now))),
        )
        .with(
            Cond::all()
                .with(ActivationRow::STATUS.eq(PENDING.to_owned()))
                .with(ActivationRow::CREATED_AT.lte(now - Duration::from_hours(PENDING_HOURS))),
        )
}

/// (role, nút) đang có hiệu lực nhờ kích hoạt của người `user_id` lúc này — câu nạp quyền chỉ gọi khi người đó có
/// membership đủ điều kiện. Index `auth_role_activations_user_idx`.
// `read`: handle của bên gọi, đọc bản vừa commit (`read_latest()`) hay transaction ghi — kết thúc sớm có hiệu lực ngay ở request
// kế, không chờ bản sao đọc.
pub(super) async fn active_pairs<H: Handle<Access = InTenant>>(
    read: &H,
    user_id: Uuid,
) -> Result<std::collections::HashMap<(Uuid, Uuid), Timestamp>, Error> {
    let now = Timestamp::now();
    Ok(read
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
    /// lần kích hoạt đang chờ / đang chạy kết thúc ngay. `seen`: điều người gọi đã thấy; không còn đúng thì 412.
    pub(crate) async fn set_activation_rule(
        &self,
        tenant: &TenantContext,
        actor: &Principal,
        role_id: Uuid,
        rule: Option<(i32, bool)>,
        seen: Precondition,
    ) -> Result<Option<ActivationRuleRow>, Error> {
        // Luật có tác dụng với mọi người đủ điều kiện cho role, ở mọi đơn vị: key gắn đơn vị không đặt được.
        super::require_whole_tenant(actor, &crate::permissions::ROLES_MANAGE)?;
        if let Some((minutes, _)) = rule
            && !(1..=MAX_MINUTES).contains(&minutes)
        {
            return Err(Error::validation(vec![
                FieldError::new("max_minutes", "range", "must be between 1 and {max}")
                    .with_param("max", MAX_MINUTES),
            ]));
        }
        let transaction = tenant.db().begin_write().await?;
        // Hai lần đặt đầu tiên của cùng role nối đuôi nhau (chưa có dòng luật nào để khoá).
        transaction.lock_key(&format!("auth.role_activation_rule:{role_id}")).await?;
        let role = transaction.find::<RoleRow>().filter(RoleRow::ID.eq(role_id)).one().await?;
        let Some(role) = role else {
            transaction.rollback().await?;
            return Err(role_not_found(role_id));
        };
        let root = root_of(tenant.id()).as_uuid();
        // Không ai đổi luật kích hoạt của role chính mình chỉ đủ điều kiện (vd bỏ "cần duyệt" trong lúc đang kích hoạt
        // nó). Người giữ role đó thường trực (vd admin đặt luật cho `admin`) thì được.
        for person in super::behind(actor) {
            let eligible = transaction
                .find::<UserRoleRow>()
                .filter(UserRoleRow::USER_ID.eq(person))
                .filter(UserRoleRow::ROLE_ID.eq(role_id))
                .filter(UserRoleRow::ELIGIBLE.eq(true))
                .exists()
                .await?;
            if eligible {
                transaction.rollback().await?;
                return Err(actor.refusal_about(person, own_eligible_role()));
            }
        }
        if let Err(error) =
            require_grantable(&transaction, tenant, actor, &[(root, role_id)], &[]).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        self.require_still_held(&transaction, tenant, actor).await?;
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
        if let Err(error) = seen.check(before.as_ref().map(|row| row.updated_at)) {
            transaction.rollback().await?;
            return Err(error);
        }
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
                    updated_at: Timestamp::now(),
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
        // Ngoài transaction: cài đặt khách (có cache) không đọc trong transaction ghi.
        let all_staff = self.mfa_policy.all_staff(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng: hai lần kích hoạt đồng thời của cùng người nối đuôi nhau (không tạo hai lần sống).
        let locked = transaction
            .update::<UserRow>()
            .set(UserRow::UPDATED_AT, Timestamp::now())
            .filter(UserRow::ID.eq(user_id))
            .exec()
            .await?;
        // Dưới khoá dòng: tài khoản vừa bị tắt / khoá hết cửa vào / cho nghỉ (kết thúc mọi lần kích hoạt và phiên dưới
        // cùng khoá) thì không kích hoạt — không thì lần kích hoạt chen sau đó sống lại khi tài khoản được bật lại.
        if locked > 0 {
            let disabled = transaction
                .find::<UserRow>()
                .filter(UserRow::ID.eq(user_id))
                .filter(UserRow::DISABLED_AT.is_not_null())
                .exists()
                .await?;
            let ended = principal.session_id().is_some()
                && !crate::session::session_live_in(&transaction, principal).await?;
            if disabled || ended {
                transaction.rollback().await?;
                // Cùng mã như lúc xác thực gặp tài khoản bị tắt.
                return Err(if disabled {
                    crate::user::user_disabled()
                } else {
                    crate::token::session_ended()
                });
            }
        }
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
        let now = Timestamp::now();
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
        // Dưới khoá dòng người dùng (như lệnh gỡ yếu tố thứ hai): role cần MFA mà tài khoản không còn yếu tố thứ hai
        // nào thì không kích hoạt — lệnh gỡ chạy trước thì ở đây thấy; chạy sau thì nó kết thúc lần kích hoạt này.
        if let Some(role) = &role
            && super::activation_needs_mfa(&transaction, role, user_id, all_staff).await?
            && !super::has_second_factor(&transaction, user_id).await?
        {
            transaction.rollback().await?;
            return Err(super::role_requires_mfa());
        }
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
        let now = Timestamp::now();
        let live = row.status == PENDING
            || (row.status == ACTIVE && row.expires_at.is_some_and(|at| at > now));
        if !live {
            transaction.rollback().await?;
            return Ok(row);
        }
        let actor = Actor::from(principal);
        let running = row.status == ACTIVE;
        let row = self.end_one(&transaction, tenant, actor, row, now).await?;
        if running {
            withdraw(self.shares(), &transaction, tenant, actor, &[row.user_id]).await?;
        }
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
        let now = Timestamp::now();
        let mut select = transaction
            .find::<ActivationRow>()
            .filter(ActivationRow::STATUS.is_in([PENDING.to_owned(), ACTIVE.to_owned()]));
        if let Some(role_id) = role_id {
            select = select.filter(ActivationRow::ROLE_ID.eq(role_id));
        }
        if let Some(user_id) = user_id {
            select = select.filter(ActivationRow::USER_ID.eq(user_id));
        }
        let mut running = Vec::new();
        for row in select.order_asc(ActivationRow::ID).for_update().all().await? {
            if row.status == ACTIVE && row.expires_at.is_none_or(|at| at <= now) {
                continue;
            }
            let backed = !rule_removed
                && eligible_roles(transaction, row.user_id, row.org_id)
                    .await?
                    .contains(&row.role_id);
            if !backed {
                if row.status == ACTIVE && !running.contains(&row.user_id) {
                    running.push(row.user_id);
                }
                self.end_one(transaction, tenant, actor, row, now).await?;
            }
        }
        // Một lần cho mọi người vừa mất quyền tạm.
        withdraw(self.shares(), transaction, tenant, actor, &running).await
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
// yêu cầu duyệt còn chờ của kernel (không ai duyệt được nữa), ghi event `auth.role_activation_ended`. Lần đang chạy thì
// bên gọi còn rút chia sẻ người đó làm lúc giữ quyền tạm (`withdraw`, một lần cho cả transaction).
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
    shares: Option<&autoxide_kernel::unstable::access::Shares>,
    actor: Actor,
    user_id: Uuid,
) -> Result<(), Error> {
    let now = Timestamp::now();
    let rows = transaction
        .find::<ActivationRow>()
        .filter(ActivationRow::USER_ID.eq(user_id))
        .filter(ActivationRow::STATUS.is_in([PENDING.to_owned(), ACTIVE.to_owned()]))
        .order_asc(ActivationRow::ID)
        .for_update()
        .all()
        .await?;
    let running = rows.iter().any(|row| row.status == ACTIVE);
    for row in rows {
        end_one(transaction, tenant, outbox, actor, row, now).await?;
    }
    if running {
        withdraw(shares, transaction, tenant, actor, &[user_id]).await?;
    }
    Ok(())
}

/// Xoá mọi lần kích hoạt của người `user_id` vừa bị xoá, trong `transaction` của lệnh xoá — SAU khi [`end_all_of_user`] đã
/// kết thúc chúng (event, yêu cầu duyệt, chia sẻ).
pub(crate) async fn forget_user_in(
    transaction: &autoxide_kernel::db::TenantTx,
    user_id: Uuid,
) -> Result<(), Error> {
    transaction.delete::<ActivationRow>().filter(ActivationRow::USER_ID.eq(user_id)).exec().await?;
    Ok(())
}

/// Kết thúc mọi lần kích hoạt của `user_id` (và rút chia sẻ làm lúc giữ quyền tạm) khi tài khoản vừa mất yếu tố thứ hai
/// cuối cùng (TOTP đã xác nhận, passkey), trong `transaction` của lệnh gỡ — bên gọi đã khoá dòng người dùng trước khi gỡ,
/// nên thứ tự khoá như mọi đường kết thúc: người dùng → lần kích hoạt → chia sẻ. Còn yếu tố khác thì không làm gì.
pub(crate) async fn end_if_second_factor_lost(
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    shares: Option<&autoxide_kernel::unstable::access::Shares>,
    actor: Actor,
    user_id: Uuid,
) -> Result<(), Error> {
    if super::has_second_factor(transaction, user_id).await? {
        return Ok(());
    }
    end_all_of_user(transaction, tenant, outbox, shares, actor, user_id).await
}

// Rút trong `transaction` chia sẻ những người `users` làm lúc giữ quyền tạm (quyền tạm của họ vừa kết thúc sớm): chúng
// vốn hết cùng hạn quyền tạm, kết thúc sớm thì cũng hết ngay. Gọi MỘT lần cho mọi người transaction kết thúc quyền tạm.
async fn withdraw(
    shares: Option<&autoxide_kernel::unstable::access::Shares>,
    transaction: &autoxide_kernel::db::TenantTx,
    tenant: &TenantContext,
    actor: Actor,
    users: &[Uuid],
) -> Result<(), Error> {
    if let Some(shares) = shares {
        shares.withdraw_temporary(transaction, tenant, actor, users).await?;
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
