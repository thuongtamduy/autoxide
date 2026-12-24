//! Gửi theo nhóm (`Recipient::Holders`): mọi người giữ permission X ở đơn vị Y, hay mọi thành viên của đơn vị Y
//! (`HolderGroup::members`), tra bằng trait `PermissionHolders` của kernel (module `auth` cung cấp; không phụ thuộc
//! `auth`).
//!
//! - Lúc nhận yêu cầu chỉ kiểm (quyền người gọi, permission có thật, số người ≤ trần) rồi xếp một job; danh sách người
//!   nhận KHÔNG mở trong request.
//! - Job mở từng trang keyset theo user id: phần đọc của từng người (tuỳ chọn, đồng ý, giờ yên lặng, giới hạn mỗi giờ)
//!   như gửi cho một người, rồi ghi cả trang cùng job của trang sau trong MỘT transaction ngắn.
//! - Chạy lại không gửi trùng: mỗi người một khoá chống trùng `~group:<mã lần gửi>:<user id>` (cùng khoá duy nhất
//!   của bảng tin), job trang sau có `unique_key` theo mã lần gửi và số trang.
//! - REST / MCP chỉ trả đã xếp hay chưa, không bao giờ trả danh sách hay số người.
//!
//! Một lần gửi về nhiều đơn vị (`Recipient::HoldersAcross`) ở [`crate::group_units`], dùng chung phần ghi trang ở đây.

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{Order, Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::access::{
    Holder, HolderKind, HolderQuery, MemberQuery, PermissionHolders,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::api::{HolderGroup, Notification, NotificationKind, Reason, Recipient};
use crate::entity::Message;
use crate::permissions::{SEND, SEND_GROUP};
use crate::service::{DELIVER_ATTEMPTS, NotificationsService, kind_unknown};

/// Số người mỗi trang (mỗi lượt job, mỗi transaction ghi).
pub(crate) const PAGE: u32 = 50;

pub(crate) fn group_unavailable() -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.group_unavailable",
        "Sending to everyone who holds a permission or is a member of a unit needs a module that lists them \
         (`auth`); this server has none. Send to each user by `user_id` instead.",
    )
}

/// Không nêu số người của nhóm: số đó gồm người thừa kế quyền từ đơn vị trên, có thể ngoài phạm vi người gửi.
pub(crate) fn group_too_large(max: u32) -> Error {
    Error::new(
        ErrorKind::Validation,
        "notifications.group_too_large",
        "This group has more than {max} people, the most one notification may reach \
         (AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS). Pick a smaller unit, leave out inherited or lower grants, or \
         split the send.",
    )
    .with_param("max", max.to_string())
}

pub(crate) fn permission_unknown() -> Error {
    Error::validation(vec![FieldError::new(
        "permission",
        "unknown",
        "is not a permission declared by a module of this server",
    )])
}

/// Job gửi một trang của một lần gửi theo nhóm; còn người thì xếp trang kế trong cùng transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct GroupSend {
    pub kind: String,
    /// Rỗng khi `members`.
    pub permission: String,
    /// Thành viên của đơn vị thay vì người giữ `permission` (job cũ không có trường này: người giữ quyền).
    #[serde(default)]
    pub members: bool,
    pub unit: Uuid,
    pub inherited: bool,
    pub below: bool,
    pub params: Value,
    pub link: Option<String>,
    pub locale: Option<String>,
    pub dedupe_key: String,
    pub reason: Reason,
    /// User id cuối của trang trước; `None`: trang đầu.
    pub after: Option<Uuid>,
    /// Số người các trang trước đã xét (để dừng ở trần).
    pub reached: u32,
    /// Mã lần gửi ([`send_id`]): khoá của job và của tin từng người.
    pub send: String,
    /// Số thứ tự trang (0: trang đầu).
    pub page: u32,
}

impl Job for GroupSend {
    const KIND: &'static str = "notifications.group_send";
}

