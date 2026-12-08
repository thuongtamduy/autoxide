//! Hạn trả lời (SLA) của phiếu (bước 53 mục 3): tính theo giờ làm việc và ngày nghỉ của nút, dừng
//! khi chờ người mua; job đánh dấu quá hạn và tự đóng phiếu đã xử lý; nguồn việc cho hộp việc.
//!
//! - `first_response_due_at`: lúc tạo + phút phản hồi đầu theo ưu tiên (phút làm việc).
//! - `resolve_due_at`: lúc tạo + phút giải quyết theo ưu tiên + phút làm việc đã chờ người mua
//!   (`sla_paused_minutes`). Đổi ưu tiên thì tính lại từ lúc tạo.
//! - Chờ người mua (`pending_customer`): `sla_paused_at` = lúc bắt đầu chờ; người mua viết lại thì
//!   cộng phút làm việc đã chờ vào `sla_paused_minutes` và dời hạn giải quyết.

use autoxide_kernel::time::{Duration, Timestamp};
use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_kernel::unstable::work::{Severity, WorkItem, WorkSource};
use uuid::Uuid;

use crate::events;
use crate::permissions::TICKETS_READ;
use crate::policy::Policy;
use crate::service::{SupportService, Ticket, now};
use crate::status::{Priority, Resolution, Status};
use crate::tickets::{apply_status, snapshot};
use autoxide_kernel::event::Change;

pub(crate) const SLA_CHECK: &str = "support.sla_check";
pub(crate) const AUTO_CLOSE: &str = "support.auto_close";
/// Số phiếu xét mỗi vòng của job.
const BATCH: u64 = 500;
/// Trạng thái còn mở (đồng hồ có thể chạy).
const ACTIVE: [&str; 3] = ["open", "pending_agent", "pending_customer"];

fn active() -> impl Iterator<Item = String> {
    ACTIVE.into_iter().map(str::to_owned)
}

/// Hạn của một phiếu theo chính sách: (phản hồi đầu, giải quyết). `None` khi lịch không có giờ làm.
pub(crate) fn due_dates(
    policy: &Policy,
    created_at: Timestamp,
    priority: Priority,
    paused_minutes: i64,
) -> (Option<Timestamp>, Option<Timestamp>) {
    let Some(calendar) = policy.calendar() else {
        return (None, None);
    };
    let first =
        policy.first_response(priority).and_then(|minutes| calendar.add(created_at, minutes));
    let resolve = policy
        .resolve(priority)
        .and_then(|minutes| calendar.add(created_at, minutes + paused_minutes));
    (first, resolve)
}

/// Đặt trạng thái `to` và giữ đồng hồ đúng: chờ người mua thì dừng; hết chờ thì cộng thời gian
/// đã chờ và dời hạn giải quyết.
pub(crate) fn transition(
    row: &mut Ticket,
    before: &Ticket,
    to: Status,
    resolution: Option<Resolution>,
    policy: &Policy,
    at: Timestamp,
) {
    apply_status(row, before, to, resolution, at);
    let resumes = before.sla_paused_at.is_some() && !matches!(to, Status::PendingCustomer);
    if let (true, Some(paused_at), Some(calendar)) =
        (resumes, before.sla_paused_at, policy.calendar())
    {
        let paused = before.sla_paused_minutes + calendar.between(paused_at, at);
        row.sla_paused_minutes = paused;
        row.sla_paused_at = None;
        let priority = Priority::parse(&before.priority).unwrap_or(Priority::Normal);
        let (_, resolve) = due_dates(policy, before.created_at, priority, paused);
        row.resolve_due_at = resolve;
    }
}

impl SupportService {
    /// Đánh dấu quá hạn mọi phiếu của khách `tenant` đã trễ hạn (một lần cho mỗi phiếu), phát
    /// `support.ticket_breached`. Trả số phiếu vừa đánh dấu.
    pub(crate) async fn mark_breached(
        &self,
        tenant: &TenantContext,
        at: Timestamp,
    ) -> Result<u64, Error> {
        let late = Cond::any()
            .with(
                Ticket::FIRST_RESPONDED_AT
                    .is_null()
                    .with(Ticket::FIRST_RESPONSE_DUE_AT.lt(Some(at))),
            )
            .with(Ticket::SLA_PAUSED_AT.is_null().with(Ticket::RESOLVE_DUE_AT.lt(Some(at))));
        // Dòng đọc ra dẫn tới lần ghi và thành ảnh "trước" của event: đọc bản vừa commit, không bản sao có thể trễ.
        let rows = tenant
            .db()
            .read_latest()
            .find::<Ticket>()
            .filter(Ticket::STATUS.is_in(active()))
            .filter(Ticket::BREACHED.eq(false))
            .filter(late)
            .limit(BATCH)
            .all()
            .await?;
        let mut marked = 0;
        for before in rows {
            let transaction = tenant.db().begin_write().await?;
            if !claim_breach(&transaction, &before).await? {
                transaction.rollback().await?;
                continue;
            }
            let mut after = before.clone();
            after.breached = true;
            let event =
                events::TicketBreached(Change::updated(snapshot(&before), snapshot(&after)));
            let subject = events::ticket_subject(before.id);
            self.parts
                .outbox
                .record(&transaction, tenant, Actor::system(), subject, &event)
                .await?;
            transaction.commit().await?;
            marked += 1;
        }
        Ok(marked)
    }

