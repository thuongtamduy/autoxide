//! Bước 53 mục 4: gắn phiếu với bản ghi khác (sổ đối tượng), câu trả lời mẫu có biến, chuyển
//! phiếu thành khiếu nại người tiêu dùng của `compliance` hay lên sàn, mức hài lòng sau khi xử lý.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Cond, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{link, saved_reply};
use crate::events;
use crate::permissions::{SETTINGS_MANAGE, TICKETS_MANAGE, TICKETS_READ, TICKETS_REPLY};
use crate::service::{
    SupportService, Ticket, Viewer, finish, not_found, now, required_text, target,
};
use crate::status::{Resolution, Status};
use crate::tickets::{parse_status, snapshot};
use autoxide_kernel::event::Change;

pub(crate) type SavedReply = saved_reply::Model;

/// Where to hand a ticket over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[schema(as = SupportEscalation)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Escalation {
    /// A consumer complaint with legal deadlines, handled in module `compliance`; the ticket closes
    /// as `escalated`.
    ConsumerComplaint,
    /// The marketplace operator (for tickets of a seller's store); the ticket stays open.
    Platform,
}

/// Một câu trả lời mẫu cần ghi.
#[derive(Debug, Clone)]
pub(crate) struct SavedReplyInput {
    pub org_id: Uuid,
    pub name: String,
    /// Nội dung theo ngôn ngữ (`vi`, `en`…), có biến `{customer_name}`, `{ticket_number}`,
    /// `{subject}`.
    pub bodies: std::collections::BTreeMap<String, String>,
}

impl SupportService {
    /// Liên kết của phiếu (`<kind>:<id>`), theo thứ tự gắn.
    pub(crate) async fn links(
        &self,
        tenant: &TenantContext,
        ticket: Uuid,
    ) -> Result<Vec<String>, Error> {
        Ok(tenant
            .db()
            .read()
            .find::<link::Model>()
            .filter(link::Model::TICKET_ID.eq(ticket))
            .order_asc(link::Model::CREATED_AT)
            .all()
            .await?
            .into_iter()
            .map(|row| row.target)
            .collect())
    }

