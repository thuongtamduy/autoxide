//! Tạo phiếu (mọi đường: người mua, khách vãng lai, nhân viên ghi hộ, module khác qua
//! `SupportIntake`), danh sách và một phiếu cho nhân viên, đổi trạng thái / ưu tiên / loại / người
//! được giao.

use autoxide_kernel::db::{Cond, Executor, Queries as _, TenantKey, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::secret::{random_token, sha256};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::numbering;
use serde_json::json;
use uuid::Uuid;

use crate::entity::{link, message, ticket};
use crate::events;
use crate::permissions::{TICKETS_READ, TICKETS_REPLY};
use crate::service::{
    MODULE, SupportService, Ticket, Viewer, finish, hidden, not_found, now, org_exists,
    required_text, target,
};
use crate::status::{self, AuthorKind, Channel, MessageKind, Priority, Resolution, Status};
use autoxide_kernel::event::Change;

/// Loại phiếu mặc định khi nút chưa khai loại riêng (bước 53 — agent tự quyết).
pub(crate) const DEFAULT_CATEGORIES: [&str; 5] =
    ["order", "product", "payment", "account", "other"];
/// Độ dài tối đa của tiêu đề và tên người hỏi.
pub(crate) const SUBJECT_MAX: usize = 200;
pub(crate) const NAME_MAX: usize = 200;
/// Số liên kết tối đa của một phiếu.
pub(crate) const LINKS_MAX: usize = 20;

/// Người hỏi của phiếu đang tạo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Who {
    User(Uuid),
    Email(String),
    Phone(String),
}

/// Một phiếu cần tạo (đã chuẩn hoá liên lạc; còn phải kiểm độ dài, loại…).
#[derive(Debug, Clone)]
pub(crate) struct Opening {
    pub org_id: Option<Uuid>,
    pub requester: Who,
    pub requester_name: String,
    /// Liên lạc đã được chứng minh (tài khoản, OTP của module khác).
    pub verified: bool,
    pub category: String,
    pub subject: String,
    pub body: String,
    pub priority: Option<Priority>,
    pub channel: Channel,
    pub media_ids: Vec<Uuid>,
    pub links: Vec<String>,
    pub reference: Option<String>,
    pub follow_up_of: Option<Uuid>,
    pub locale: Option<String>,
    /// Người được giao ngay lúc tạo (nhân viên chỉ có độ sâu `own` mở phiếu thay người mua); `None`: theo quy tắc.
    pub assignee: Option<Uuid>,
}

/// Phiếu vừa tạo, kèm token xem phiếu (chỉ khách vãng lai, chỉ lần tạo đầu).
#[derive(Debug, Clone)]
pub(crate) struct Opened {
    pub ticket: Ticket,
    pub access_token: Option<String>,
    /// `false` khi `reference` trùng và đây là phiếu cũ.
    pub created: bool,
}

/// Bộ lọc danh sách của nhân viên.
#[derive(Debug, Clone, Default)]
pub(crate) struct TicketFilter {
    pub status: Option<Status>,
    /// `Some(None)`: chưa giao ai; `Some(Some(id))`: giao `id`.
    pub assignee: Option<Option<Uuid>>,
    pub team_id: Option<Uuid>,
    pub org_id: Option<Uuid>,
    pub category: Option<String>,
    pub priority: Option<Priority>,
    pub breached: Option<bool>,
    pub link: Option<String>,
    pub q: Option<String>,
}

/// Thay đổi của nhân viên; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct TicketChanges {
    pub status: Option<Status>,
    pub resolution: Option<Resolution>,
    pub priority: Option<Priority>,
    pub category: Option<String>,
    /// `Some(None)`: bỏ giao.
    pub assignee_user_id: Option<Option<Uuid>>,
    /// `Some(None)`: bỏ nhóm.
    pub team_id: Option<Option<Uuid>>,
}