    /// Đóng phiếu `solved` không ai viết thêm sau `auto_close_days` ngày của chính sách nút.
    pub(crate) async fn auto_close(
        &self,
        tenant: &TenantContext,
        at: Timestamp,
    ) -> Result<u64, Error> {
        let mut policies: HashMap<Uuid, Policy> = HashMap::new();
        let mut closed = 0;
        // Đi hết các phiếu ứng viên theo lô (con trỏ theo `id`): chỉ lấy một lô thì phiếu chưa tới hạn (đơn vị đặt
        // hạn dài) chiếm chỗ mãi, phiếu đã tới hạn phía sau không bao giờ được đóng.
        let mut after: Option<Uuid> = None;
        // Ứng viên dẫn tới lần ghi: đọc bản vừa commit (`close_solved` còn xét lại trên dòng khoá).
        let read = tenant.db().read_latest();
        loop {
            let mut query = read
                .find::<Ticket>()
                .filter(Ticket::STATUS.eq(Status::Solved.as_str().to_owned()))
                .filter(Ticket::SOLVED_AT.lt(Some(at - Duration::from_hours(24))));
            if let Some(last) = after {
                query = query.filter(Ticket::ID.gt(last));
            }
            let rows = query.order_asc(Ticket::ID).limit(BATCH).all().await?;
            let full = rows.len() as u64 == BATCH;
            after = rows.last().map(|row| row.id);
            for before in rows {
                let policy = match policies.get(&before.org_id) {
                    Some(policy) => policy.clone(),
                    None => {
                        let policy = self.policy(tenant, before.org_id).await?.policy;
                        policies.insert(before.org_id, policy.clone());
                        policy
                    }
                };
                // Lọc sơ trên ảnh chụp (khỏi mở transaction cho phiếu chưa tới hạn); `close_solved` xét lại trên dòng khoá.
                if !due_to_close(&before, &policy, at) {
                    continue;
                }
                if self.close_solved(tenant, &before, &policy, at).await? {
                    closed += 1;
                }
            }
            if !full {
                return Ok(closed);
            }
        }
    }

    /// Đóng phiếu `seen` (đọc ngoài transaction, ở lô của [`auto_close`](Self::auto_close)) nếu nó vẫn `solved` và đã
    /// quá hạn tự đóng. Khoá dòng rồi xét lại trên dòng đã khoá và ghi TỪ dòng đó: ảnh chụp `seen` có thể đã cũ —
    /// dữ liệu người dùng vừa bị xoá, điểm đánh giá vừa chấm, nhóm vừa bị gỡ (các đường ghi đó không đổi `updated_at`)
    /// — ghi lại cả dòng từ nó sẽ đè mất các thay đổi ấy. Trả `true` khi đã đóng.
    pub(crate) async fn close_solved(
        &self,
        tenant: &TenantContext,
        seen: &Ticket,
        policy: &Policy,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = crate::service::lock_ticket(&transaction, seen.id).await?;
        // Người mua vừa viết thêm (trạng thái / `updated_at` đã đổi) hay chưa tới hạn: để lượt sau.
        if before.updated_at != seen.updated_at || !due_to_close(&before, policy, at) {
            transaction.rollback().await?;
            return Ok(false);
        }
        let mut after = before.clone();
        transition(&mut after, &before, Status::Closed, None, policy, at);
        after.updated_at = at;
        let after = crate::service::save_ticket(&transaction, after).await?;
        self.system_line(&transaction, tenant, before.id, "status:closed", at).await?;
        self.record_changes(&transaction, tenant, Actor::system(), &before, &after, false).await?;
        transaction.commit().await?;
        Ok(true)
    }
}

/// Đánh dấu quá hạn phiếu `before` (ảnh đọc trước đó) nếu nó vẫn chưa bị đánh dấu VÀ vẫn ở trạng thái đã đọc: phiếu
/// vừa được giải quyết / đóng giữa lúc đọc và lúc ghi thì không còn "quá hạn". `true` khi đã đánh dấu.
pub(crate) async fn claim_breach(transaction: &TenantTx, before: &Ticket) -> Result<bool, Error> {
    let updated = transaction
        .update::<Ticket>()
        .set(Ticket::BREACHED, true)
        .filter(Ticket::ID.eq(before.id))
        .filter(Ticket::BREACHED.eq(false))
        .filter(Ticket::STATUS.eq(before.status.clone()))
        .exec()
        .await?;
    Ok(updated == 1)
}