    /// Gắn phiếu với bản ghi `target` (`<module>.<loại>:<id>`), kiểm qua sổ đối tượng: loại phải
    /// có, bản ghi phải tồn tại. Gắn lại không đổi gì.
    pub(crate) async fn add_link(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        target_ref: &str,
    ) -> Result<Vec<String>, Error> {
        let target_ref = target_ref.trim();
        let Some((kind, record)) = target_ref.split_once(':').filter(|(kind, record)| {
            !kind.is_empty() && !record.is_empty() && target_ref.len() <= 300
        }) else {
            return Err(link_not_found(target_ref));
        };
        let Some(resources) = &self.parts.resources else {
            return Err(link_not_found(target_ref));
        };
        if !resources.knows(kind) || resources.resolve(tenant, kind, record).await?.is_none() {
            return Err(link_not_found(target_ref));
        }
        self.get(tenant, Viewer::Staff(principal), id).await?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<Ticket>()
            .filter(Ticket::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        principal.require_write_at(&transaction, &TICKETS_REPLY, target(&row)).await?;
        let exists = transaction
            .find::<link::Model>()
            .filter(link::Model::TICKET_ID.eq(id))
            .filter(link::Model::TARGET.eq(target_ref.to_owned()))
            .exists()
            .await?;
        if !exists {
            let link = link::Model {
                tenant_id: TenantKey::new(tenant.id()),
                ticket_id: id,
                target: target_ref.to_owned(),
                created_at: now(),
            };
            transaction.insert(link).exec().await?;
            let event = events::TicketLinked(Change::created(events::TicketLinkSnapshot {
                ticket_id: id,
                org_id: row.org_id,
                target: target_ref.to_owned(),
            }));
            let actor = Actor::from(principal);
            self.parts
                .outbox
                .record(&transaction, tenant, actor, events::ticket_subject(id), &event)
                .await?;
        }
        transaction.commit().await?;
        self.links(tenant, id).await
    }

    /// Gỡ liên kết `target` khỏi phiếu.
    pub(crate) async fn remove_link(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        target_ref: &str,
    ) -> Result<Vec<String>, Error> {
        self.get(tenant, Viewer::Staff(principal), id).await?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<Ticket>()
            .filter(Ticket::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        principal.require_write_at(&transaction, &TICKETS_REPLY, target(&row)).await?;
        let removed = transaction
            .delete::<link::Model>()
            .filter(link::Model::TICKET_ID.eq(id))
            .filter(link::Model::TARGET.eq(target_ref.to_owned()))
            .exec()
            .await?;
        if removed > 0 {
            let event = events::TicketLinked(Change::deleted(events::TicketLinkSnapshot {
                ticket_id: id,
                org_id: row.org_id,
                target: target_ref.to_owned(),
            }));
            let actor = Actor::from(principal);
            self.parts
                .outbox
                .record(&transaction, tenant, actor, events::ticket_subject(id), &event)
                .await?;
        }
        transaction.commit().await?;
        self.links(tenant, id).await
    }

    /// Chuyển phiếu: thành khiếu nại người tiêu dùng (gọi `compliance` NGOÀI transaction, rồi ghi
    /// `case_id` và đóng phiếu `escalated`), hay lên sàn (cờ `escalated_to_platform`).
    pub(crate) async fn escalate(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        to: Escalation,
        note: Option<String>,
    ) -> Result<Ticket, Error> {
        let before = self.get(tenant, Viewer::Staff(principal), id).await?;
        principal.require_at(&tenant.db().read(), &TICKETS_MANAGE, target(&before)).await?;
        if parse_status(&before.status)? == Status::Closed && before.case_id.is_none() {
            return Err(crate::status::ticket_closed());
        }
        let case_id = match to {
            Escalation::Platform if before.escalated_to_platform => return Err(already_escalated()),
            Escalation::Platform => None,
            Escalation::ConsumerComplaint => {
                let Some(intake) = &self.parts.complaints else {
                    return Err(complaints_unavailable());
                };
                let claim = match note.as_deref().map(str::trim).filter(|note| !note.is_empty()) {
                    Some(note) => note.to_owned(),
                    None => self.first_message(tenant, id).await?,
                };
                let complaint = autoxide_compliance::api::ComplaintFromTicket::new(
                    format!("support.ticket:{id}"),
                    before.org_id,
                    claim,
                )
                .reporter_user_id(before.requester_user_id)
                .name(
                    Some(before.requester_name.clone())
                        .filter(|name| !name.trim().is_empty())
                        .or_else(|| Some("Customer".to_owned())),
                )
                .email(before.requester_email.clone())
                .phone(before.requester_phone.clone());
                // Gọi lại cùng phiếu: `compliance` trả vụ việc cũ, không tạo vụ thứ hai.
                Some(intake.open(tenant, complaint).await?.id)
            }
        };
        let transaction = tenant.db().begin_write().await?;
        // Khoá phiếu: ghi lại cả dòng ở dưới, không đè thay đổi của người khác vừa ghi.
        let current = crate::service::lock_ticket(&transaction, id).await?;
        principal.require_write_at(&transaction, &TICKETS_MANAGE, target(&current)).await?;
        if let Some(case) = case_id
            && current.case_id.is_some()
        {
            // Đã chuyển (lần gọi trước đã ghi): trả phiếu như đang có.
            transaction.rollback().await?;
            let _ = case;
            return Ok(current);
        }
        let at = now();
        let mut row = current.clone();
        let line = match case_id {
            Some(case) => {
                let policy = self.policy(tenant, current.org_id).await?.policy;
                row.case_id = Some(case);
                crate::sla::transition(
                    &mut row,
                    &current,
                    Status::Closed,
                    Some(Resolution::Escalated),
                    &policy,
                    at,
                );
                "escalated:consumer_complaint"
            }
            None => {
                row.escalated_to_platform = true;
                "escalated:platform"
            }
        };
        row.updated_at = at;
        let after = crate::service::save_ticket(&transaction, row).await?;
        self.system_line(&transaction, tenant, id, line, at).await?;
        let actor = Actor::from(principal);
        let event = events::TicketEscalated(Change::updated(snapshot(&current), snapshot(&after)));
        self.parts
            .outbox
            .record(&transaction, tenant, actor, events::ticket_subject(id), &event)
            .await?;
        self.record_changes(&transaction, tenant, actor, &current, &after, false).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Nội dung tin đầu tiên của người mua (nội dung khiếu nại mặc định).
    async fn first_message(&self, tenant: &TenantContext, id: Uuid) -> Result<String, Error> {
        use crate::entity::message;
        let first = tenant
            .db()
            .read()
            .find::<message::Model>()
            .filter(message::Model::TICKET_ID.eq(id))
            .filter(message::Model::AUTHOR_KIND.eq("customer".to_owned()))
            .order_asc(message::Model::ID)
            .one()
            .await?;
        Ok(first.map(|row| row.body).unwrap_or_default())
    }

    /// Người mua chấm mức hài lòng (1–5) cho phiếu đã xử lý hay đã đóng; chấm lại thì thay.
    pub(crate) async fn rate(
        &self,
        tenant: &TenantContext,
        viewer: Viewer<'_>,
        id: Uuid,
        rating: i16,
        note: Option<String>,
    ) -> Result<Ticket, Error> {
        let mut problems = Vec::new();
        if !(1..=5).contains(&rating) {
            problems.push(FieldError::new("rating", "range", "must be 1 to 5"));
        }
        let note = note.map(|note| note.trim().to_owned()).filter(|note| !note.is_empty());
        if note.as_ref().is_some_and(|note| note.chars().count() > 1000) {
            problems.push(FieldError::new("note", "length", "must be at most 1000 characters"));
        }
        finish(problems)?;
        let before = self.get(tenant, viewer, id).await?;
        if !matches!(parse_status(&before.status)?, Status::Solved | Status::Closed) {
            return Err(Error::conflict(
                "support.not_solved",
                "Rate the support once the ticket is solved.",
            ));
        }
        let transaction = tenant.db().begin_write().await?;
        let after = transaction
            .update::<Ticket>()
            .set(Ticket::SATISFACTION, Some(rating))
            .set(Ticket::SATISFACTION_NOTE, note)
            .filter(Ticket::ID.eq(id))
            .returning()
            .await?
            .pop()
            .ok_or_else(|| not_found(id))?;
        let actor = match viewer {
            Viewer::Customer(user) => Actor::user(user),
            _ => Actor::public(),
        };
        let event = events::SatisfactionRecorded(Change::created(events::SatisfactionSnapshot {
            ticket_id: id,
            org_id: after.org_id,
            satisfaction: rating,
        }));
        self.parts
            .outbox
            .record(&transaction, tenant, actor, events::ticket_subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Câu trả lời mẫu dùng được ở nút `org`: của nút và mọi nút trên nó, theo tên rồi ID, từng trang.
    pub(crate) async fn saved_replies(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        page: &PageRequest,
    ) -> Result<Page<SavedReply>, Error> {
        let node = OrgId::from_uuid(org);
        let read = tenant.db().read();
        principal.require_at(&read, &TICKETS_READ, OrgTarget::unowned(node)).await?;
        let lineage = self.replies_lineage(tenant, org).await?;
        // Thứ tự theo tên do database quyết (collation); khoá phụ ID giữ thứ tự ổn định, không trùng / sót khi
        // duyệt.
        read.find::<SavedReply>()
            .filter(lineage)
            .page_by(SavedReply::NAME, |row| row.name.clone(), SavedReply::ID, page)
            .await
    }

    /// Câu trả lời mẫu `id` dùng được ở nút `org` (của nút hay một nút trên nó), không kiểm quyền.
    pub(crate) async fn saved_reply_at(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        id: Uuid,
    ) -> Result<Option<SavedReply>, Error> {
        let lineage = self.replies_lineage(tenant, org).await?;
        tenant
            .db()
            .read()
            .find::<SavedReply>()
            .filter(lineage)
            .filter(SavedReply::ID.eq(id))
            .one()
            .await
    }

    /// `first` câu trả lời mẫu đầu tiên theo tên của nút `org` và các nút trên nó (gợi ý cho AI: chỉ cần vài
    /// câu, không phải danh sách để duyệt).
    pub(crate) async fn first_replies_at(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        first: u64,
    ) -> Result<Vec<SavedReply>, Error> {
        let lineage = self.replies_lineage(tenant, org).await?;
        tenant
            .db()
            .read()
            .find::<SavedReply>()
            .filter(lineage)
            .order_asc(SavedReply::NAME)
            .order_asc(SavedReply::ID)
            .limit(first)
            .all()
            .await
    }

    /// Điều kiện "câu trả lời mẫu của nút `org` và mọi nút trên nó".
    async fn replies_lineage(
        &self,
        tenant: &TenantContext,
        org: Uuid,
    ) -> Result<Cond<SavedReply>, Error> {
        let node = OrgId::from_uuid(org);
        let mut lineage = OrgTree::ancestors(&tenant.db().read(), tenant.id(), node).await?;
        if lineage.is_empty() {
            lineage.push(node);
        }
        Ok(SavedReply::ORG_ID.is_in(lineage.iter().map(OrgId::as_uuid)))
    }

    /// Tạo hay sửa (`id`) câu trả lời mẫu (`support.settings.manage` ở nút của nó). Sửa nội dung thì
    /// bỏ dấu duyệt trả lời tự động (phải duyệt lại).
    pub(crate) async fn save_reply(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Option<Uuid>,
        input: SavedReplyInput,
    ) -> Result<SavedReply, Error> {
        let mut problems = Vec::new();
        let name = required_text("name", &input.name, 100, &mut problems);
        let bodies_ok = !input.bodies.is_empty()
            && input.bodies.len() <= 20
            && input.bodies.iter().all(|(locale, body)| {
                (2..=16).contains(&locale.len())
                    && (1..=self.config.max_body_chars).contains(&body.trim().chars().count())
            });
        if !bodies_ok {
            problems.push(
                FieldError::new(
                    "bodies",
                    "invalid",
                    "give the text for 1 to 20 languages (`vi`, `en`…), each 1 to {max} characters",
                )
                .with_param("max", self.config.max_body_chars),
            );
        }
        finish(problems)?;
        let bodies = serde_json::to_string(&input.bodies).map_err(Error::internal)?;
        let transaction = tenant.db().begin_write().await?;
        let org = OrgId::from_uuid(input.org_id);
        let at = now();
        let saved = match id {
            None => {
                let mine = OrgTarget::owned(org, Some(principal.user_id()));
                principal.require_write_at(&transaction, &SETTINGS_MANAGE, mine).await?;
                let row = SavedReply {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    org_id: input.org_id,
                    name,
                    bodies,
                    auto_reply: false,
                    questions: "{}".to_owned(),
                    approved_by: None,
                    approved_at: None,
                    review_due_on: None,
                    created_by: Some(principal.user_id()),
                    created_at: at,
                    updated_at: at,
                };
                transaction.insert(row.clone()).exec().await?;
                row
            }
            Some(id) => {
                let current = transaction
                    .find::<SavedReply>()
                    .filter(SavedReply::ID.eq(id))
                    .one()
                    .await?
                    .ok_or_else(|| saved_reply_not_found(id))?;
                // Chỗ cũ và chỗ mới (dời nút) đều xét với chủ thật của câu (`created_by`).
                for at_org in [OrgId::from_uuid(current.org_id), org] {
                    let target = OrgTarget::owned(at_org, current.created_by);
                    principal.require_write_at(&transaction, &SETTINGS_MANAGE, target).await?;
                }
                let changed = current.bodies != bodies;
                let mut update = transaction
                    .update::<SavedReply>()
                    .set(SavedReply::ORG_ID, input.org_id)
                    .set(SavedReply::NAME, name)
                    .set(SavedReply::BODIES, bodies)
                    .set(SavedReply::UPDATED_AT, at)
                    .filter(SavedReply::ID.eq(id));
                if changed {
                    update = update
                        .set(SavedReply::AUTO_REPLY, false)
                        .set(SavedReply::APPROVED_BY, None)
                        .set(SavedReply::APPROVED_AT, None);
                }
                update.returning().await?.pop().ok_or_else(|| saved_reply_not_found(id))?
            }
        };
        self.settings_event(
            &transaction,
            tenant,
            principal,
            saved.org_id,
            events::SettingsDetails { saved_reply: Some(saved.id), ..Default::default() },
        )
        .await?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// Xoá câu trả lời mẫu.
    pub(crate) async fn delete_reply(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let current = transaction
            .find::<SavedReply>()
            .filter(SavedReply::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| saved_reply_not_found(id))?;
        let target = OrgTarget::owned(OrgId::from_uuid(current.org_id), current.created_by);
        principal.require_write_at(&transaction, &SETTINGS_MANAGE, target).await?;
        transaction.delete::<SavedReply>().filter(SavedReply::ID.eq(id)).exec().await?;
        self.settings_event(
            &transaction,
            tenant,
            principal,
            current.org_id,
            events::SettingsDetails {
                saved_reply: Some(id),
                deleted: Some(true),
                ..Default::default()
            },
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Điền câu trả lời mẫu `reply` cho phiếu `ticket`: ngôn ngữ của người mua (không có thì `en`,
    /// rồi ngôn ngữ đầu tiên), biến `{customer_name}`, `{ticket_number}`, `{subject}`.
    pub(crate) async fn render_reply(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ticket_id: Uuid,
        reply: Uuid,
    ) -> Result<String, Error> {
        let ticket = self.get(tenant, Viewer::Staff(principal), ticket_id).await?;
        principal
            .require_at(&tenant.db().read(), &TICKETS_READ, crate::service::target(&ticket))
            .await?;
        let reply = self
            .saved_reply_at(tenant, ticket.org_id, reply)
            .await?
            .ok_or_else(|| saved_reply_not_found(reply))?;
        Ok(fill(&reply, &ticket))
    }
}

/// Chọn ngôn ngữ và điền biến.
pub(crate) fn fill(reply: &SavedReply, ticket: &Ticket) -> String {
    let locale = ticket.locale.clone().unwrap_or_else(|| "en".to_owned());
    fill_for(reply, &locale, &ticket.requester_name, &ticket.number, &ticket.subject)
}

/// Như [`fill`] khi không có phiếu (xem thử, chat): ngôn ngữ và giá trị biến cho sẵn.
pub(crate) fn fill_for(
    reply: &SavedReply,
    locale: &str,
    name: &str,
    number: &str,
    subject: &str,
) -> String {
    let bodies: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&reply.bodies).unwrap_or_default();
    let text = bodies
        .get(locale)
        .or_else(|| bodies.get("en"))
        .or_else(|| bodies.values().next())
        .cloned()
        .unwrap_or_default();
    let name = if name.trim().is_empty() { "Customer" } else { name.trim() };
    text.replace("{customer_name}", name)
        .replace("{ticket_number}", number)
        .replace("{subject}", subject)
}

pub(crate) fn link_not_found(target: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "support.link_not_found",
        "`{target}` is not a record you can link: write it as `<module>.<type>:<id>` of an existing record.",
    )
    .with_param("target", target)
}

pub(crate) fn saved_reply_not_found(id: Uuid) -> Error {
    Error::not_found("support.saved_reply_not_found", "There is no saved reply `{id}` you can use.")
        .with_param("id", id)
}

fn already_escalated() -> Error {
    Error::conflict("support.already_escalated", "This ticket was already handed over.")
}

fn complaints_unavailable() -> Error {
    Error::unavailable(
        "support.complaints_unavailable",
        "Consumer complaints cannot be opened on this server (module `compliance` is not installed).",
    )
}
