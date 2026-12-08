//! Cuộc trò chuyện: người mua bắt đầu (hay viết tiếp vào cuộc đang mở với cùng nút và cùng bản ghi),
//! danh sách hộp thư chung của nhân viên, danh sách của người mua, một cuộc, phân công, đóng, đánh
//! dấu đã đọc.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    Cond, Queries as _, TenantKey, TenantRead, TenantTx, is_unique_violation,
};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use uuid::Uuid;

use crate::entity::{message, read, thread};
use crate::events::{self, Changed};
use crate::messages::NewMessage;
use crate::permissions::{MANAGE, READ, REPLY};
use crate::service::{
    AuthorKind, CLOSED, ConversationsService, Message, OPEN, Thread, Viewer, audience, finish,
    hidden, not_found, now, org_exists, snapshot, target,
};

/// Độ dài tối đa của `subject` (`<kind>:<id>`).
pub(crate) const SUBJECT_MAX: usize = 300;

/// Cuộc trò chuyện người mua bắt đầu, kèm tin đầu tiên.
#[derive(Debug, Clone, Default)]
pub(crate) struct NewThread {
    /// Nút nhận; `None`: nút gốc (cửa hàng).
    pub org_id: Option<Uuid>,
    /// Bản ghi được hỏi, `<kind>:<id>` (vd `catalog.product:<id>`).
    pub subject: Option<String>,
    pub message: NewMessage,
    pub locale: Option<String>,
}

/// Kết quả bắt đầu: cuộc trò chuyện và tin vừa gửi; `created = false` khi viết tiếp vào cuộc đang mở.
#[derive(Debug, Clone)]
pub(crate) struct Started {
    pub thread: Thread,
    pub message: Message,
    pub created: bool,
}

/// Bộ lọc hộp thư của nhân viên.
#[derive(Debug, Clone, Default)]
pub(crate) struct ThreadFilter {
    pub status: Option<String>,
    /// `Some(None)`: chưa giao ai; `Some(Some(id))`: giao `id`.
    pub assignee: Option<Option<Uuid>>,
    /// Chỉ cuộc có tin người mua chưa được nhân viên đọc.
    pub unread: Option<bool>,
    /// Chỉ cuộc người mua đã xin gặp nhân viên (hay trả lời tự động chuyển người).
    pub needs_agent: Option<bool>,
    pub org_id: Option<Uuid>,
    pub subject: Option<String>,
}