impl SupportService {
    /// Tạo phiếu và tin nhắn đầu tiên trong MỘT transaction, cùng event. `reference` trùng thì trả
    /// phiếu cũ (`created = false`). `actor`: ai tạo (người mua, nhân viên, hệ thống).
    pub(crate) async fn open_ticket(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        uploader: Option<Uuid>,
        opening: Opening,
        checked: Option<&autoxide_kernel::unstable::antispam::Checked>,
    ) -> Result<Opened, Error> {
        if let Some(reference) = &opening.reference
            && let Some(existing) = self.by_reference(tenant, reference).await?
        {
            return Ok(Opened { ticket: existing, access_token: None, created: false });
        }
        let mut problems = Vec::new();
        let subject = required_text("subject", &opening.subject, SUBJECT_MAX, &mut problems);
        let body = self.check_body("body", &opening.body, &mut problems);
        let name = opening.requester_name.trim().chars().take(NAME_MAX).collect::<String>();
        let category = opening.category.trim().to_owned();
        let org_uuid = opening.org_id.unwrap_or_else(|| root_of(tenant.id()).as_uuid());
        let policy = self.policy(tenant, org_uuid).await?.policy;
        if !policy.categories.contains(&category) {
            problems.push(category_unknown());
        }
        if opening.links.len() > LINKS_MAX {
            problems.push(
                FieldError::new("links", "too_many", "at most {max} links")
                    .with_param("max", LINKS_MAX),
            );
        }
        let org =
            OrgId::from_uuid(opening.org_id.unwrap_or_else(|| root_of(tenant.id()).as_uuid()));
        if !org_exists(tenant, org).await? {
            problems.push(FieldError::new("org_id", "unknown", "is not a unit of this shop"));
        }
        finish(problems)?;
        self.check_attachments(tenant, uploader, &opening.media_ids).await?;
        if let Some(previous) = opening.follow_up_of {
            self.check_follow_up(tenant, &opening.requester, previous).await?;
        }

        let guest = !matches!(opening.requester, Who::User(_));
        let token = if guest { Some(random_token(32)?) } else { None };
        let at = now();
        let (user, email, phone) = match &opening.requester {
            Who::User(id) => (Some(*id), None, None),
            Who::Email(email) => (None, Some(email.clone()), None),
            Who::Phone(phone) => (None, None, Some(phone.clone())),
        };
        let priority = opening.priority.unwrap_or(Priority::Normal);
        let (first_due, resolve_due) = crate::sla::due_dates(&policy, at, priority, 0);
        let id = Uuid::now_v7();
        let transaction = tenant.db().begin_write().await?;
        // Số phiếu cấp ở cuối, ngay trước khi ghi (giữ khoá dãy số ngắn nhất).
        let number = format!("{:06}", numbering::next(&transaction, tenant.id(), NUMBERING).await?);
        let row = Ticket {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org.as_uuid(),
            number: number.clone(),
            requester_user_id: user,
            requester_email: email,
            requester_phone: phone,
            requester_name: name,
            locale: opening.locale,
            verified_at: opening.verified.then_some(at),
            token_hash: token.as_deref().map(sha256),
            otp_hash: None,
            otp_expires_at: None,
            otp_attempts: 0,
            category,
            priority: priority.as_str().to_owned(),
            status: Status::Open.as_str().to_owned(),
            resolution: None,
            subject: subject.clone(),
            channel: opening.channel.as_str().to_owned(),
            assignee_user_id: opening.assignee,
            team_id: None,
            first_response_due_at: first_due,
            resolve_due_at: resolve_due,
            first_responded_at: None,
            sla_paused_at: None,
            sla_paused_minutes: 0,
            solved_at: None,
            closed_at: None,
            breached: false,
            case_id: None,
            dispute_id: None,
            follow_up_of: opening.follow_up_of,
            escalated_to_platform: false,
            satisfaction: None,
            satisfaction_note: None,
            auto_reply_paused: false,
            auto_replies_in_row: 0,
            last_message_at: at,
            reference: opening.reference.clone(),
            search_key: search_key(&number, &subject),
            created_at: at,
            updated_at: at,
        };
        let inserted = row.clone();
        match transaction.insert(row).exec().await {
            Ok(_) => {}
            Err(error) if is_unique_violation(&error) && opening.reference.is_some() => {
                // Hai lời gọi cùng `reference` chạy cùng lúc: bên thua trả phiếu của bên thắng.
                transaction.rollback().await?;
                let reference = opening.reference.as_deref().unwrap_or_default();
                let existing =
                    self.by_reference(tenant, reference).await?.ok_or_else(|| not_found(id))?;
                return Ok(Opened { ticket: existing, access_token: None, created: false });
            }
            Err(error) => return Err(error),
        }
        if let Some(checked) = checked {
            // Pha hai của chống spam: token form đã dùng → trả phiếu của lần gửi đầu.
            let claim = checked.claim(&transaction, tenant, MODULE, Some(&id.to_string())).await?;
            if !matches!(claim, autoxide_kernel::unstable::antispam::Claim::New) {
                transaction.rollback().await?;
                let existing = self.replayed(tenant, claim).await?.ok_or_else(|| not_found(id))?;
                return Ok(Opened { ticket: existing, access_token: None, created: false });
            }
        }
        let author = match opening.channel {
            Channel::Staff => None,
            _ => user,
        };
        let first = message::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            ticket_id: id,
            kind: MessageKind::Public.as_str().to_owned(),
            author_kind: AuthorKind::Customer.as_str().to_owned(),
            author_user_id: author,
            body,
            media_ids: json!(opening.media_ids).to_string(),
            mentions: "[]".to_owned(),
            hidden_at: None,
            hidden_by: None,
            hidden_reason: None,
            ai_assisted: false,
            auto_reply: false,
            created_at: at,
        };
        transaction.insert(first.clone()).exec().await?;
        for target in dedupe(opening.links) {
            let link = link::Model {
                tenant_id: TenantKey::new(tenant.id()),
                ticket_id: id,
                target,
                created_at: at,
            };
            transaction.insert(link).exec().await?;
        }
        if policy.auto_reply && opening.channel != Channel::Staff {
            self.enqueue_auto_reply(&transaction, tenant, id, first.id).await?;
        }
        let outbox = &self.parts.outbox;
        let subject = events::ticket_subject(id);
        let created = events::TicketCreated(Change::created(snapshot(&inserted)));
        outbox.record(&transaction, tenant, actor, subject.clone(), &created).await?;
        let added =
            events::MessageAdded(Change::created(message_snapshot(&first, inserted.org_id)));
        outbox.record(&transaction, tenant, actor, subject, &added).await?;
        transaction.commit().await?;
        tracing::info!(ticket_id = %id, channel = opening.channel.as_str(), "support ticket opened");
        // Tự phân công theo quy tắc của nút (ngoài transaction tạo: hỏi quyền người nhận). Lỗi chỉ
        // ghi log — phiếu đã có, nhân viên giao tay được.
        let ticket = match self.auto_assign(tenant, &inserted).await {
            Ok(()) => tenant
                .db()
                .read()
                .find::<Ticket>()
                .filter(Ticket::ID.eq(id))
                .one()
                .await?
                .unwrap_or(inserted),
            Err(error) => {
                tracing::warn!(ticket_id = %id, code = error.code(), "support ticket not routed");
                inserted
            }
        };
        Ok(Opened { ticket, access_token: token, created: true })
    }

    /// Nhân viên mở phiếu thay người mua (ghi hộ cuộc gọi): cần `support.tickets.reply` ở nút của
    /// phiếu; nút đang khoá thì `org_frozen`.
    pub(crate) async fn open_by_staff(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        opening: Opening,
    ) -> Result<Opened, Error> {
        use autoxide_kernel::access::OrgTarget;
        let org =
            OrgId::from_uuid(opening.org_id.unwrap_or_else(|| root_of(tenant.id()).as_uuid()));
        let read = tenant.db().read();
        let mut opening = opening;
        // Phiếu thuộc người được giao: phiếu chưa giao cần độ sâu `unit` trở lên. Người chỉ có độ sâu `own` vẫn mở
        // được, nhưng phiếu giao cho chính họ — không thì họ không đọc / trả lời lại được phiếu mình vừa mở.
        match principal
            .require_write_at_unlocked(&read, &TICKETS_REPLY, OrgTarget::owned(org, None))
            .await
        {
            Ok(()) => {}
            Err(error) if error.code() == "org_out_of_scope" => {
                let me = principal.user_id();
                let mine = OrgTarget::owned(org, Some(me));
                principal.require_write_at_unlocked(&read, &TICKETS_REPLY, mine).await?;
                opening.assignee = Some(me);
            }
            Err(error) => return Err(error),
        }
        self.open_ticket(tenant, Actor::from(principal), None, opening, None).await
    }

    async fn by_reference(
        &self,
        tenant: &TenantContext,
        reference: &str,
    ) -> Result<Option<Ticket>, Error> {
        tenant
            .db()
            .read()
            .find::<Ticket>()
            .filter(Ticket::REFERENCE.eq(Some(reference.to_owned())))
            .one()
            .await
    }

    /// Phiếu `follow_up_of` phải là phiếu của cùng người hỏi.
    async fn check_follow_up(
        &self,
        tenant: &TenantContext,
        requester: &Who,
        previous: Uuid,
    ) -> Result<(), Error> {
        let row = tenant.db().read().find::<Ticket>().filter(Ticket::ID.eq(previous)).one().await?;
        let same = row.is_some_and(|row| match requester {
            Who::User(id) => row.requester_user_id == Some(*id),
            Who::Email(email) => row.requester_email.as_deref() == Some(email),
            Who::Phone(phone) => row.requester_phone.as_deref() == Some(phone),
        });
        if same {
            Ok(())
        } else {
            Err(Error::validation(vec![FieldError::new(
                "follow_up_of",
                "unknown",
                "is not one of your tickets",
            )]))
        }
    }

    /// Kiểm nội dung tin: bỏ khoảng trắng hai đầu, 1 tới `AUTOXIDE_SUPPORT_MAX_BODY_CHARS` ký tự.
    pub(crate) fn check_body(
        &self,
        field: &'static str,
        body: &str,
        problems: &mut Vec<FieldError>,
    ) -> String {
        required_text(field, body, self.config.max_body_chars, problems)
    }

    /// Loại phiếu có trong danh sách của chính sách đang hiệu lực ở nút `org`.
    pub(crate) async fn category_known(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        category: &str,
    ) -> Result<bool, Error> {
        Ok(self.policy(tenant, org).await?.policy.categories.iter().any(|known| known == category))
    }

    /// Một trang phiếu trong phạm vi `support.tickets.read` của nhân viên, mới trước (mặc định).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        filter: &TicketFilter,
        page: &PageRequest,
    ) -> Result<Page<Ticket>, Error> {
        let read = tenant.db().read();
        let mut condition =
            principal.scope(&TICKETS_READ, Ticket::ORG_ID, Some(Ticket::ASSIGNEE_USER_ID))?;
        if let Some(status) = filter.status {
            condition = condition.with(Ticket::STATUS.eq(status.as_str().to_owned()));
        }
        match filter.assignee {
            Some(None) => condition = condition.with(Ticket::ASSIGNEE_USER_ID.is_null()),
            Some(Some(id)) => condition = condition.with(Ticket::ASSIGNEE_USER_ID.eq(Some(id))),
            None => {}
        }
        if let Some(team) = filter.team_id {
            condition = condition.with(Ticket::TEAM_ID.eq(Some(team)));
        }
        if let Some(org) = filter.org_id {
            condition = condition.with(Ticket::ORG_ID.eq(org));
        }
        if let Some(category) = &filter.category {
            condition = condition.with(Ticket::CATEGORY.eq(category.clone()));
        }
        if let Some(priority) = filter.priority {
            condition = condition.with(Ticket::PRIORITY.eq(priority.as_str().to_owned()));
        }
        if let Some(breached) = filter.breached {
            condition = condition.with(Ticket::BREACHED.eq(breached));
        }
        if let Some(target) = &filter.link {
            let linked =
                read.sub(link::Model::TICKET_ID).filter(link::Model::TARGET.eq(target.clone()));
            condition = condition.with(Ticket::ID.in_sub(linked));
        }
        if let Some(q) = filter.q.as_deref().filter(|q| !q.trim().is_empty()) {
            // `search_key` lưu dạng đã gấp (không dấu, chữ thường): gấp chuỗi tìm rồi so nguyên văn.
            condition = condition.with(
                Ticket::SEARCH_KEY.contains_verbatim(&autoxide_kernel::unstable::search::fold(q)),
            );
        }
        read.find::<Ticket>().filter(condition).page(Ticket::ID, page).await
    }

    /// Một trang phiếu của người mua `user`, mới trước (mặc định).
    pub(crate) async fn list_mine(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Ticket>, Error> {
        tenant
            .db()
            .read()
            .find::<Ticket>()
            .filter(Ticket::REQUESTER_USER_ID.eq(Some(user)))
            .page(Ticket::ID, page)
            .await
    }

    /// Phiếu `id` cho người xem `viewer`; ngoài phạm vi / không phải của mình → 404.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        viewer: Viewer<'_>,
        id: Uuid,
    ) -> Result<Ticket, Error> {
        let read = tenant.db().read();
        let row = read
            .find::<Ticket>()
            .filter(Ticket::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        match viewer {
            Viewer::Staff(principal) => {
                hidden(principal.require_at(&read, &TICKETS_READ, target(&row)).await, id)?;
            }
            Viewer::Customer(user) if row.requester_user_id == Some(user) => {}
            Viewer::Customer(_) => return Err(not_found(id)),
            // Token đã kiểm ở `guest::by_token`.
            Viewer::Guest | Viewer::Internal => {}
        }
        Ok(row)
    }

    /// Đổi trạng thái / ưu tiên / loại / người được giao của phiếu `id` (nhân viên,
    /// `support.tickets.reply` ở nút của phiếu). `expected`: `If-Match` — người khác vừa đổi thì
    /// 412, đúng một bên thắng.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        id: Uuid,
        changes: TicketChanges,
        expected: Option<Timestamp>,
    ) -> Result<Ticket, Error> {
        let actor = Actor::from(principal);
        let before = self.get(tenant, Viewer::Staff(principal), id).await?;
        let policy = self.policy(tenant, before.org_id).await?.policy;
        if let Some(category) = &changes.category
            && !policy.categories.contains(category)
        {
            return Err(Error::validation(vec![category_unknown()]));
        }
        if let Some(Some(assignee)) = changes.assignee_user_id {
            self.check_assignee(tenant, &before, principal, assignee).await?;
        }
        if let Some(Some(team)) = changes.team_id {
            self.check_team(tenant, &before, team).await?;
        }
        let transaction = tenant.db().begin_write().await?;
        // Khoá phiếu: hai lần đổi trạng thái cùng lúc nối đuôi nhau — lần sau xét bước chuyển từ
        // trạng thái lần trước vừa ghi, không cùng xuất phát từ trạng thái cũ (phát event trùng,
        // mở lại phiếu đã đóng).
        let before = crate::service::lock_ticket(&transaction, id).await?;
        principal.require_write_at(&transaction, &TICKETS_REPLY, target(&before)).await?;
        let at = now();
        let mut row = before.clone();
        let from = parse_status(&before.status)?;
        let mut lines = Vec::new();
        if let Some(to) = changes.status {
            status::transition(from, to)?;
            if to != from {
                crate::sla::transition(&mut row, &before, to, changes.resolution, &policy, at);
                lines.push(format!("status:{}", to.as_str()));
            }
        }
        if let Some(priority) = changes.priority
            && priority.as_str() != before.priority
        {
            row.priority = priority.as_str().to_owned();
            // Đổi ưu tiên: tính lại hạn từ lúc tạo, giữ phút đã chờ người mua — lấy từ `row`, vì cùng lần sửa
            // này có thể vừa hết chờ và cộng thêm số phút vừa chờ (`sla::transition` ở trên).
            let (first, resolve) =
                crate::sla::due_dates(&policy, before.created_at, priority, row.sla_paused_minutes);
            row.first_response_due_at = first;
            row.resolve_due_at = resolve;
            lines.push(format!("priority:{}", priority.as_str()));
        }
        if let Some(category) = changes.category
            && category != before.category
        {
            row.category = category;
        }
        let assigned = changes.assignee_user_id.is_some_and(|new| new != before.assignee_user_id)
            || changes.team_id.is_some_and(|new| new != before.team_id);
        if let Some(assignee) = changes.assignee_user_id {
            row.assignee_user_id = assignee;
        }
        if let Some(team) = changes.team_id {
            row.team_id = team;
        }
        row.updated_at = at;
        // Kiểm phiên bản ngay trong câu `UPDATE`: người khác vừa sửa thì 0 dòng.
        let guard = expected.map_or_else(Cond::all, |expected| Ticket::UPDATED_AT.eq(expected));
        if ticket::save(&transaction, &row, guard).await? == 0 {
            return Err(autoxide_kernel::version::changed());
        }
        let after = row;
        for line in &lines {
            self.system_line(&transaction, tenant, id, line, at).await?;
        }
        self.record_changes(&transaction, tenant, actor, &before, &after, assigned).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Ghi các event của một lần đổi phiếu: trạng thái, người được giao, phần còn lại.
    pub(crate) async fn record_changes<C: Executor>(
        &self,
        connection: &C,
        tenant: &TenantContext,
        actor: Actor,
        before: &Ticket,
        after: &Ticket,
        assigned: bool,
    ) -> Result<(), Error> {
        let outbox = &self.parts.outbox;
        let subject = events::ticket_subject(after.id);
        let change = || Change::updated(snapshot(before), snapshot(after));
        if before.status != after.status {
            let event = events::TicketStatusChanged(change());
            outbox.record(connection, tenant, actor, subject.clone(), &event).await?;
        }
        if assigned {
            let event = events::TicketAssigned(change());
            outbox.record(connection, tenant, actor, subject.clone(), &event).await?;
        }
        if before.priority != after.priority || before.category != after.category {
            let event = events::TicketUpdated(change());
            outbox.record(connection, tenant, actor, subject, &event).await?;
        }
        Ok(())
    }

    /// Dòng hệ thống (i18n key `support.line.<việc>` + giá trị) vào luồng tin của phiếu.
    pub(crate) async fn system_line(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        ticket_id: Uuid,
        line: &str,
        at: Timestamp,
    ) -> Result<(), Error> {
        let line = message::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            ticket_id,
            kind: MessageKind::System.as_str().to_owned(),
            author_kind: AuthorKind::System.as_str().to_owned(),
            author_user_id: None,
            body: line.to_owned(),
            media_ids: "[]".to_owned(),
            mentions: "[]".to_owned(),
            hidden_at: None,
            hidden_by: None,
            hidden_reason: None,
            ai_assisted: false,
            auto_reply: false,
            created_at: at,
        };
        transaction.insert(line).exec().await?;
        Ok(())
    }
}

