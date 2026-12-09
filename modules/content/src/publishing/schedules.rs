//! Hẹn giờ đăng / gỡ. Lịch là tài nguyên riêng, không phải một trạng thái của mục.
//!
//! - Tạo lịch đăng thì ghim một revision `scheduled` của bản nháp lúc đó: lúc chạy đăng đúng
//!   bản ấy, dù nháp đã sửa tiếp.
//! - Mỗi mục tối đa một lịch đăng và một lịch gỡ đang chờ (khoá dòng mục khi tạo, nên hai
//!   request cùng lúc không cùng qua).
//! - Lịch chạy bằng một job của kernel đúng `run_at`. Job nhận một lịch đang chờ bằng câu
//!   `UPDATE … WHERE status = 'scheduled'` trong transaction: chạy lại (thử lại, hai worker)
//!   không đăng hai lần.
//! - Bản công khai đã được đăng SAU lúc đặt lịch thì lịch thất bại với
//!   `content.schedule_outdated`, không ghi đè.

use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::published::PublishedRow;
use crate::entity::schedule::ScheduleRow;
use crate::entries::revisions::{self, Reason, Snapshot};
use crate::entries::{Entry, Status, entry_org, lock};
use crate::events::{self, EntryChange, ScheduleSnapshot};
use crate::permissions::{CONTENT_PUBLISH, CONTENT_READ};
use crate::publishing::paths;
use crate::service::{ContentService, entry_not_found, invalid, now};

pub(crate) const RUN: &str = "content.run_schedule";

/// Một lịch.
pub(crate) type Schedule = ScheduleRow;

/// What a schedule does: `publish` or `unpublish`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Action {
    /// Publish the draft as it was when the schedule was made.
    Publish,
    /// Take the entry down.
    Unpublish,
}

impl Action {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Action::Publish => "publish",
            Action::Unpublish => "unpublish",
        }
    }
}

/// Một lịch sắp đặt: làm gì, lúc nào, người đặt có xác nhận đã duyệt nội dung do AI tạo không.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SchedulePlan {
    pub action: Action,
    pub run_at: Timestamp,
    pub ai_reviewed: bool,
}

/// Job: chạy lịch `schedule_id`.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RunSchedule {
    pub schedule_id: Uuid,
}

impl Job for RunSchedule {
    const KIND: &'static str = RUN;
}

pub(crate) struct Runner(pub Arc<ContentService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Runner {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Lịch xếp job cho khách của nó: lịch chạy (và event ghi) đúng khách đó.
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a content schedule job must belong to a tenant"))?;
        let input: RunSchedule = serde_json::from_value(job.payload.clone())
            .map_err(|error| Error::internal(format!("content schedule job payload: {error}")))?;
        self.0.run_schedule(tenant, input.schedule_id, now()).await
    }

    // Job bỏ cuộc (lần cuối vẫn lỗi tạm thời — database, bộ xác thực —, quá giờ, panic, worker chết): lịch `failed`
    // `content.schedule_gave_up`, không kẹt `scheduled` chặn mọi lịch mới cùng loại của mục.
    async fn gave_up(&self, job: &JobContext, error: &str) {
        let Some(tenant) = job.tenant.as_ref() else { return };
        let Ok(input) = serde_json::from_value::<RunSchedule>(job.payload.clone()) else { return };
        tracing::warn!(schedule_id = %input.schedule_id, error, "content schedule gave up");
        let code = schedule_gave_up();
        if let Err(failed) = self.0.fail_schedule(tenant, input.schedule_id, code.code()).await {
            tracing::error!(schedule_id = %input.schedule_id, code = failed.code(), "content schedule could not be marked failed");
        }
    }
}