impl ConversationsService {
    /// Người mua `customer` bắt đầu cuộc trò chuyện. Đã có cuộc đang mở với cùng nút và cùng bản ghi
    /// thì viết tiếp vào đó (`created = false`); gửi lại cùng `client_id` không thêm tin thứ hai.
    pub(crate) async fn start(
        &self,
        tenant: &TenantContext,
        customer: Uuid,
        new: NewThread,
    ) -> Result<Started, Error> {
        let mut problems = Vec::new();
        let subject = match new.subject.as_deref().map(str::trim).filter(|raw| !raw.is_empty()) {
            Some(raw) => {
                self.check_subject(tenant, raw, &mut problems).await?;
                Some(raw.to_owned())
            }
            None => None,
        };
        let org = OrgId::from_uuid(new.org_id.unwrap_or_else(|| root_of(tenant.id()).as_uuid()));
        if !org_exists(tenant, org).await? {
            problems.push(FieldError::new("org_id", "unknown", "is not a unit of this shop"));
        }
        let message = self.check_message(&new.message, &mut problems);
        finish(problems)?;
        let open_key = format!("{customer}:{}:{}", org.as_uuid(), subject.as_deref().unwrap_or(""));
        if let Some(existing) = self.open_thread(tenant, &open_key).await? {
            let (message, _) =
                self.send(tenant, Viewer::Customer(customer), existing.id, new.message).await?;
            let thread = self.reload(tenant, existing.id).await?;
            return Ok(Started { thread, message, created: false });
        }
        self.guard_customer(tenant, customer, org).await?;
        self.check_attachments(tenant, Some(customer), &message.media_ids).await?;
        let policy = self.parts.settings.policy(tenant, org).await?;
        let body = self.prepare_body(&policy, &message.body);
        let at = now();
        let id = Uuid::now_v7();
        let row = Thread {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org.as_uuid(),
            customer_user_id: Some(customer),
            subject,
            status: OPEN.to_owned(),
            assignee_user_id: None,
            open_key: Some(open_key.clone()),
            unread_customer: 0,
            unread_staff: 0,
            notify_customer_from: None,
            notify_staff_from: None,
            auto_reply_paused: false,
            auto_replies_in_row: 0,
            needs_agent: false,
            ticket_id: None,
            draft_reply: None,
            draft_for: None,
            locale: new.locale.clone(),
            last_message_at: at,
            closed_at: None,
            created_at: at,
            updated_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        let inserted = match transaction.insert(row.clone()).exec().await {
            Ok(_) => row,
            Err(error) if is_unique_violation(&error) => {
                // Hai lời gọi cùng lúc mở cùng một cuộc: bên thua viết vào cuộc của bên thắng.
                transaction.rollback().await?;
                let existing =
                    self.open_thread(tenant, &open_key).await?.ok_or_else(|| not_found(id))?;
                let (message, _) =
                    self.send(tenant, Viewer::Customer(customer), existing.id, new.message).await?;
                let thread = self.reload(tenant, existing.id).await?;
                return Ok(Started { thread, message, created: false });
            }
            Err(error) => return Err(error),
        };
        let first = self
            .insert_message(
                &transaction,
                tenant,
                &inserted,
                AuthorKind::Customer,
                Some(customer),
                body,
                &message,
                at,
            )
            .await?
            .ok_or_else(|| {
                Error::internal("the first message of a new conversation is a duplicate")
            })?;
        let actor = Actor::user(customer);
        let opened =
            events::ThreadOpened(Changed::created(snapshot(&inserted), audience(&inserted)));
        let outbox = &self.parts.outbox;
        outbox.record(&transaction, tenant, actor, events::thread_subject(id), &opened).await?;
        self.after_message(&transaction, tenant, actor, &inserted, &first).await?;
        transaction.commit().await?;
        tracing::info!(thread_id = %id, org_id = %org.as_uuid(), "conversation started");
        Ok(Started { thread: inserted, message: first, created: true })
    }

    /// Kiểm `subject` dạng `<kind>:<id>` và bản ghi có thật (sổ đối tượng).
    async fn check_subject(
        &self,
        tenant: &TenantContext,
        raw: &str,
        problems: &mut Vec<FieldError>,
    ) -> Result<(), Error> {
        let unknown =
            || FieldError::new("subject", "unknown", "must be `<kind>:<id>` of an existing record");
        let Some((kind, id)) = raw.split_once(':') else {
            problems.push(unknown());
            return Ok(());
        };
        if raw.chars().count() > SUBJECT_MAX || kind.is_empty() || id.is_empty() {
            problems.push(unknown());
            return Ok(());
        }
        if let Some(resources) = &self.parts.resources {
            let found =
                resources.knows(kind) && resources.resolve(tenant, kind, id).await?.is_some();
            if !found {
                problems.push(unknown());
            }
        }
        Ok(())
    }

    async fn open_thread(
        &self,
        tenant: &TenantContext,
        open_key: &str,
    ) -> Result<Option<Thread>, Error> {
        // Bản vừa commit: cuộc vừa đóng (bản sao còn thấy mở) không nhận tin mới, cuộc vừa mở (bản sao chưa có) được
        // viết tiếp — kể cả khi tra lại sau khi thua khoá `open_key`.
        tenant
            .db()
            .read_latest()
            .find::<Thread>()
            .filter(thread::Model::OPEN_KEY.eq(Some(open_key.to_owned())))
            .one()
            .await
    }

    /// Cuộc `id` vừa ghi, đọc lại bản vừa commit (bản sao trễ chưa có thay đổi, hay chưa có cả cuộc).
    pub(crate) async fn reload(&self, tenant: &TenantContext, id: Uuid) -> Result<Thread, Error> {
        tenant
            .db()
            .read_latest()
            .find::<Thread>()
            .filter(thread::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))
    }