/// Mã của lần gửi theo nhóm loại `kind` khoá `dedupe_key` tới nhóm `group`: 32 ký tự hex (băm), nên khoá job / khoá
/// tin dựng từ nó có độ dài cố định (khoá job tối đa 200 ký tự) và hai lần gửi khác khoá không bao giờ đụng nhau.
///
/// Bộ chọn nhóm nằm trong băm (khoá chống trùng duy nhất theo loại + người nhận + khoá, và "người nhận" ở đây là cả
/// nhóm): nếu không, gửi cùng loại + khoá tới một nhóm khác trả `queued: false` và không gửi — người gọi biết đã có ai
/// dùng khoá đó cho một nhóm, và nhóm mới lỡ tin. Gọi lại đúng yêu cầu cũ vẫn ra cùng mã, không gửi trùng.
pub(crate) fn send_id(kind: &str, dedupe_key: &str, group: &HolderGroup) -> String {
    let selector = if group.members {
        format!("members\n{}\n{}", group.unit, group.below)
    } else {
        format!(
            "holders\n{}\n{}\n{}\n{}",
            group.permission, group.unit, group.inherited, group.below
        )
    };
    hashed_id(kind, dedupe_key, &selector)
}

/// Mã lần gửi từ loại, khoá và cách chọn người `selector`.
pub(crate) fn hashed_id(kind: &str, dedupe_key: &str, selector: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(format!("{kind}\n{dedupe_key}\n{selector}").as_bytes())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Khoá chống trùng của người `user` trong lần gửi `send`. Tiền tố `~` người gọi không đặt được
/// (`service::notification_problems`): không ai tự đặt khoá này để dò xem một người có trong nhóm không, hay chặn
/// trước người đó khỏi lần gửi.
pub(crate) fn member_key(send: &str, user: Uuid) -> String {
    format!("~group:{send}:{user}")
}

/// Lỗi của chính nhóm: cờ `members` cùng một permission (đặt tay trên `HolderGroup`, hay REST / MCP gửi cả hai) — nói
/// rõ thay vì lặng lẽ bỏ permission.
fn group_problems(group: &HolderGroup) -> Vec<FieldError> {
    if group.members && !group.permission.is_empty() {
        vec![FieldError::new("permission", "invalid", "must be left out when `members` is true")]
    } else {
        Vec::new()
    }
}

/// Một trang người của nhóm: thành viên của đơn vị (`permission` `None`), hay người giữ `permission`.
async fn group_page(
    holders: &dyn PermissionHolders,
    tenant: &TenantContext,
    permission: Option<Permission>,
    group: &HolderGroup,
    request: &PageRequest,
) -> Result<Page<Holder>, Error> {
    match permission {
        None => {
            let mut query = MemberQuery::new(OrgId::from_uuid(group.unit));
            if group.below {
                query = query.including_below();
            }
            holders.members(tenant, &query, request).await
        }
        Some(permission) => holders.holders(tenant, &query_of(permission, group), request).await,
    }
}

fn query_of(permission: Permission, group: &HolderGroup) -> HolderQuery {
    let mut query = HolderQuery::new(permission, OrgId::from_uuid(group.unit));
    if !group.inherited {
        query = query.not_inherited();
    }
    if group.below {
        query = query.including_below();
    }
    query
}

impl NotificationsService {
    /// Permission khai báo (danh mục của mọi module) mang tên `name`.
    pub(crate) fn declared_permission(&self, name: &str) -> Option<Permission> {
        self.permissions.iter().find(|permission| permission.name() == name).copied()
    }

    /// Gửi theo nhóm theo yêu cầu của người gọi (REST, MCP): `notifications.send`, và `notifications.send_group` tại
    /// đơn vị nhắm tới (tính cả nhánh dưới → tại gốc của khách). Permission kiểm TRƯỚC mọi tra cứu. Chỉ trả lần này có
    /// xếp job không: số người của nhóm gồm cả người thừa kế quyền từ đơn vị cha / gốc — ngoài phạm vi người gửi (vd
    /// gửi permission chỉ quản trị viên có tại đơn vị con thì đếm ra số quản trị viên cả khách), nên không trả.
    pub(crate) async fn send_group(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        mut notification: Notification,
        mut problems: Vec<FieldError>,
    ) -> Result<bool, Error> {
        principal.require(&SEND)?;
        principal.may_attempt(&SEND_GROUP)?;
        let Recipient::Holders(group) = &notification.recipient else {
            return Err(Error::internal("send_group needs a group recipient"));
        };
        // Nhánh dưới có thể ở ngoài phạm vi quyền của người gọi: đòi quyền ở gốc (cả khách). Không thì đúng đơn vị đó
        // (đọc bản vừa commit: người vừa mất quyền không gửi được nữa).
        if group.below {
            principal.require_at_root(&SEND_GROUP)?;
        } else {
            principal
                .require_at(
                    &tenant.db().read_latest(),
                    &SEND_GROUP,
                    OrgTarget::unowned(OrgId::from_uuid(group.unit)),
                )
                .await?;
        }
        problems.extend(group_problems(group));
        notification.reason = Some(Reason::Manual);
        let kind =
            self.kinds.get(&notification.kind).ok_or_else(|| kind_unknown(&notification.kind))?;
        if kind.is_server_only() {
            return Err(crate::registry::server_only_refused());
        }
        // Lỗi chọn nhóm (từ thân yêu cầu và trên `HolderGroup`) cùng lỗi giá trị của thông báo: một lần 422, sau khi
        // kiểm quyền (người không có quyền nhận 403, không biết gì về thân yêu cầu).
        problems.extend(crate::service::notification_problems(&self.links, &notification));
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        self.queue_group(tenant, &kind, notification).await
    }

    /// Xếp lần gửi tới nhóm `notification.recipient` (đã kiểm loại, giá trị, quyền người gọi nếu có): permission có
    /// thật (trừ nhóm thành viên), có bên tra người giữ quyền, số người ≤ trần. Gọi lại cùng loại, khoá và nhóm không xếp thêm. Trả lần này có
    /// xếp job không.
    pub(crate) async fn queue_group(
        &self,
        tenant: &TenantContext,
        kind: &NotificationKind,
        notification: Notification,
    ) -> Result<bool, Error> {
        let Recipient::Holders(group) = &notification.recipient else {
            return Err(Error::internal("queue_group needs a group recipient"));
        };
        let holders = self.holders.as_ref().ok_or_else(group_unavailable)?;
        let permission = if group.members {
            let problems = group_problems(group);
            if !problems.is_empty() {
                return Err(Error::validation(problems));
            }
            None
        } else {
            Some(self.declared_permission(&group.permission).ok_or_else(permission_unknown)?)
        };
        // Một câu đếm (và kiểm đơn vị thuộc khách: không có → 404 `org_not_found` từ bên cung cấp).
        let first = group_page(
            holders.as_ref(),
            tenant,
            permission,
            group,
            &PageRequest::first(1, Order::Asc).counted(),
        )
        .await?;
        let count = self.within_limit(&first)?;
        let job = GroupSend {
            kind: kind.key().to_owned(),
            permission: if group.members { String::new() } else { group.permission.clone() },
            members: group.members,
            unit: group.unit,
            inherited: group.inherited,
            below: group.below,
            params: notification.params.clone(),
            link: notification.link.clone(),
            locale: notification.locale.clone(),
            dedupe_key: notification.dedupe_key.clone(),
            reason: notification.reason.unwrap_or(Reason::Role),
            after: None,
            reached: 0,
            send: send_id(kind.key(), &notification.dedupe_key, group),
            page: 0,
        };
        let queued = self.queue_first_page(tenant, &job, &job.send).await?;
        tracing::info!(kind = kind.key(), recipients = count, queued, "group notification queued");
        Ok(queued)
    }

    /// Một lượt của job: một trang người giữ quyền; ghi tin của cả trang và job trang kế trong một transaction.
    pub(crate) async fn send_group_page(
        &self,
        tenant: &TenantContext,
        job: &GroupSend,
    ) -> Result<(), Error> {
        // Loại bị gỡ, bên tra bị gỡ, permission bị gỡ giữa lúc xếp và lúc chạy: không còn gì để gửi.
        let permission = if job.members {
            Some(None)
        } else {
            self.declared_permission(&job.permission).map(Some)
        };
        let (Some(kind), Some(holders), Some(permission)) =
            (self.kinds.get(&job.kind), self.holders.as_ref(), permission)
        else {
            tracing::warn!(kind = %job.kind, "group notification dropped: its kind, permission or holder list is gone");
            return Ok(());
        };
        let max = self.config.group_max_recipients;
        let left = max.saturating_sub(job.reached);
        if left == 0 {
            return Ok(());
        }
        let group = HolderGroup {
            permission: job.permission.clone(),
            unit: job.unit,
            inherited: job.inherited,
            below: job.below,
            members: job.members,
        };
        let mut request = PageRequest::first(PAGE.min(left), Order::Asc);
        if let Some(after) = job.after {
            request = request.after(after);
        }
        let page = group_page(holders.as_ref(), tenant, permission, &group, &request).await?;
        let people = page
            .data
            .iter()
            .filter(|holder| holder.kind == HolderKind::Person)
            .map(|holder| Addressed {
                user: holder.user_id,
                params: job.params.clone(),
                link: job.link.clone(),
            })
            .collect();
        let next = self
            .next_page(&job.kind, &page, |holder| holder.user_id, job.reached, job.page)
            .map(|next| {
                let job = GroupSend {
                    after: Some(next.after),
                    reached: next.reached,
                    page: next.page,
                    ..job.clone()
                };
                (job, next.page)
            });
        let send = SendOf {
            kind: &kind,
            send: &job.send,
            locale: job.locale.as_deref(),
            reason: job.reason,
        };
        self.write_page(tenant, &send, people, next).await
    }

    /// Trang kế sau `page` (đã xét `reached` người ở các trang trước, trang này là số `number`); `None`: hết người, hay
    /// nhóm lớn lên quá trần sau lúc xếp hàng (dừng, người sau trần không nhận).
    pub(crate) fn next_page<T>(
        &self,
        kind: &str,
        page: &Page<T>,
        user: impl Fn(&T) -> Uuid,
        reached: u32,
        number: u32,
    ) -> Option<NextPage> {
        page.pagination.next_cursor.as_ref()?;
        let after = user(page.data.last()?);
        let max = self.config.group_max_recipients;
        let reached = reached.saturating_add(u32::try_from(page.data.len()).unwrap_or(u32::MAX));
        if reached >= max {
            tracing::warn!(
                kind,
                max,
                "group notification stopped at AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS"
            );
            return None;
        }
        Some(NextPage { after, reached, page: number.saturating_add(1) })
    }

    /// Ghi tin của `people` (một trang của lần gửi `send`) và job trang kế `next` (job, số trang) trong một transaction.
    /// Người đã có tin của lần gửi này thì bỏ qua: chạy lại, hay hai worker cùng chạy một trang, không ai nhận hai lần.
    pub(crate) async fn write_page<J: Job>(
        &self,
        tenant: &TenantContext,
        send: &SendOf<'_>,
        people: Vec<Addressed>,
        next: Option<(J, u32)>,
    ) -> Result<(), Error> {
        // Người đã có tin (lượt trước chạy dở rồi thử lại): không tra, không đếm giới hạn lại.
        let keys: Vec<String> =
            people.iter().map(|person| member_key(send.send, person.user)).collect();
        let done: HashSet<String> = if keys.is_empty() {
            HashSet::new()
        } else {
            tenant
                .db()
                .read_latest()
                .find::<Message>()
                .filter(Message::KIND.eq(send.kind.key().to_owned()))
                .filter(Message::DEDUPE_KEY.is_in(keys))
                .all()
                .await?
                .into_iter()
                .map(|row| row.dedupe_key)
                .collect()
        };
        let mut prepared = Vec::new();
        for Addressed { user, params, link } in people {
            let key = member_key(send.send, user);
            if done.contains(&key) {
                continue;
            }
            let notification = Notification {
                kind: send.kind.key().to_owned(),
                recipient: Recipient::User(user),
                params,
                link,
                locale: send.locale.map(str::to_owned),
                dedupe_key: key,
                reason: Some(send.reason),
            };
            match self.prepare(tenant, send.kind, notification, None).await {
                Ok(one) => prepared.push(one),
                // Lỗi của riêng người này (tài khoản vừa bị xoá, dữ liệu không hợp lệ): bỏ người đó, không để một
                // người làm kẹt cả nhóm.
                Err(error)
                    if matches!(error.kind(), ErrorKind::Validation | ErrorKind::NotFound) =>
                {
                    tracing::warn!(user_id = %user, code = error.code(), "group notification skipped a recipient");
                }
                // Còn lại (database, `privacy` không trả lời…): cả trang thử lại, không đoán.
                Err(error) => return Err(error),
            }
        }
        let transaction = tenant.db().begin_write().await?;
        for one in prepared {
            self.write_prepared(&transaction, tenant, one, None).await?;
        }
        if let Some((job, page)) = next {
            // Theo số trang, không theo người cuối: trang chạy lại khi nhóm vừa đổi vẫn không mở chuỗi trang thứ hai.
            let key = format!("group:{}:{page}", send.send);
            self.jobs.enqueue(&transaction, tenant, &job, job_options(key)).await?;
        }
        transaction.commit().await
    }

    /// Xếp job trang đầu của lần gửi `send`; `false`: lần gửi này đã xếp trước đó.
    pub(crate) async fn queue_first_page<J: Job>(
        &self,
        tenant: &TenantContext,
        job: &J,
        send: &str,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let queued = self
            .jobs
            .enqueue(&transaction, tenant, job, job_options(format!("group:{send}")))
            .await?
            .is_some();
        transaction.commit().await?;
        Ok(queued)
    }

    /// Số người một lần gửi tới (`first`: trang đầu có đếm tổng), khi không quá trần.
    pub(crate) fn within_limit<T>(&self, first: &Page<T>) -> Result<u64, Error> {
        // Bên cung cấp phải trả `total` khi được hỏi (hợp đồng `PermissionHolders`): thiếu thì không kiểm được trần.
        let count = first
            .pagination
            .total
            .ok_or_else(|| Error::internal("the permission holder list gave no total"))?;
        let max = self.config.group_max_recipients;
        if count > u64::from(max) { Err(group_too_large(max)) } else { Ok(count) }
    }
}

/// Phần chung của mọi tin trong một lần gửi nhiều người.
pub(crate) struct SendOf<'a> {
    pub kind: &'a NotificationKind,
    /// Mã lần gửi ([`send_id`]).
    pub send: &'a str,
    pub locale: Option<&'a str>,
    pub reason: Reason,
}

/// Một người của trang, và nội dung của riêng người đó.
pub(crate) struct Addressed {
    pub user: Uuid,
    pub params: Value,
    pub link: Option<String>,
}

/// Chỗ đi tiếp của một lần gửi: người cuối đã xét, số người đã xét, số thứ tự trang kế.
pub(crate) struct NextPage {
    pub after: Uuid,
    pub reached: u32,
    pub page: u32,
}

fn job_options(key: String) -> EnqueueOptions {
    EnqueueOptions::default().unique_key(key).max_attempts(DELIVER_ATTEMPTS)
}

/// Bộ chạy job `notifications.group_send`.
pub(crate) struct GroupSendRunner(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for GroupSendRunner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else {
            return Ok(());
        };
        let Ok(send) = serde_json::from_value::<GroupSend>(job.payload.clone()) else {
            return Ok(());
        };
        self.0.send_group_page(tenant, &send).await
    }
}