/// Đặt trạng thái `to` (đã kiểm hợp lệ) cùng các mốc thời gian đi kèm.
pub(crate) fn apply_status(
    row: &mut Ticket,
    before: &Ticket,
    to: Status,
    resolution: Option<Resolution>,
    at: Timestamp,
) {
    row.status = to.as_str().to_owned();
    match to {
        Status::PendingCustomer => {
            // Chờ người mua: đồng hồ hạn trả lời dừng.
            if before.sla_paused_at.is_none() {
                row.sla_paused_at = Some(at);
            }
        }
        Status::Open | Status::PendingAgent => {
            row.sla_paused_at = None;
            row.solved_at = None;
            row.resolution = None;
        }
        Status::Solved => {
            row.solved_at = Some(at);
            row.resolution = Some(resolution.unwrap_or(Resolution::Answered).as_str().to_owned());
        }
        Status::Closed => {
            row.closed_at = Some(at);
            if before.solved_at.is_none() {
                row.solved_at = Some(at);
            }
            let resolution = resolution
                .map(Resolution::as_str)
                .map(str::to_owned)
                .or_else(|| before.resolution.clone())
                .unwrap_or_else(|| Resolution::Answered.as_str().to_owned());
            row.resolution = Some(resolution);
        }
    }
}

pub(crate) fn parse_status(raw: &str) -> Result<Status, Error> {
    Status::parse(raw).ok_or_else(|| Error::internal(format!("unknown ticket status `{raw}`")))
}