    /// Cuộc trò chuyện `id` cho người xem `viewer`; ngoài phạm vi / không phải của mình → 404. Đọc bản đọc (có thể
    /// trễ): chỉ cho dữ liệu trả về; lệnh ghi dùng [`get_latest`](Self::get_latest).
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        viewer: Viewer<'_>,
        id: Uuid,
    ) -> Result<Thread, Error> {
        let read = tenant.db().read();
        let row = read.find::<Thread>().filter(thread::Model::ID.eq(id)).one().await?;
        visible(&read, viewer, id, row).await
    }

    /// Như [`get`](Self::get), đọc bản vừa commit (`read_latest()`): cho lệnh ghi. Quyền ghi xét theo người được giao
    /// (chủ ở độ sâu `own`) và nút của cuộc trò chuyện; bản sao trễ còn người được giao cũ thì người đó vẫn đóng /
    /// trả lời được cuộc vừa chuyển cho người khác.
    pub(crate) async fn get_latest(
        &self,
        tenant: &TenantContext,
        viewer: Viewer<'_>,
        id: Uuid,
    ) -> Result<Thread, Error> {
        let latest = tenant.db().read_latest();
        let row = latest.find::<Thread>().filter(thread::Model::ID.eq(id)).one().await?;
        visible(&tenant.db().read(), viewer, id, row).await
    }

    /// Hộp thư chung: một trang cuộc trò chuyện trong phạm vi `conversations.read`, tin mới nhất trước
    /// (mặc định).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &ThreadFilter,
        page: &PageRequest,
    ) -> Result<Page<Thread>, Error> {
        let scope =
            principal.scope(&READ, thread::Model::ORG_ID, Some(thread::Model::ASSIGNEE_USER_ID))?;
        let mut condition = Cond::all().with(scope);
        if let Some(status) = &filter.status {
            condition = condition.with(thread::Model::STATUS.eq(status.clone()));
        }
        match filter.assignee {
            Some(None) => condition = condition.with(thread::Model::ASSIGNEE_USER_ID.is_null()),
            Some(Some(id)) => {
                condition = condition.with(thread::Model::ASSIGNEE_USER_ID.eq(Some(id)));
            }
            None => {}
        }
        match filter.unread {
            Some(true) => condition = condition.with(thread::Model::UNREAD_STAFF.gt(0)),
            Some(false) => condition = condition.with(thread::Model::UNREAD_STAFF.eq(0)),
            None => {}
        }
        if let Some(needs) = filter.needs_agent {
            condition = condition.with(thread::Model::NEEDS_AGENT.eq(needs));
        }
        if let Some(org) = filter.org_id {
            condition = condition.with(thread::Model::ORG_ID.eq(org));
        }
        if let Some(subject) = &filter.subject {
            condition = condition.with(thread::Model::SUBJECT.eq(Some(subject.clone())));
        }
        page_by_activity(&tenant.db().read(), condition, page).await
    }

    /// Một trang cuộc trò chuyện của người mua `customer`, tin mới nhất trước (mặc định).
    pub(crate) async fn list_mine(
        &self,
        tenant: &TenantContext,
        customer: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Thread>, Error> {
        let condition = thread::Model::CUSTOMER_USER_ID.eq(Some(customer));
        page_by_activity(&tenant.db().read(), condition, page).await
    }

    /// Giao cuộc trò chuyện `id` cho `assignee` (`None`: bỏ giao). Tự nhận (`assignee` = mình) cần
    /// `conversations.reply`; giao người khác hay bỏ giao người khác cần `conversations.manage`.
    pub(crate) async fn assign(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        assignee: Option<Uuid>,
    ) -> Result<Thread, Error> {
        // Bản vừa commit, cả khi kiểm phạm vi nhìn thấy (404): cuộc vừa mở giao được ngay, và điều kiện chống ghi đè ở
        // dưới so với người đang nhận — đọc từ bản sao trễ thì lần nào cũng lệch, người gọi nhận 409 mãi.
        let before = self.get_latest(tenant, Viewer::Staff(principal), id).await?;
        let me = Some(principal.user_id());
        // Tự nhận chỉ là "của mình" khi cuộc chưa ai nhận (hay đã là của mình): nhận cuộc đang giao đồng nghiệp là bỏ
        // giao người khác, cần `conversations.manage`.
        let own = (assignee == me
            && before.assignee_user_id.is_none_or(|current| Some(current) == me))
            || (assignee.is_none() && before.assignee_user_id == me);
        let permission = if own { &REPLY } else { &MANAGE };
        principal
            .require_write_at_unlocked(&tenant.db().read(), permission, target(&before))
            .await?;
        if let Some(assignee) = assignee
            && assignee != principal.user_id()
        {
            self.check_assignee(tenant, &before, assignee).await?;
        }
        if before.assignee_user_id == assignee {
            return Ok(before);
        }
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, permission, target(&before)).await?;
        // Chỉ đổi khi người đang nhận vẫn là người đã xét quyền ở trên: hai người cùng nhận một lúc thì người sau
        // nhận lỗi, không âm thầm đè lên người trước (và quyền đã xét theo người nhận cũ không còn đúng).
        let still = match before.assignee_user_id {
            Some(current) => thread::Model::ASSIGNEE_USER_ID.eq(Some(current)),
            None => thread::Model::ASSIGNEE_USER_ID.is_null(),
        };
        let after = transaction
            .update::<Thread>()
            .set(thread::Model::ASSIGNEE_USER_ID, assignee)
            .set(thread::Model::UPDATED_AT, now())
            .filter(thread::Model::ID.eq(id))
            .filter(still)
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(assignment_changed)?;
        let mut people = audience(&after);
        people.extend(before.assignee_user_id);
        let event =
            events::ThreadAssigned(Changed::updated(snapshot(&before), snapshot(&after), people));
        let subject = events::thread_subject(id);
        self.parts
            .outbox
            .record(&transaction, tenant, Actor::from(principal), subject, &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Người được giao phải làm được cuộc trò chuyện (`conversations.reply` ở nút của nó). Không có
    /// cách hỏi (thiếu `dyn Authenticator`) thì từ chối giao người khác.
    async fn check_assignee(
        &self,
        tenant: &TenantContext,
        thread: &Thread,
        assignee: Uuid,
    ) -> Result<(), Error> {
        let Some(authenticator) = &self.parts.authenticator else {
            return Err(assignee_out_of_scope(assignee));
        };
        let Some(other) = authenticator.principal_of(tenant, assignee).await? else {
            return Err(assignee_out_of_scope(assignee));
        };
        let target = autoxide_kernel::access::OrgTarget::owned(
            OrgId::from_uuid(thread.org_id),
            Some(assignee),
        );
        // Người được giao phải trả lời được cuộc ở đây: luật ghi, không thì cuộc kẹt ở người bị 403 khi trả lời.
        other
            .require_write_at_unlocked(&tenant.db().read(), &REPLY, target)
            .await
            .map_err(|_| assignee_out_of_scope(assignee))
    }

    /// Đóng cuộc trò chuyện `id` (nhân viên có `conversations.reply`, hay chính người mua). Người mua
    /// viết lần sau thì thành cuộc mới.
    pub(crate) async fn close(
        &self,
        tenant: &TenantContext,
        viewer: Viewer<'_>,
        id: Uuid,
    ) -> Result<Thread, Error> {
        // Bản vừa commit: quyền ghi xét theo người được giao, bản sao trễ có thể còn người cũ.
        let before = self.get_latest(tenant, viewer, id).await?;
        if before.status == CLOSED {
            return Ok(before);
        }
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        if let Viewer::Staff(principal) = viewer {
            principal.require_write_at(&transaction, &REPLY, target(&before)).await?;
        }
        // Chỉ đóng khi còn mở: hai lời gọi cùng lúc thì một bên đổi, một bên thấy đã đóng.
        let changed = transaction
            .update::<Thread>()
            .set(thread::Model::STATUS, CLOSED.to_owned())
            .set(thread::Model::OPEN_KEY, None)
            .set(thread::Model::CLOSED_AT, Some(at))
            .set(thread::Model::UPDATED_AT, at)
            .filter(thread::Model::ID.eq(id))
            .filter(thread::Model::STATUS.eq(OPEN.to_owned()))
            .returning()
            .await?;
        let Some(after) = changed.into_iter().next() else {
            transaction.rollback().await?;
            return self.reload(tenant, id).await;
        };
        let actor = actor_of(viewer);
        let event = events::ThreadClosed(Changed::updated(
            snapshot(&before),
            snapshot(&after),
            audience(&after),
        ));
        self.parts
            .outbox
            .record(&transaction, tenant, actor, events::thread_subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Đánh dấu đã đọc tới tin `upto` (hay tin mới nhất) của cuộc `id`: con trỏ đọc của người gọi
    /// tiến lên (không lùi), bộ đếm chưa đọc của phía người gọi về 0 khi đọc tới tin mới nhất.
    pub(crate) async fn mark_read(
        &self,
        tenant: &TenantContext,
        viewer: Viewer<'_>,
        id: Uuid,
        upto: Option<Uuid>,
    ) -> Result<Thread, Error> {
        // Bản vừa commit: người được giao cũ (độ sâu `own`) không tiến con trỏ đọc sau khi cuộc đã chuyển đi, và tin
        // vừa gửi (bản sao trễ chưa có) vẫn đánh dấu được.
        let before = self.get_latest(tenant, viewer, id).await?;
        let read = tenant.db().read_latest();
        let latest = read
            .find::<message::Model>()
            .filter(message::Model::THREAD_ID.eq(id))
            .order_desc(message::Model::ID)
            .one()
            .await?;
        let Some(latest) = latest else {
            return Ok(before);
        };
        let upto = match upto {
            Some(message_id) => {
                let known = read
                    .find::<message::Model>()
                    .filter(message::Model::ID.eq(message_id))
                    .filter(message::Model::THREAD_ID.eq(id))
                    .one()
                    .await?;
                if known.is_none() {
                    return Err(Error::validation(vec![FieldError::new(
                        "message_id",
                        "unknown",
                        "is not a message of this conversation",
                    )]));
                }
                message_id
            }
            None => latest.id,
        };
        let user = viewer.user_id();
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        // Con trỏ chỉ tiến: chèn nếu chưa có, rồi đổi có điều kiện "con trỏ cũ nhỏ hơn".
        // Trước đây đọc rồi ghi tuyệt đối: hai thiết bị đánh dấu cùng lúc làm con trỏ lùi.
        let row = read::Model {
            tenant_id: TenantKey::new(tenant.id()),
            thread_id: id,
            user_id: user,
            last_read_message_id: upto,
            read_at: at,
        };
        insert_ignoring_duplicate(&transaction, row).await?;
        transaction
            .update::<read::Model>()
            .set(read::Model::LAST_READ_MESSAGE_ID, upto)
            .set(read::Model::READ_AT, at)
            .filter(read::Model::THREAD_ID.eq(id))
            .filter(read::Model::USER_ID.eq(user))
            .filter(read::Model::LAST_READ_MESSAGE_ID.lt(upto))
            .exec()
            .await?;
        if upto >= latest.id {
            let (column, window) = if viewer.is_staff() {
                (thread::Model::UNREAD_STAFF, thread::Model::NOTIFY_STAFF_FROM)
            } else {
                (thread::Model::UNREAD_CUSTOMER, thread::Model::NOTIFY_CUSTOMER_FROM)
            };
            // Đọc hết thì đóng khung báo: tin sau đó mở khung mới (và một thông báo mới).
            transaction
                .update::<Thread>()
                .set(column, 0)
                .set(window, None)
                .filter(thread::Model::ID.eq(id))
                .filter(!message_newer_than(&transaction, id, latest.id))
                .exec()
                .await?;
        }
        let after = transaction
            .find::<Thread>()
            .filter(thread::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        if after != before {
            let event = events::ThreadUpdated(Changed::updated(
                snapshot(&before),
                snapshot(&after),
                audience(&after),
            ));
            let subject = events::thread_subject(id);
            self.parts
                .outbox
                .record(&transaction, tenant, actor_of(viewer), subject, &event)
                .await?;
        }
        transaction.commit().await?;
        Ok(after)
    }

    /// Con trỏ đọc của mọi người trong cuộc `thread` (hiện "đã xem").
    pub(crate) async fn reads(
        &self,
        tenant: &TenantContext,
        thread: &Thread,
    ) -> Result<Vec<read::Model>, Error> {
        tenant
            .db()
            .read()
            .find::<read::Model>()
            .filter(read::Model::THREAD_ID.eq(thread.id))
            .order_asc(read::Model::READ_AT)
            .all()
            .await
    }
}

/// Điều kiện "cuộc `thread` có tin mới hơn `latest`" — tin tới giữa lúc đọc thì không xoá bộ đếm.
fn message_newer_than(transaction: &TenantTx, thread: Uuid, latest: Uuid) -> Cond<Thread> {
    // `id IN (tin của cuộc này mới hơn latest)` thay cho `EXISTS`: cột `thread_id` NOT NULL nên `NOT IN` an toàn.
    let newer = transaction
        .sub(message::Model::THREAD_ID)
        .filter(message::Model::THREAD_ID.eq(thread))
        .filter(message::Model::ID.gt(latest));
    thread::Model::ID.in_sub(newer)
}

/// `row` (cuộc `id`) nếu `viewer` được thấy; không thì 404 (không lộ cuộc có tồn tại). `read` chỉ để đọc cây nút.
async fn visible(
    read: &TenantRead<'_>,
    viewer: Viewer<'_>,
    id: Uuid,
    row: Option<Thread>,
) -> Result<Thread, Error> {
    let row = row.ok_or_else(|| not_found(id))?;
    match viewer {
        Viewer::Staff(principal) => {
            hidden(principal.require_at(read, &READ, target(&row)).await, id)?;
        }
        Viewer::Customer(user) if row.customer_user_id == Some(user) => {}
        Viewer::Customer(_) => return Err(not_found(id)),
    }
    Ok(row)
}

/// Một trang cuộc trò chuyện khớp `condition`, tin mới nhất trước (mặc định): theo `last_message_at` rồi `id`.
async fn page_by_activity(
    read: &TenantRead<'_>,
    condition: Cond<Thread>,
    page: &PageRequest,
) -> Result<Page<Thread>, Error> {
    read.find::<Thread>()
        .filter(condition)
        .page_by(thread::Model::LAST_MESSAGE_AT, |row| row.last_message_at, thread::Model::ID, page)
        .await
}

/// Chèn dòng con trỏ đọc; hai lời gọi cùng lúc thì bên sau bỏ qua (`ON CONFLICT DO NOTHING`, không để
/// lệnh lỗi trong transaction — Postgres huỷ cả transaction sau một lệnh lỗi).
async fn insert_ignoring_duplicate(transaction: &TenantTx, row: read::Model) -> Result<(), Error> {
    transaction
        .insert(row)
        .on_conflict_do_nothing([
            read::Model::TENANT_ID.key(),
            read::Model::THREAD_ID.key(),
            read::Model::USER_ID.key(),
        ])
        .exec()
        .await?;
    Ok(())
}

/// Ai gây ra thay đổi (cho event).
pub(crate) fn actor_of(viewer: Viewer<'_>) -> Actor {
    match viewer {
        Viewer::Staff(principal) => Actor::from(principal),
        Viewer::Customer(user) => Actor::user(user),
    }
}

/// Người nhận cuộc trò chuyện vừa đổi (người khác vừa nhận hay giao) trong lúc đang giao.
fn assignment_changed() -> Error {
    Error::new(
        ErrorKind::Conflict,
        "conversations.assignment_changed",
        "Someone else changed who handles this conversation just now. Get it again and decide whether \
         to assign it.",
    )
}

pub(crate) fn assignee_out_of_scope(assignee: Uuid) -> Error {
    Error::new(
        ErrorKind::Validation,
        "conversations.assignee_out_of_scope",
        "User `{assignee}` cannot answer conversations of this unit: they need \
         `conversations.reply` there.",
    )
    .with_param("assignee", assignee)
}