impl ContentService {
    /// Đặt lịch `action` cho mục `entry_id` lúc `run_at` (phải ở tương lai). Cần
    /// `content.publish`. `expected`: phiên bản mục đã đọc (`If-Match`).
    #[cfg(test)]
    pub(crate) async fn create_schedule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        action: Action,
        run_at: Timestamp,
        expected: Option<Timestamp>,
    ) -> Result<Schedule, Error> {
        let plan = SchedulePlan { action, run_at, ai_reviewed: false };
        self.create_schedule_reviewed(tenant, principal, entry_id, plan, expected).await
    }

    /// Như [`create_schedule`](Self::create_schedule); `ai_reviewed`: người đặt lịch xác nhận đã
    /// duyệt nội dung do AI tạo (như `ai_reviewed` khi đăng ngay) — chỉ người đăng nhập, không
    /// phải API key; lịch chạy thì bản công khai mang xác nhận đó.
    pub(crate) async fn create_schedule_reviewed(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        plan: SchedulePlan,
        expected: Option<Timestamp>,
    ) -> Result<Schedule, Error> {
        let SchedulePlan { action, run_at, ai_reviewed } = plan;
        principal.may_attempt(&CONTENT_PUBLISH)?;
        if ai_reviewed && !principal.is_session() {
            return Err(Error::forbidden(
                "content.ai_review_requires_human",
                "Only a person signed in (not an API key) can confirm that AI-generated content was reviewed.",
            ));
        }
        // Phạm vi trước phiên bản: người không thấy mục không biết được nó có đổi hay không (404, không phải 412).
        let entry = self.load_checked(tenant, entry_id, None).await?;
        crate::permissions::require_org(
            principal,
            tenant,
            &entry,
            crate::permissions::Need::Publish,
        )
        .await?;
        crate::publishing::check_version(&entry, expected)?;
        let now = now();
        if run_at <= now {
            return Err(invalid(vec![FieldError::new(
                "run_at",
                "schedule_in_past",
                "must be in the future",
            )]));
        }
        if action == Action::Publish {
            // Ảnh của bản sẽ đăng phải công khai — báo ngay, không đợi tới giờ chạy.
            self.check_publishable(tenant, &entry).await?;
        }
        let by = Some(principal.user_id());
        // Lịch chạy thay người đặt, bằng quyền của họ giới hạn bởi bản chụp này (gồm rào của API key đã dùng).
        let snapshot = serde_json::to_string(&principal.snapshot()).map_err(Error::internal)?;
        let transaction = tenant.db().begin_write().await?;
        // Kiểm lại luật ghi trong transaction (khoá nút; kiểm trên kết nối đọc có thể trễ) TRƯỚC khi khoá dòng mục —
        // thứ tự khoá chung của module (`paths`): nút rồi dòng.
        let publish = crate::permissions::Need::Publish;
        crate::permissions::require_write_in(principal, &transaction, tenant, &entry, publish)
            .await?;
        // Khoá dòng mục: hai request đặt lịch cùng lúc chạy lần lượt.
        if !lock(&transaction, entry_id).await? {
            return Err(entry_not_found(entry_id));
        }
        let current =
            self.reload(&transaction, entry_id, expected.unwrap_or(entry.updated_at)).await?;
        // Bản đã khoá khác bản đã kiểm ở chỗ quyết định quyền (vừa dời nút…): kiểm lại trên bản mới nhất.
        if crate::permissions::decides(&current) != crate::permissions::decides(&entry) {
            crate::permissions::require_write_in(
                principal,
                &transaction,
                tenant,
                &current,
                publish,
            )
            .await?;
        }
        let pending = transaction
            .find::<Schedule>()
            .filter(Schedule::ENTRY_ID.eq(entry_id))
            .filter(Schedule::ACTION.eq(action.as_str().to_owned()))
            .filter(Schedule::STATUS.eq("scheduled".to_owned()))
            .count()
            .await?;
        if pending > 0 {
            return Err(Error::conflict(
                "content.schedule_conflict",
                "This entry already has a pending `{action}` schedule. Cancel it first.",
            )
            .with_param("action", action.as_str()));
        }
        let revision_id = match action {
            Action::Publish => Some(
                revisions::record(&transaction, tenant, &current, Reason::Scheduled, by, now)
                    .await?
                    .id,
            ),
            Action::Unpublish => None,
        };
        let row = Schedule {
            id: Uuid::now_v7(),
            tenant_id: tenant.id().into(),
            entry_id,
            action: action.as_str().to_owned(),
            revision_id,
            run_at,
            status: "scheduled".to_owned(),
            error_code: None,
            created_by: by,
            ai_reviewed_by: (ai_reviewed && action == Action::Publish && current.ai_generated)
                .then_some(principal.user_id()),
            principal: Some(snapshot),
            created_at: now,
            updated_at: now,
        };
        transaction.insert(row.clone()).exec().await?;
        let job = RunSchedule { schedule_id: row.id };
        let options = EnqueueOptions::default().run_at(run_at);
        self.jobs.enqueue(&transaction, tenant, &job, options).await?;
        let change = Change::created(schedule_summary(&row, current.org_id));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::entry_subject(entry_id),
                &events::ScheduleCreated(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Lịch của mọi mục, theo giờ chạy (`order=asc`: sớm nhất trước), lọc theo `status` (vd
    /// `scheduled`: đang chờ) — màn "Sắp đăng" (đề bài giao diện B4). Cần `content.read`.
    pub(crate) async fn list_all_schedules(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        status: Option<&str>,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<Schedule>, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        // Chỉ lịch của mục trong phạm vi `content.read` (bước 34).
        let scope = principal.scope(&CONTENT_READ, Entry::ORG_ID, Some(Entry::CREATED_BY))?;
        let read = tenant.db().read();
        let permitted = read.sub(Entry::ID).filter(scope);
        let mut select = read.find::<Schedule>().filter(Schedule::ENTRY_ID.in_sub(permitted));
        if let Some(status) = status {
            select = select.filter(Schedule::STATUS.eq(status.to_owned()));
        }
        select.page_by(Schedule::RUN_AT, |row| row.run_at, Schedule::ID, page).await
    }

    /// Một trang lịch của mục `entry_id`, mới trước (theo id), keyset trong database (index
    /// `content_schedules_entry_page_idx`). Cần `content.read`.
    pub(crate) async fn list_schedules(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        page: &autoxide_kernel::pagination::PageRequest,
    ) -> Result<autoxide_kernel::pagination::Page<Schedule>, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        self.get(tenant, principal, entry_id).await?;
        tenant
            .db()
            .read()
            .find::<Schedule>()
            .filter(Schedule::ENTRY_ID.eq(entry_id))
            .page(Schedule::ID, page)
            .await
    }

    /// Huỷ lịch `id` đang chờ. Cần `content.publish`.
    pub(crate) async fn cancel_schedule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Schedule, Error> {
        principal.may_attempt(&CONTENT_PUBLISH)?;
        let read = tenant.db().read();
        let before = read
            .find::<Schedule>()
            .filter(Schedule::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| schedule_not_found(id))?;
        // Lịch của mục ngoài phạm vi theo nút: như không có (bước 34).
        let entry = read
            .find::<Entry>()
            .filter(Entry::ID.eq(before.entry_id))
            .one()
            .await?
            .ok_or_else(|| schedule_not_found(id))?;
        crate::permissions::require_org(
            principal,
            tenant,
            &entry,
            crate::permissions::Need::Publish,
        )
        .await
        .map_err(|error| {
            if error.code() == "content.not_found" { schedule_not_found(id) } else { error }
        })?;
        let transaction = tenant.db().begin_write().await?;
        crate::permissions::require_write_in(
            principal,
            &transaction,
            tenant,
            &entry,
            crate::permissions::Need::Publish,
        )
        .await?;
        let canceled = set_schedule_status(&transaction, id, "canceled", None).await?;
        let Some(after) = canceled else {
            return Err(Error::conflict(
                "content.schedule_not_pending",
                "The schedule already ran or was canceled.",
            ));
        };
        let change = Change::updated(
            schedule_summary(&before, entry.org_id),
            schedule_summary(&after, entry.org_id),
        );
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::entry_subject(before.entry_id),
                &events::ScheduleCanceled(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Chạy lịch `id` (job). Lịch không còn chờ thì không làm gì. Lỗi nghiệp vụ (đường dẫn
    /// trùng, bản công khai mới hơn…) làm lịch `failed`, không thử lại; lỗi khác (database)
    /// trả ra để job thử lại.
    pub(crate) async fn run_schedule(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        now: Timestamp,
    ) -> Result<(), Error> {
        // Đọc trên kết nối ghi (không qua bản sao đọc): job chạy ngay sau khi lịch được ghi.
        let transaction = tenant.db().begin_write().await?;
        let found = transaction.find::<Schedule>().filter(Schedule::ID.eq(id)).one().await?;
        transaction.rollback().await?;
        let Some(row) = found else {
            return Ok(());
        };
        if row.status != "scheduled" {
            return Ok(());
        }
        match self.execute(tenant, &row, now).await {
            Ok(()) => Ok(()),
            Err(error)
                if error.code().starts_with("content.") || error.code() == "validation_failed" =>
            {
                let code = if error.code() == "validation_failed" {
                    "content.invalid_body"
                } else {
                    error.code()
                };
                tracing::warn!(schedule_id = %id, code, "content schedule failed");
                self.fail_schedule(tenant, id, code).await
            }
            Err(error) => Err(error),
        }
    }

    /// Đánh dấu lịch `id` (còn chờ) `failed` với mã `code` và ghi event. Lịch không còn chờ: không làm gì.
    pub(crate) async fn fail_schedule(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        code: &str,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let Some(row) = transaction.find::<Schedule>().filter(Schedule::ID.eq(id)).one().await?
        else {
            return Ok(());
        };
        if let Some(after) = set_schedule_status(&transaction, id, "failed", Some(code)).await? {
            let org_id = entry_org(&transaction, row.entry_id).await?;
            let change =
                Change::updated(schedule_summary(&row, org_id), schedule_summary(&after, org_id));
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    row.created_by.map_or_else(Actor::system, Actor::user),
                    events::entry_subject(row.entry_id),
                    &events::ScheduleFailed(change),
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Người đặt lịch `row`, với quyền LÚC CHẠY giới hạn bởi bản chụp lúc đặt (`acting_principal`, như mọi việc chạy
    /// thay người dùng: khung giờ của membership xét theo lúc chạy; rào nút, rào bản ghi của API key đã dùng áp lại;
    /// key bị thu hồi thì không còn ai), nếu họ còn được đăng `entry` (quyền đăng và phạm vi theo nút, luật ghi; kiểm
    /// lại trong transaction). Không còn ai (tài khoản bị xoá, khoá; người vào khách bằng đường khác như hỗ trợ, khách
    /// cha), lịch không có bản chụp (đặt trước khi lưu nó), hay mất quyền: `content.schedule_blocked`. App không có bộ
    /// xác thực (không có module `auth`) cũng vậy: không có ai để chạy thay, như việc AI.
    async fn schedule_requester(
        &self,
        tenant: &TenantContext,
        row: &Schedule,
        entry: &Entry,
    ) -> Result<Principal, Error> {
        let (Some(snapshot), Some(_)) = (&row.principal, row.created_by) else {
            return Err(schedule_blocked());
        };
        let Some(principal) = self.acting_principal(tenant, snapshot).await? else {
            return Err(schedule_blocked());
        };
        principal.may_attempt(&CONTENT_PUBLISH).map_err(blocked_or)?;
        crate::permissions::require_org(
            &principal,
            tenant,
            entry,
            crate::permissions::Need::Publish,
        )
        .await
        .map_err(blocked_or)?;
        Ok(principal)
    }

    async fn execute(
        &self,
        tenant: &TenantContext,
        row: &Schedule,
        now: Timestamp,
    ) -> Result<(), Error> {
        let read = tenant.db().read();
        let entry = read
            .find::<Entry>()
            .filter(Entry::ID.eq(row.entry_id))
            .one()
            .await?
            .ok_or_else(|| entry_not_found(row.entry_id))?;
        // Bản sẽ đăng: bản nháp lúc đặt lịch (revision đã ghim).
        let version = match (row.action.as_str(), row.revision_id) {
            ("publish", Some(revision_id)) => {
                let revision = revisions::revision_entity(&read, revision_id)
                    .await?
                    .ok_or_else(|| revisions::revision_not_found(revision_id))?;
                let snapshot: Snapshot =
                    serde_json::from_str(&revision.snapshot).map_err(Error::internal)?;
                let mut version = entry.clone();
                let mut problems = Vec::new();
                self.apply(tenant, &mut version, revisions::fields_of(snapshot), &mut problems)
                    .await?;
                if !problems.is_empty() {
                    return Err(invalid(problems));
                }
                self.check_publishable(tenant, &version).await?;
                Some((version, revision_id))
            }
            _ => None,
        };
        let acting = self.schedule_requester(tenant, row, &entry).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá cây trước khoá nút, như mọi lệnh đổi đường dẫn (`paths::lock_tree`): cùng thứ tự thì không deadlock.
        paths::lock_tree(&transaction, tenant, &entry.locale).await?;
        // Trong transaction (khoá nút, thấy cây mới nhất): người đặt vẫn được đăng ở nút của mục (luật ghi), và nút
        // đang hoạt động. Không qua: lịch `failed`, không ghi gì.
        crate::permissions::require_write_in(
            &acting,
            &transaction,
            tenant,
            &entry,
            crate::permissions::Need::Publish,
        )
        .await
        .map_err(blocked_or)?;
        // Nhận lịch: chỉ một lần chạy qua được câu này.
        if set_schedule_status(&transaction, row.id, "succeeded", None).await?.is_none() {
            return Ok(());
        }
        let current = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(row.entry_id))
            .one()
            .await?
            .ok_or_else(|| entry_not_found(row.entry_id))?;
        let actor = row.created_by.map_or_else(Actor::system, Actor::user);
        match version {
            Some((mut version, revision_id)) => {
                // Nội dung lấy từ revision đã ghim; còn vị trí trong cây lấy từ bản đọc SAU khi
                // khoá: một lệnh `move` có thể vừa xong giữa lúc đọc `entry` và lúc khoá.
                version.parent_id = current.parent_id;
                version.parent_key = current.parent_key;
                if let Some(live) = transaction
                    .find::<PublishedRow>()
                    .filter(PublishedRow::ENTRY_ID.eq(row.entry_id))
                    .one()
                    .await?
                    && live.content_modified_at > row.created_at
                {
                    return Err(Error::conflict(
                        "content.schedule_outdated",
                        "The entry was published after this schedule was made; it was not overwritten.",
                    ));
                }
                let (path, moved) = self
                    .put_published(
                        tenant,
                        &transaction,
                        &version,
                        revision_id,
                        crate::publishing::PublishStamp {
                            published_at: None,
                            now,
                            by: row.created_by,
                            ai_reviewed_by: row.ai_reviewed_by,
                        },
                    )
                    .await?;
                let mut after = current.clone();
                after.status = Status::Published.as_str().to_owned();
                after.has_unpublished_changes = differs(&current, &version);
                after.updated_at = now;
                let after = self.save_state(&transaction, &current, &after).await?;
                let change = EntryChange {
                    before: Some(crate::entries::summary(&current)),
                    after: Some(crate::entries::summary(&after)),
                    published: Some(crate::publishing::published_payload(
                        &after,
                        Some(&path),
                        &moved,
                    )),
                };
                self.enqueue_index(tenant, &transaction, after.id).await?;
                self.outbox
                    .record(
                        &transaction,
                        tenant,
                        actor,
                        events::entry_subject(after.id),
                        &events::EntryPublished(change),
                    )
                    .await?;
            }
            None => {
                if Status::of(&current) != Status::Published {
                    return Err(Error::conflict(
                        "content.not_published",
                        "The entry is not published.",
                    ));
                }
                let removed = self
                    .remove_published(tenant, &transaction, &current, false, row.created_by, now)
                    .await?
                    .unwrap_or_default();
                // Như gỡ bằng tay: ghi revision `unpublished`.
                revisions::record(
                    &transaction,
                    tenant,
                    &current,
                    Reason::Unpublished,
                    row.created_by,
                    now,
                )
                .await?;
                let mut after = current.clone();
                after.status = Status::Draft.as_str().to_owned();
                after.has_unpublished_changes = false;
                after.updated_at = now;
                let after = self.save_state(&transaction, &current, &after).await?;
                let stale = vec![(after.id, removed, String::new())];
                let change = EntryChange {
                    before: Some(crate::entries::summary(&current)),
                    after: Some(crate::entries::summary(&after)),
                    published: Some(crate::publishing::published_payload(&after, None, &stale)),
                };
                self.enqueue_index(tenant, &transaction, after.id).await?;
                self.outbox
                    .record(
                        &transaction,
                        tenant,
                        actor,
                        events::entry_subject(after.id),
                        &events::EntryUnpublished(change),
                    )
                    .await?;
            }
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Huỷ các lịch `actions` đang chờ của mục `entry_id`, trong `transaction` của thao tác gây
    /// ra (gỡ, lưu trữ), mỗi lịch kèm event `content.schedule_canceled`. Không huỷ thì một lịch
    /// đăng đặt từ trước sẽ đăng lại mục vừa bị gỡ hay lưu trữ. Trả số lịch đã huỷ.
    pub(crate) async fn cancel_pending_schedules(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        actor: Actor,
        entry_id: Uuid,
        org_id: Option<Uuid>,
        actions: &[Action],
    ) -> Result<u64, Error> {
        let pending = transaction
            .find::<Schedule>()
            .filter(Schedule::ENTRY_ID.eq(entry_id))
            .filter(Schedule::STATUS.eq("scheduled".to_owned()))
            .filter(Schedule::ACTION.is_in(actions.iter().map(|action| action.as_str().to_owned())))
            .all()
            .await?;
        let mut canceled = 0;
        for before in pending {
            let Some(after) = set_schedule_status(transaction, before.id, "canceled", None).await?
            else {
                continue;
            };
            let change = Change::updated(
                schedule_summary(&before, org_id),
                schedule_summary(&after, org_id),
            );
            self.outbox
                .record(
                    transaction,
                    tenant,
                    actor,
                    events::entry_subject(entry_id),
                    &events::ScheduleCanceled(change),
                )
                .await?;
            canceled += 1;
        }
        Ok(canceled)
    }
}

/// Huỷ mọi lịch đang chờ do người `user_id` đặt; trả số lịch đã huỷ. Mỗi lịch kèm event
/// `content.schedule_canceled` qua `outbox` — `None` khi module đang tắt (chế độ nghỉ, bước 70 P9):
/// không ai phát event của module tắt, nên không ghi.
pub(crate) async fn cancel_schedules_by(
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    user_id: Uuid,
) -> Result<u64, Error> {
    // Bản vừa commit: danh sách quyết lịch nào bị huỷ (bản sao đọc trễ thì sót lịch vừa đặt).
    let pending = tenant
        .db()
        .read_latest()
        .find::<Schedule>()
        .filter(Schedule::CREATED_BY.eq(Some(user_id)))
        .filter(Schedule::STATUS.eq("scheduled".to_owned()))
        .all()
        .await?;
    let mut canceled = 0;
    // Mỗi lịch một transaction ngắn, kèm event như huỷ bằng tay (audit, webhook). Lịch vừa
    // chạy hay vừa bị huỷ ở nơi khác thì bỏ qua: nhận lại event xoá tài khoản cũng an toàn.
    for before in pending {
        let transaction = tenant.db().begin_write().await?;
        let Some(after) = set_schedule_status(&transaction, before.id, "canceled", None).await?
        else {
            transaction.rollback().await?;
            continue;
        };
        if let Some(outbox) = outbox {
            let org_id = entry_org(&transaction, before.entry_id).await?;
            let change = Change::updated(
                schedule_summary(&before, org_id),
                schedule_summary(&after, org_id),
            );
            outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::system(),
                    events::entry_subject(before.entry_id),
                    &events::ScheduleCanceled(change),
                )
                .await?;
        }
        transaction.commit().await?;
        canceled += 1;
    }
    Ok(canceled)
}

/// Đổi trạng thái lịch `id` từ `scheduled` sang `status`; `None` nếu lịch không còn chờ.
async fn set_schedule_status(
    transaction: &TenantTx,
    id: Uuid,
    status: &str,
    error: Option<&str>,
) -> Result<Option<Schedule>, Error> {
    Ok(transaction
        .update::<Schedule>()
        .set(Schedule::STATUS, status.to_owned())
        .set(Schedule::ERROR_CODE, error.map(str::to_owned))
        .set(Schedule::UPDATED_AT, now())
        .filter(Schedule::ID.eq(id))
        .filter(Schedule::STATUS.eq("scheduled".to_owned()))
        .returning()
        .await?
        .into_iter()
        .next())
}

/// Bản nháp `draft` có khác phiên bản vừa đăng `version` không.
fn differs(draft: &Entry, version: &Entry) -> bool {
    revisions::Snapshot::of(draft) != revisions::Snapshot::of(version)
}

/// `org_id`: đơn vị của mục được đặt lịch (`null`: mục không thuộc đơn vị nào, hay đã bị xoá).
fn schedule_summary(row: &Schedule, org_id: Option<Uuid>) -> ScheduleSnapshot {
    ScheduleSnapshot {
        schedule_id: row.id,
        org_id,
        action: row.action.clone(),
        run_at: row.run_at,
        status: row.status.clone(),
        error_code: row.error_code.clone(),
        revision_id: row.revision_id,
    }
}

pub(crate) fn schedule_not_found(id: Uuid) -> Error {
    Error::not_found("content.schedule_not_found", "No schedule has the id `{id}`.")
        .with_param("id", id)
}

/// `content.schedule_blocked` (403): lịch không chạy vì người đặt không còn được đăng mục này (tài khoản bị xoá hay
/// khoá, mất quyền, mục nằm ngoài nhánh của họ) hay nút của mục đang khoá.
fn schedule_blocked() -> Error {
    Error::forbidden(
        "content.schedule_blocked",
        "The schedule did not run: the person who made it can no longer publish this entry, or its organization unit is not active. Schedule it again.",
    )
}

/// Lỗi quyền (thiếu permission, ngoài phạm vi, nút khoá, không thấy mục) thành `content.schedule_blocked`, để lịch
/// kết thúc `failed`; lỗi khác (database) giữ nguyên để job thử lại.
fn blocked_or(error: Error) -> Error {
    if error.kind() == autoxide_kernel::error::ErrorKind::Forbidden
        || error.code() == "content.not_found"
    {
        schedule_blocked()
    } else {
        error
    }
}

/// `content.schedule_gave_up`: mã ghi vào lịch khi job của nó bỏ cuộc sau nhiều lần lỗi tạm thời.
fn schedule_gave_up() -> Error {
    Error::unavailable(
        "content.schedule_gave_up",
        "The schedule did not run: it kept failing (the server or the sign-in service was unavailable). Schedule it again.",
    )
}
