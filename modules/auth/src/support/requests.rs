//! Yêu cầu vào của nhân sự nền tảng, khách duyệt từng lần.
//!
//! 1. `request`: dòng `auth_support_requests` (`pending`, hết hạn sau 24 giờ) + job `auth.open_support_approval`
//!    trong một transaction ở database nền tảng.
//! 2. Job mở yêu cầu duyệt của kernel (loại [`APPROVAL_KIND`]) ở database của khách, id = id yêu cầu vào — chạy lại
//!    thấy yêu cầu đã có — cùng event `auth.support_access_requested`; rồi ghi `approval_id` ở dòng nền tảng.
//! 3. Người có `auth.support_access.approve` ở nút gốc của khách duyệt / từ chối bằng API duyệt của kernel.
//! 4. `auth` nghe `kernel.approval_decided`: duyệt → lần cấp `support` (đúng phạm vi, số giờ đã xin; `request_id`
//!    unique nên nhận lại event không cấp lần hai); từ chối → `rejected`. Yêu cầu đã huỷ / hết hạn: bỏ qua.

use std::sync::Arc;

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change, Delivered, EventHandler, Subscription};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, Schedule};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::approvals::{ApprovalDecided, NewApproval};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::policy::Mode;
use super::{READ, SUPPORT, SupportGrantRow, SupportService, WRITE, describe, now, subject};
use crate::events;
use crate::permissions::SUPPORT_ACCESS_APPROVE;

/// Loại yêu cầu duyệt ở kernel.
pub(crate) const APPROVAL_KIND: &str = "auth.support_access";
/// Trần cố định của một yêu cầu vào (giờ), không phải cấu hình.
pub(crate) const MAX_REQUEST_HOURS: u32 = 4;
/// Yêu cầu chờ duyệt chừng này giờ.
const PENDING_HOURS: i64 = 24;

pub(crate) const PENDING: &str = "pending";
pub(crate) const APPROVED: &str = "approved";
pub(crate) const REJECTED: &str = "rejected";
pub(crate) const CANCELLED: &str = "cancelled";
pub(crate) const EXPIRED: &str = "expired";

/// Một yêu cầu vào (`auth_support_requests`, database nền tảng).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_support_requests", scope = tenant)]
pub(crate) struct SupportRequestRow {
    /// Khách nền tảng.
    pub tenant_id: TenantKey,
    pub id: Uuid,
    /// Khách được xin vào.
    pub target_tenant_id: Uuid,
    /// Nhân sự nền tảng xin (chính người gọi).
    pub staff_user_id: Uuid,
    /// Role của khách nền tảng: quyền khi vào.
    pub role_id: Uuid,
    /// `read` hay `write`.
    pub scope: String,
    pub hours: i32,
    pub reason: String,
    pub ticket_reference: Option<String>,
    /// `pending`, `approved`, `rejected`, `cancelled`, `expired`.
    pub status: String,
    pub approval_id: Option<Uuid>,
    /// Người của khách đã duyệt / từ chối.
    pub decided_by: Option<Uuid>,
    pub reject_reason: Option<String>,
    /// Lần cấp sinh ra khi duyệt.
    pub grant_id: Option<Uuid>,
    /// Hết hạn chờ duyệt.
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
    /// Bộ permission của role lúc xin (JSON, `["*"]`: mọi permission): khách duyệt đúng bộ này.
    pub permissions: String,
}

/// Yêu cầu vào mới.
pub(crate) struct NewSupportRequest {
    pub tenant_id: Uuid,
    pub role_id: Uuid,
    pub scope: String,
    pub hours: u32,
    pub reason: String,
    pub ticket_reference: Option<String>,
}

/// Job mở yêu cầu duyệt ở khách được xin vào.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct OpenSupportApproval {
    pub request_id: Uuid,
}

/// Loại job mở yêu cầu duyệt.
pub(crate) const OPEN_APPROVAL: &str = "auth.open_support_approval";

impl Job for OpenSupportApproval {
    const KIND: &'static str = OPEN_APPROVAL;
}