/// Phiếu `solved` đã quá `auto_close_days` ngày của chính sách lúc `at`.
fn due_to_close(ticket: &Ticket, policy: &Policy, at: Timestamp) -> bool {
    let due = ticket
        .solved_at
        .map(|solved| solved + Duration::from_hours(24 * (i64::from(policy.auto_close_days))));
    ticket.status == Status::Solved.as_str() && due.is_some_and(|due| due <= at)
}

/// Job của một database: chạy `work` cho từng khách có phiếu còn mở trên database đó.
pub(crate) struct Sweep {
    pub service: Arc<SupportService>,
    /// Cửa sang khách khác (lý do ở `cross_tenant`): mở khách có phiếu cần xét.
    pub tenants: TenantDirectory,
    pub kind: &'static str,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Sweep {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        if self.kind == AUTO_CLOSE {
            // Nonce của token form (phiếu của khách vãng lai) không gắn một khách: dọn phần hết hạn trên handle quét
            // mọi khách, mỗi giờ một lần cùng lịch tự đóng — không thì bảng lớn mãi.
            let sweep =
                job.sweep_all_tenants(&crate::cross_tenant::FORM_NONCES)?.begin_write().await?;
            self.service.parts.guard.purge_nonces(&sweep, "support").await?;
            sweep.commit().await?;
        }
        let (statuses, reason): (Vec<String>, _) = if self.kind == AUTO_CLOSE {
            (vec![Status::Solved.as_str().to_owned()], &crate::cross_tenant::AUTO_CLOSE)
        } else {
            (active().collect(), &crate::cross_tenant::SLA_CHECK)
        };
        // tenant-scope: lịch chạy một lần cho cả database, tìm khách còn phiếu cần xét; mỗi khách sau đó xử lý qua
        // `TenantContext` của đúng khách. Danh sách khách dẫn tới lần ghi: đọc bản vừa commit.
        let sweep = job.sweep_all_tenants(reason)?;
        let tenants: Vec<(TenantKey,)> = sweep
            .read_latest()
            .find::<Ticket>()
            .filter(Ticket::STATUS.is_in(statuses))
            .select((Ticket::TENANT_ID,))
            .group_by(Ticket::TENANT_ID)
            .all()
            .await?;
        let at = now();
        for (id,) in tenants {
            let id = id.as_uuid();
            let tenant = match self.tenants.open_other_tenant(TenantId::from_uuid(id), reason).await
            {
                Ok(tenant) => tenant,
                Err(error) => {
                    tracing::warn!(tenant_id = %id, code = error.code(), "support sweep skipped a tenant");
                    continue;
                }
            };
            let done = if self.kind == AUTO_CLOSE {
                self.service.auto_close(&tenant, at).await?
            } else {
                self.service.mark_breached(&tenant, at).await?
            };
            if done > 0 {
                tracing::info!(tenant_id = %id, job = self.kind, tickets = done, "support sweep");
            }
        }
        Ok(())
    }
}

/// `support.tickets`: phiếu đang chờ nhân viên (mới hay người mua vừa viết) trong phạm vi người
/// gọi, hạn gần nhất trước — nguồn việc của hộp việc (bước 51).
pub(crate) struct Waiting;

impl Waiting {
    fn condition(principal: &Principal) -> Result<Cond<Ticket>, Error> {
        let scope =
            principal.scope(&TICKETS_READ, Ticket::ORG_ID, Some(Ticket::ASSIGNEE_USER_ID))?;
        Ok(scope.with(
            Ticket::STATUS.is_in([
                Status::Open.as_str().to_owned(),
                Status::PendingAgent.as_str().to_owned(),
            ]),
        ))
    }
}

#[autoxide_kernel::async_trait]
impl WorkSource for Waiting {
    fn id(&self) -> &'static str {
        "support.tickets"
    }

    fn permission(&self) -> Permission {
        TICKETS_READ.permission()
    }

    async fn count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
    ) -> Result<u64, Error> {
        let count =
            tenant.db().read().find::<Ticket>().filter(Self::condition(principal)?).count().await?;
        Ok(u64::try_from(count).unwrap_or_default())
    }

    async fn items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        _: OrgTarget,
        limit: u16,
    ) -> Result<Vec<WorkItem>, Error> {
        // Cũ nhất trước: người mua chờ lâu nhất.
        let page = PageRequest::first(u32::from(limit), Order::Asc);
        let rows = tenant
            .db()
            .read()
            .find::<Ticket>()
            .filter(Self::condition(principal)?)
            .page(Ticket::ID, &page)
            .await?
            .data;
        Ok(rows
            .into_iter()
            .map(|row| {
                let severity = if row.breached { Severity::Blocking } else { Severity::Attention };
                WorkItem::new(
                    row.id.to_string(),
                    severity,
                    "Answer support ticket {number}",
                    "support.tickets",
                )
                .param("number", row.number)
                .due_at(
                    row.first_responded_at
                        .map_or(row.first_response_due_at, |_| row.resolve_due_at),
                )
            })
            .collect())
    }
}