/// Tên của dãy số phiếu (bảng `kernel_sequences`).
const NUMBERING: &str = "support:tickets";

/// Khoá tìm: số phiếu và tiêu đề, không dấu.
pub(crate) fn search_key(number: &str, subject: &str) -> String {
    autoxide_kernel::unstable::search::fold(&format!("{number} {subject}"))
}

fn dedupe(links: Vec<String>) -> Vec<String> {
    let mut seen = Vec::new();
    for link in links {
        if !seen.contains(&link) {
            seen.push(link);
        }
    }
    seen
}

pub(crate) fn category_unknown() -> FieldError {
    FieldError::new("category", "unknown", "is not a ticket category of this shop")
}

pub(crate) fn assignee_out_of_scope(assignee: Uuid) -> Error {
    Error::new(
        autoxide_kernel::error::ErrorKind::Validation,
        "support.assignee_out_of_scope",
        "User `{assignee}` does not work on tickets of this unit: assign yourself or a member of a \
         support team of the unit.",
    )
    .with_param("assignee", assignee)
}

/// Những gì audit cần biết về một phiếu — không email, số điện thoại hay token.
pub(crate) fn snapshot(ticket: &Ticket) -> events::TicketSnapshot {
    events::TicketSnapshot {
        number: ticket.number.clone(),
        org_id: ticket.org_id,
        status: ticket.status.clone(),
        resolution: ticket.resolution.clone(),
        priority: ticket.priority.clone(),
        category: ticket.category.clone(),
        channel: ticket.channel.clone(),
        assignee_user_id: ticket.assignee_user_id,
        team_id: ticket.team_id,
        requester_user_id: ticket.requester_user_id,
    }
}

/// Event về tin nhắn: không mang nội dung. `org_id`: đơn vị của phiếu (automation của đơn vị con
/// chỉ thấy event nêu đơn vị).
pub(crate) fn message_snapshot(message: &message::Model, org_id: Uuid) -> events::MessageSnapshot {
    events::MessageSnapshot {
        id: message.id,
        ticket_id: message.ticket_id,
        org_id,
        kind: message.kind.clone(),
        author_kind: message.author_kind.clone(),
        author_user_id: message.author_user_id,
        mentions: None,
        hidden_reason: None,
    }
}