impl SupportService {
    /// Nhân sự nền tảng `principal` xin vào khách: kiểm, ghi dòng `pending` và job mở yêu cầu duyệt.
    pub(crate) async fn request(
        &self,
        principal: &Principal,
        input: NewSupportRequest,
    ) -> Result<SupportRequestRow, Error> {
        let platform = self.platform()?;
        self.require_platform(principal)?;
        let reason = input.reason.trim().to_owned();
        let ticket = input
            .ticket_reference
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
        let mut problems = Vec::new();
        check_reason(&reason, &mut problems);
        check_scope(&input.scope, &mut problems);
        if input.hours == 0 {
            problems.push(FieldError::new("hours", "range", "must be at least 1"));
        }
        if ticket.as_ref().is_some_and(|text| text.chars().count() > 64) {
            problems.push(
                FieldError::new("ticket_reference", "length", "must be at most {max} characters")
                    .with_param("max", 64),
            );
        }
        let approved = check_role(&platform, principal, input.role_id, &mut problems).await?;
        let target_id = TenantId::from_uuid(input.tenant_id);
        if target_id == platform.id() {
            problems.push(FieldError::new(
                "tenant_id",
                "invalid",
                "must be another tenant than the platform",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        if input.hours > MAX_REQUEST_HOURS {
            return Err(Error::new(
                ErrorKind::Validation,
                "auth.support_duration_exceeded",
                "Support access lasts at most {max} hours.",
            )
            .with_param("max", MAX_REQUEST_HOURS));
        }
        let target =
            self.tenants.open_other_tenant(target_id, &crate::cross_tenant::SUPPORT).await?;
        if self.mode(&target).await? == Mode::Disabled {
            return Err(disabled());
        }
        let now = now();
        let row = SupportRequestRow {
            tenant_id: TenantKey::new(platform.id()),
            id: Uuid::now_v7(),
            target_tenant_id: input.tenant_id,
            staff_user_id: principal.user_id(),
            role_id: input.role_id,
            scope: input.scope,
            hours: i32::try_from(input.hours).map_err(Error::internal)?,
            reason,
            ticket_reference: ticket,
            status: PENDING.to_owned(),
            approval_id: None,
            decided_by: None,
            reject_reason: None,
            grant_id: None,
            expires_at: now + Duration::from_hours(PENDING_HOURS),
            created_at: now,
            permissions: serde_json::to_string(&approved).map_err(Error::internal)?,
        };
        let transaction = platform.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        let job = OpenSupportApproval { request_id: row.id };
        let options = EnqueueOptions::default().unique_key(format!("support_request:{}", row.id));
        self.jobs.enqueue(&transaction, &platform, &job, options).await?;
        transaction.commit().await?;
        tracing::info!(request_id = %row.id, tenant_id = %row.target_tenant_id, "support access requested");
        Ok(row)
    }

    /// Job: mở yêu cầu duyệt ở khách (id = id yêu cầu vào) cùng event, rồi ghi `approval_id`. Chạy lại an toàn.
    pub(crate) async fn open_approval(&self, request_id: Uuid) -> Result<(), Error> {
        let platform = self.platform()?;
        let Some(row) = self.request_row(&platform, request_id).await? else { return Ok(()) };
        if row.status != PENDING || row.approval_id.is_some() {
            return Ok(());
        }
        let target = self
            .tenants
            .open_other_tenant(
                TenantId::from_uuid(row.target_tenant_id),
                &crate::cross_tenant::SUPPORT,
            )
            .await?;
        // Khách đã tắt hỗ trợ sau khi yêu cầu qua bước kiểm chế độ (và lần dọn của `close_all_support` đã chạy): huỷ yêu
        // cầu, không mở việc chờ duyệt ở khách (duyệt cũng không cấp được gì).
        if self.mode(&target).await? == Mode::Disabled {
            let write = platform.db().begin_write().await?;
            write
                .update::<SupportRequestRow>()
                .set(SupportRequestRow::STATUS, CANCELLED.to_owned())
                .filter(SupportRequestRow::ID.eq(row.id))
                .filter(SupportRequestRow::STATUS.eq(PENDING.to_owned()))
                // Đã quá hạn: để lượt quét đánh dấu `expired`.
                .filter(SupportRequestRow::EXPIRES_AT.gt(now()))
                .exec()
                .await?;
            write.commit().await?;
            return Ok(());
        }
        let names = self.staff_names([row.staff_user_id]).await?;
        let staff = names.get(&row.staff_user_id).cloned().unwrap_or_default();
        let role = self.role_name(&platform, row.role_id).await?;
        let summary = format!(
            "Platform staff {staff} asks to enter this workspace with role `{role}` ({scope}, {hours} h){ticket}. \
             Permissions: {permissions}. Reason given: {reason}",
            permissions = permission_list(&row.permissions),
            scope = if row.scope == READ { "read only" } else { "read and write" },
            hours = row.hours,
            ticket = row
                .ticket_reference
                .as_deref()
                .map(|ticket| format!(", ticket {ticket}"))
                .unwrap_or_default(),
            reason = row.reason,
        );
        // Người duyệt phải có permission duyệt ở nút gốc của khách (độ sâu `tenant`), không chỉ ở một nhánh.
        let now = now();
        if row.expires_at <= now {
            return Ok(());
        }
        let reach = Principal::with_grants(
            row.staff_user_id,
            [(
                SUPPORT_ACCESS_APPROVE.name().to_owned(),
                Grant::new(root_of(target.id()), Scope::Tenant),
            )],
        )
        .in_tenant(target.id());
        let approval = NewApproval::new(
            APPROVAL_KIND,
            row.id.to_string(),
            summary,
            row.staff_user_id,
            vec![SUPPORT_ACCESS_APPROVE.name().to_owned()],
        )
        .with_id(row.id)
        .reach(&reach);
        // Yêu cầu duyệt hết hạn cùng lúc với yêu cầu vào, không 24 giờ kể từ lúc job chạy.
        let mut approval = approval;
        approval.lifetime = row.expires_at.since(now);
        let transaction = target.db().begin_write().await?;
        let approval_id =
            autoxide_kernel::unstable::approvals::raise(&transaction, &target, approval).await?;
        let event = events::SupportAccessRequested { after: describe_request(&row, &staff) };
        let actor = Actor::user(row.staff_user_id);
        // Chạy lại sau khi đã ghi `approval_id`: không làm gì. Chạy lại giữa hai transaction: yêu cầu duyệt đã có
        // (cùng id), event có thể ghi lần hai — bên nhận chịu được nhận lại.
        self.outbox.record(&transaction, &target, actor, request_subject(row.id), &event).await?;
        transaction.commit().await?;
        let write = platform.db().begin_write().await?;
        write
            .update::<SupportRequestRow>()
            .set(SupportRequestRow::APPROVAL_ID, Some(approval_id))
            .filter(SupportRequestRow::ID.eq(row.id))
            .exec()
            .await?;
        write.commit().await?;
        // Người xin huỷ (hay khách tắt hỗ trợ) đúng lúc job đang chạy: lần rút lúc đó chưa có gì để rút, rút lại.
        if self.request_row(&platform, row.id).await?.is_some_and(|row| row.status != PENDING) {
            let write = target.db().begin_write().await?;
            autoxide_kernel::unstable::approvals::withdraw(&write, &target, row.id).await?;
            write.commit().await?;
        }
        Ok(())
    }

    async fn request_row(
        &self,
        platform: &TenantContext,
        id: Uuid,
    ) -> Result<Option<SupportRequestRow>, Error> {
        platform
            .db()
            .read_latest()
            .find::<SupportRequestRow>()
            .filter(SupportRequestRow::ID.eq(id))
            .one()
            .await
    }

    async fn role_name(&self, platform: &TenantContext, role_id: Uuid) -> Result<String, Error> {
        use crate::role::entity::RoleRow;
        let row =
            platform.db().read().find::<RoleRow>().filter(RoleRow::ID.eq(role_id)).one().await?;
        Ok(row.map(|row| row.name).unwrap_or_default())
    }

    /// Một yêu cầu vào (người có `auth.support.request` ở khách nền tảng).
    pub(crate) async fn request_one(
        &self,
        principal: &Principal,
        id: Uuid,
    ) -> Result<SupportRequestRow, Error> {
        self.require_platform(principal)?;
        let platform = self.platform()?;
        self.request_row(&platform, id).await?.ok_or_else(|| request_not_found(id))
    }

    /// Một trang yêu cầu vào, lọc theo khách và trạng thái; mới nhất trước trừ `order=asc`.
    pub(crate) async fn requests_page(
        &self,
        principal: &Principal,
        target: Option<TenantId>,
        status: Option<String>,
        page: &PageRequest,
    ) -> Result<Page<SupportRequestRow>, Error> {
        self.require_platform(principal)?;
        let platform = self.platform()?;
        let read = platform.db().read();
        let mut select = read.find::<SupportRequestRow>();
        if let Some(target) = target {
            select = select.filter(SupportRequestRow::TARGET_TENANT_ID.eq(target.as_uuid()));
        }
        if let Some(status) = status {
            select = select.filter(SupportRequestRow::STATUS.eq(status));
        }
        select.page_keyed(SupportRequestRow::ID, |row| row.id, page).await
    }

    /// Người xin huỷ yêu cầu còn chờ; yêu cầu duyệt ở khách thôi chờ.
    pub(crate) async fn cancel_request(
        &self,
        principal: &Principal,
        id: Uuid,
    ) -> Result<SupportRequestRow, Error> {
        self.require_platform(principal)?;
        let platform = self.platform()?;
        let transaction = platform.db().begin_write().await?;
        let row = transaction
            .find::<SupportRequestRow>()
            .filter(SupportRequestRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| request_not_found(id))?;
        if row.staff_user_id != principal.user_id() {
            transaction.rollback().await?;
            return Err(request_not_found(id));
        }
        if row.status != PENDING || row.expires_at <= now() {
            transaction.rollback().await?;
            return Err(request_closed(&row));
        }
        transaction
            .update::<SupportRequestRow>()
            .set(SupportRequestRow::STATUS, CANCELLED.to_owned())
            .filter(SupportRequestRow::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await?;
        let target = self
            .tenants
            .open_other_tenant(
                TenantId::from_uuid(row.target_tenant_id),
                &crate::cross_tenant::SUPPORT,
            )
            .await?;
        let write = target.db().begin_write().await?;
        autoxide_kernel::unstable::approvals::withdraw(&write, &target, id).await?;
        write.commit().await?;
        Ok(SupportRequestRow { status: CANCELLED.to_owned(), ..row })
    }

    /// Kết quả duyệt ở khách `tenant`. Người duyệt phải là người của khách, có `auth.support_access.approve` ở nút
    /// gốc theo quyền lúc bấm duyệt (kernel đã kiểm permission và step-up; kiểm lại ở đây vì kernel không biết đây là
    /// chủ quyền của khách);
    /// không đủ, hay khách đã tắt vào hỗ trợ → coi như từ chối.
    pub(crate) async fn decided(
        &self,
        tenant: &TenantContext,
        decision: &ApprovalDecided,
    ) -> Result<(), Error> {
        let Some(id) = decision.reference.as_deref().and_then(|raw| raw.parse::<Uuid>().ok())
        else {
            return Ok(());
        };
        // Yêu cầu duyệt mang đúng id của yêu cầu vào: event của khách khác không trỏ được tới dòng này.
        if decision.approval_id != id {
            return Ok(());
        }
        let platform = self.platform()?;
        let mut approved = decision.status == APPROVED;
        let mut refusal = decision.reason.clone();
        if approved {
            // Quyền của người duyệt LÚC BẤM DUYỆT, kernel giữ lại (đã qua rào của khách cha, điều kiện membership của
            // request đó). Không dựng lại ở đây: ngoài request thì điều kiện IP / giờ coi như thoả và không có rào.
            // Không có bản kernel giữ (hay khác người quyết) → coi như không đủ quyền (phía chặt).
            // Đọc trên kết nối ghi: bản sao đọc có thể chưa kịp có cột vừa ghi lúc bấm duyệt.
            let read = tenant.db().begin_write().await?;
            let kept = autoxide_kernel::unstable::approvals::decider(
                &read,
                tenant,
                APPROVAL_KIND,
                decision.approval_id,
            )
            .await?;
            read.rollback().await?;
            let decider =
                kept.filter(|kept| decision.decided_by.is_some_and(|id| id == kept.user_id()));
            if !decider
                .is_some_and(|decider| decider.require_at_root(&SUPPORT_ACCESS_APPROVE).is_ok())
            {
                approved = false;
                refusal = Some("approver_out_of_scope".to_owned());
            } else if self.mode(tenant).await? == Mode::Disabled {
                approved = false;
                refusal = Some("support_access_disabled".to_owned());
            }
        }
        let transaction = platform.db().begin_write().await?;
        let row = transaction
            .find::<SupportRequestRow>()
            .filter(SupportRequestRow::ID.eq(id))
            .filter(SupportRequestRow::TARGET_TENANT_ID.eq(tenant.id().as_uuid()))
            .filter(SupportRequestRow::STATUS.eq(PENDING.to_owned()))
            .filter(SupportRequestRow::EXPIRES_AT.gt(now()))
            .for_update()
            .one()
            .await?;
        let Some(row) = row else {
            transaction.rollback().await?;
            return Ok(());
        };
        let now = now();
        if !approved {
            transaction
                .update::<SupportRequestRow>()
                .set(SupportRequestRow::STATUS, REJECTED.to_owned())
                .set(SupportRequestRow::DECIDED_BY, decision.decided_by)
                .set(
                    SupportRequestRow::REJECT_REASON,
                    refusal.map(|text| text.chars().take(500).collect()),
                )
                .filter(SupportRequestRow::ID.eq(id))
                .exec()
                .await?;
            transaction.commit().await?;
            return Ok(());
        }
        let grant = SupportGrantRow {
            tenant_id: TenantKey::new(platform.id()),
            id: Uuid::now_v7(),
            target_tenant_id: row.target_tenant_id,
            staff_user_id: row.staff_user_id,
            role_id: row.role_id,
            basis: SUPPORT.to_owned(),
            reason: row.reason.clone(),
            legal_reference: None,
            granted_by: decision.decided_by,
            starts_at: now,
            expires_at: now + Duration::from_hours(i64::from(row.hours)),
            first_used_at: None,
            revoked_at: None,
            revoked_by: None,
            revoked_by_tenant: false,
            created_at: now,
            scope: row.scope.clone(),
            request_id: Some(row.id),
            withhold_notice: false,
            expiry_recorded: false,
            permissions: Some(row.permissions.clone()),
        };
        transaction.insert(grant.clone()).exec().await?;
        transaction
            .update::<SupportRequestRow>()
            .set(SupportRequestRow::STATUS, APPROVED.to_owned())
            .set(SupportRequestRow::DECIDED_BY, decision.decided_by)
            .set(SupportRequestRow::GRANT_ID, Some(grant.id))
            .filter(SupportRequestRow::ID.eq(id))
            .exec()
            .await?;
        let actor = decision.decided_by.map_or_else(Actor::system, Actor::user);
        let event = events::SupportAccessGranted(Change::created(describe(&grant)));
        self.outbox.record(&transaction, &platform, actor, subject(grant.id), &event).await?;
        transaction.commit().await?;
        tracing::info!(grant_id = %grant.id, request_id = %id, "support access approved");
        Ok(())
    }

    /// Đóng mọi đường vào `support` của khách (khách vừa chuyển sang `disabled`): thu hồi lần cấp còn hạn, huỷ yêu cầu
    /// đang chờ.
    pub(crate) async fn close_all_support(
        &self,
        target: &TenantContext,
        principal: &Principal,
    ) -> Result<(), Error> {
        let platform = self.platform()?;
        let now = now();
        let transaction = platform.db().begin_write().await?;
        // Khoá yêu cầu đang chờ TRƯỚC lần cấp (cùng thứ tự với `decided`: khoá yêu cầu rồi mới tạo lần cấp), theo `id`:
        // `decided` đang giữ yêu cầu thì ở đây chờ nó commit, rồi thấy cả lần cấp nó vừa tạo. Huỷ đúng các yêu cầu đọc
        // được, để bước rút việc chờ duyệt sau commit rút đủ chúng. Yêu cầu đã quá hạn để lượt quét đánh dấu (`decided` cũng
        // bỏ qua chúng, việc chờ duyệt của chúng tự hết hạn); lượt quét khoá cùng thứ tự `id` nên hai bên không khoá chéo.
        // Mỗi bên tự lấy `now`: yêu cầu quá hạn đúng trong khe vài mili giây có thể được `decided` cấp mà ở đây không
        // thu hồi — lần cấp đó không dùng được (`Policy::admits` từ chối khi `disabled`, và lần cấp bắt đầu trước lần đổi
        // chế độ thì không dùng được cả khi bật lại).
        let pending: Vec<Uuid> = transaction
            .find::<SupportRequestRow>()
            .filter(SupportRequestRow::TARGET_TENANT_ID.eq(target.id().as_uuid()))
            .filter(SupportRequestRow::STATUS.eq(PENDING.to_owned()))
            .filter(SupportRequestRow::EXPIRES_AT.gt(now))
            .for_update()
            .order_asc(SupportRequestRow::ID)
            .all()
            .await?
            .into_iter()
            .map(|request| request.id)
            .collect();
        if !pending.is_empty() {
            transaction
                .update::<SupportRequestRow>()
                .set(SupportRequestRow::STATUS, CANCELLED.to_owned())
                .filter(SupportRequestRow::ID.is_in(pending.clone()))
                .filter(SupportRequestRow::STATUS.eq(PENDING.to_owned()))
                .exec()
                .await?;
        }
        let live = transaction
            .find::<SupportGrantRow>()
            .filter(SupportGrantRow::TARGET_TENANT_ID.eq(target.id().as_uuid()))
            .filter(SupportGrantRow::BASIS.eq(SUPPORT.to_owned()))
            .filter(SupportGrantRow::REVOKED_AT.is_null())
            .filter(SupportGrantRow::EXPIRES_AT.gt(now))
            .for_update()
            .order_asc(SupportGrantRow::ID)
            .all()
            .await?;
        // Thu hồi đúng các lần cấp đã khoá ở trên (thu hồi từng lần chen giữa phải chờ rồi thấy đã thu hồi, không ghi
        // event lần hai), mỗi lần một event bên dưới.
        if !live.is_empty() {
            transaction
                .update::<SupportGrantRow>()
                .set(SupportGrantRow::REVOKED_AT, Some(now))
                .set(SupportGrantRow::REVOKED_BY, Some(principal.user_id()))
                .set(SupportGrantRow::REVOKED_BY_TENANT, true)
                .filter(SupportGrantRow::TARGET_TENANT_ID.eq(target.id().as_uuid()))
                .filter(
                    SupportGrantRow::ID
                        .is_in(live.iter().map(|grant| grant.id).collect::<Vec<_>>()),
                )
                .filter(SupportGrantRow::REVOKED_AT.is_null())
                .exec()
                .await?;
        }
        // Event thu hồi ghi ở outbox khách nền tảng, cùng transaction với việc thu hồi; `support::relay` chuyển sang
        // khách (như thu hồi từng lần cấp): database khách lỗi sau commit không làm khách mất event.
        for grant in live {
            let after = SupportGrantRow {
                revoked_at: Some(now),
                revoked_by: Some(principal.user_id()),
                revoked_by_tenant: true,
                ..grant.clone()
            };
            let event =
                events::SupportAccessRevoked(Change::updated(describe(&grant), describe(&after)));
            self.outbox
                .record(&transaction, &platform, Actor::from(principal), subject(grant.id), &event)
                .await?;
        }
        transaction.commit().await?;
        // Rút việc chờ duyệt của các yêu cầu vừa huỷ (database khách, không chung transaction với nền tảng). Job mở việc
        // chờ duyệt chạy chen giữa thì tự rút khi thấy yêu cầu đã `cancelled`. Lỗi ở đây trả lỗi cho người gọi; việc chờ
        // duyệt sót lại không cấp được gì (yêu cầu đã `cancelled`: `decided` chỉ cấp cho yêu cầu còn `pending`, kể cả khi
        // khách bật lại hỗ trợ), nhưng vẫn hiện ở khách là "chờ duyệt" — duyệt thì báo xong mà không cấp gì — tới hạn của
        // nó (kernel coi việc chờ duyệt quá `expires_at` là hết hạn).
        if !pending.is_empty() {
            let write = target.db().begin_write().await?;
            for id in &pending {
                autoxide_kernel::unstable::approvals::withdraw(&write, target, *id).await?;
            }
            write.commit().await?;
        }
        Ok(())
    }

    /// Lượt quét: yêu cầu chờ quá hạn → `expired`; lần cấp vừa hết hạn → event `auth.support_access_expired` ở khách
    /// (mốc kết thúc trong nhật ký của khách), một lần mỗi lần cấp.
    pub(crate) async fn sweep(&self) -> Result<(), Error> {
        let platform = self.platform()?;
        let now = now();
        let transaction = platform.db().begin_write().await?;
        // Khoá theo `id` trước khi đổi (cùng thứ tự với `close_all_support`): hai bên chồng nhau ở yêu cầu vừa quá hạn thì
        // một bên chờ bên kia, không khoá chéo.
        let expired: Vec<Uuid> = transaction
            .find::<SupportRequestRow>()
            .filter(SupportRequestRow::STATUS.eq(PENDING.to_owned()))
            .filter(SupportRequestRow::EXPIRES_AT.lte(now))
            .for_update()
            .order_asc(SupportRequestRow::ID)
            .all()
            .await?
            .into_iter()
            .map(|request| request.id)
            .collect();
        if !expired.is_empty() {
            transaction
                .update::<SupportRequestRow>()
                .set(SupportRequestRow::STATUS, EXPIRED.to_owned())
                .filter(SupportRequestRow::ID.is_in(expired))
                .filter(SupportRequestRow::STATUS.eq(PENDING.to_owned()))
                .exec()
                .await?;
        }
        transaction.commit().await?;
        let ended = platform
            .db()
            .read_latest()
            .find::<SupportGrantRow>()
            .filter(SupportGrantRow::EXPIRY_RECORDED.eq(false))
            .filter(SupportGrantRow::EXPIRES_AT.lte(now))
            .filter(SupportGrantRow::REVOKED_AT.is_null())
            .limit(SWEEP_LIMIT)
            .all()
            .await?;
        for grant in ended {
            let claim = platform.db().begin_write().await?;
            let claimed = claim
                .update::<SupportGrantRow>()
                .set(SupportGrantRow::EXPIRY_RECORDED, true)
                .filter(SupportGrantRow::ID.eq(grant.id))
                .filter(SupportGrantRow::EXPIRY_RECORDED.eq(false))
                .exec()
                .await?;
            // Ghi ở khách nền tảng cùng transaction với dấu "đã ghi hết hạn"; `relay` chuyển sang khách.
            if claimed == 1 {
                let event = events::SupportAccessExpired(Change::created(describe(&grant)));
                self.outbox
                    .record(&claim, &platform, Actor::system(), subject(grant.id), &event)
                    .await?;
            }
            claim.commit().await?;
        }
        Ok(())
    }
}

/// Số lần cấp tối đa mỗi lượt quét; còn thì lượt sau.
const SWEEP_LIMIT: u64 = 500;

/// Role `role_id` của khách nền tảng có và nằm trong quyền của `principal` (người xin / người cấp): không trao quyền
/// mình không có — nhân sự cấp thấp không xin hay cấp vào khách bằng role `admin`. Trả bộ permission của role (`*`:
/// mọi permission) để chốt vào lần cấp.
pub(super) async fn check_role(
    platform: &TenantContext,
    principal: &Principal,
    role_id: Uuid,
    problems: &mut Vec<FieldError>,
) -> Result<Vec<String>, Error> {
    let granted = crate::role::role_grants(platform, &[role_id]).await?;
    let Some((all, rules)) = granted.get(&role_id) else {
        problems.push(FieldError::new("role_id", "not_found", "no such role in this tenant"));
        return Ok(Vec::new());
    };
    let (covered, names) = if *all {
        (principal.has_all_permissions(), vec![ALL_PERMISSIONS.to_owned()])
    } else {
        // So cả độ sâu (ở gốc khách nền tảng), không chỉ tên: lần cấp trao role ở gốc khách đích.
        let root = autoxide_kernel::tenancy::root_of(platform.id());
        let covered = rules
            .grants
            .iter()
            .all(|(name, scope)| crate::role::covers_at_root(principal, root, name, *scope));
        (covered, rules.grants.iter().map(|(name, _)| name.clone()).collect())
    };
    if !covered {
        problems.push(FieldError::new(
            "role_id",
            "exceeds_own",
            "is a role with permissions you do not have yourself",
        ));
    }
    Ok(names)
}

/// Bộ permission chốt của lần cấp: role toàn quyền.
pub(crate) const ALL_PERMISSIONS: &str = "*";

pub(super) fn check_reason(reason: &str, problems: &mut Vec<FieldError>) {
    if !(10..=500).contains(&reason.chars().count()) {
        problems.push(
            FieldError::new("reason", "length", "must be {min} to {max} characters")
                .with_param("min", 10)
                .with_param("max", 500),
        );
    }
}

pub(super) fn check_scope(scope: &str, problems: &mut Vec<FieldError>) {
    if scope != READ && scope != WRITE {
        problems.push(FieldError::new("scope", "invalid", "must be `read` or `write`"));
    }
}

pub(super) fn disabled() -> Error {
    Error::forbidden(
        "auth.support_access_disabled",
        "This tenant turned support access off; only a request of a competent authority can be \
         granted.",
    )
}

/// Danh sách permission cho tóm tắt gửi khách.
fn permission_list(stored: &str) -> String {
    let names: Vec<String> = serde_json::from_str(stored).unwrap_or_default();
    if names.iter().any(|name| name == ALL_PERMISSIONS) {
        "every permission".to_owned()
    } else if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

fn request_subject(id: Uuid) -> Option<String> {
    Some(format!("auth.support_request:{id}"))
}

fn describe_request(row: &SupportRequestRow, staff_name: &str) -> events::SupportRequestSnapshot {
    events::SupportRequestSnapshot {
        request_id: row.id,
        staff_user_id: row.staff_user_id,
        staff_name: staff_name.to_owned(),
        role_id: row.role_id,
        scope: row.scope.clone(),
        hours: row.hours,
        reason: row.reason.clone(),
        ticket_reference: row.ticket_reference.clone(),
        expires_at: row.expires_at,
    }
}

pub(crate) fn request_not_found(id: Uuid) -> Error {
    Error::not_found("auth.support_request_not_found", "There is no support access request `{id}`.")
        .with_param("id", id)
}

fn request_closed(row: &SupportRequestRow) -> Error {
    let status = if row.status == PENDING { EXPIRED } else { row.status.as_str() };
    Error::conflict(
        "auth.support_request_closed",
        "The support access request is `{status}`; only a pending request can be cancelled.",
    )
    .with_param("status", status.to_owned())
}

/// Job `auth.open_support_approval`.
pub(crate) struct ApprovalOpener(pub Arc<SupportService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ApprovalOpener {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let job: OpenSupportApproval =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.open_approval(job.request_id).await
    }
}

/// Nghe `kernel.approval_decided` loại [`APPROVAL_KIND`].
pub(crate) struct SupportDecisions(pub Arc<SupportService>);

#[autoxide_kernel::async_trait]
impl EventHandler for SupportDecisions {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Ok(decision) = serde_json::from_value::<ApprovalDecided>(event.payload.clone()) else {
            return Ok(());
        };
        if decision.kind.as_deref() != Some(APPROVAL_KIND) {
            return Ok(());
        }
        self.0.decided(&event.tenant, &decision).await
    }
}

pub(crate) fn subscriptions(support: Arc<SupportService>) -> Vec<Subscription> {
    vec![Subscription::new("kernel.approval_decided", Arc::new(SupportDecisions(support)))]
}

/// Loại job (cũng là tên lịch) của lượt quét.
pub(crate) const SWEEP: &str = "auth.support_access_sweep";

/// Chạy 5 phút một lần.
pub(crate) fn sweep_schedule() -> Schedule {
    Schedule::new(SWEEP, SWEEP, std::time::Duration::from_secs(300))
}

/// Job `auth.support_access_sweep`.
pub(crate) struct SupportSweep(pub Arc<SupportService>);

#[autoxide_kernel::async_trait]
impl JobHandler for SupportSweep {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        self.0.sweep().await
    }
}
