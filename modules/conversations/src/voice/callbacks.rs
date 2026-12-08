//! Yêu cầu gọi lại: người mua xin cửa hàng gọi lại vào số đã xác thực, trong giờ nhận gọi
//! lại; mỗi cuộc trò chuyện một yêu cầu mở (`open_key`), gửi lại cùng `client_id` trả yêu cầu cũ.
//! Nhân viên bấm gọi: transaction ngắn khoá dòng, `open → calling`, ghi cuộc gọi `queued` → commit →
//! NGOÀI transaction gọi nhà cung cấp với số hiển thị là hotline của cửa hàng.

use autoxide_kernel::time::{Duration, Timestamp};
use std::time::Duration as StdDuration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::unstable::phone::PhoneNumber;
use autoxide_kernel::unstable::throttle::{Outcome, Throttle};
use autoxide_kernel::unstable::voice::{CallStatus, OutboundCall};
use serde_json::json;
use uuid::Uuid;

use super::hours::covers;
use super::lines::{hours_of, voice_unavailable};
use crate::entity::{call, callback};
use crate::events::{self, Changed};
use crate::permissions::CALL;
use crate::service::{CLOSED, ConversationsService, MODULE, Viewer, audience, now};

pub(crate) type Callback = callback::Model;

/// Mục đích mã hoá số điện thoại của yêu cầu gọi lại (`seal`).
pub(crate) const PHONE_PURPOSE: &str = "conversations.callback_phone";
/// Yêu cầu mở quá `window_end` chừng này thì hết hạn.
const EXPIRE_AFTER: Duration = Duration::from_hours(2);
pub(crate) const EXPIRE_CALLBACKS: &str = "conversations.expire_callbacks";

/// Yêu cầu gọi lại của người mua.
#[derive(Debug, Clone)]
pub(crate) struct NewCallback {
    pub client_id: String,
    pub window_start: Timestamp,
    pub window_end: Timestamp,
    /// `account`: số đã xác thực của tài khoản.
    pub phone_source: String,
    pub recording_ack: bool,
}

/// Bộ lọc danh sách yêu cầu gọi lại của nhân viên.
#[derive(Debug, Clone, Default)]
pub(crate) struct CallbackFilter {
    pub status: Option<String>,
    pub org_id: Option<Uuid>,
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
}

impl ConversationsService {
    /// Đếm một lượt gọi / yêu cầu gọi lại của người mua trong ngày; quá → 429.
    pub(crate) async fn count_call(&self, tenant: &TenantContext, user: Uuid) -> Result<(), Error> {
        let limit = self.config.calls_per_day;
        let throttle = Throttle::new(MODULE, limit, StdDuration::from_secs(24 * 3600))?;
        match throttle.hit(tenant, &format!("calls:{user}")).await? {
            Outcome::Allowed => Ok(()),
            Outcome::Limited { retry_after } => Err(Error::new(
                ErrorKind::TooManyRequests,
                "conversations.calls_too_many",
                "You made too many calls today ({limit}); try again later.",
            )
            .with_param("limit", limit)
            .with_param("retry_after", retry_after)),
        }
    }

    /// Trả lại lượt [`count_call`](Self::count_call) vừa đếm khi không có gì được tạo (yêu cầu trùng thua khi chèn).
    async fn refund_call(&self, tenant: &TenantContext, user: Uuid) -> Result<(), Error> {
        let throttle =
            Throttle::new(MODULE, self.config.calls_per_day, StdDuration::from_secs(24 * 3600))?;
        throttle.refund(tenant, &format!("calls:{user}")).await
    }

    /// Người mua xin gọi lại trong cuộc `thread_id`. `Ok((yêu cầu, mới tạo))`.
    pub(crate) async fn request_callback(
        &self,
        tenant: &TenantContext,
        customer: Uuid,
        thread_id: Uuid,
        new: NewCallback,
    ) -> Result<(Callback, bool), Error> {
        // Bản vừa commit: không tạo yêu cầu trên cuộc vừa đóng (bản sao trễ còn thấy mở).
        let thread = self.get_latest(tenant, Viewer::Customer(customer), thread_id).await?;
        if let Some(existing) = self.callback_by_client(tenant, thread_id, &new.client_id).await? {
            return Ok((existing, false));
        }
        if thread.status == CLOSED {
            return Err(crate::messages::thread_closed(thread_id));
        }
        let line = self.line_of(tenant, thread.org_id).await?.ok_or_else(voice_unavailable)?;
        let provider = self.provider(&line.provider).ok_or_else(voice_unavailable)?;
        if !provider.capabilities().outbound {
            return Err(voice_unavailable());
        }
        let mut problems = Vec::new();
        let client_id = new.client_id.trim().to_owned();
        if !(1..=100).contains(&client_id.chars().count()) {
            problems.push(FieldError::new("client_id", "invalid", "must be 1 to 100 characters"));
        }
        if new.phone_source != "account" {
            problems.push(FieldError::new(
                "phone_source",
                "invalid",
                "must be `account` (the verified phone number of your account)",
            ));
        }
        let at = now();
        let zone = self.parts.settings.timezone(tenant, OrgId::from_uuid(line.org_id)).await;
        let days = i64::from(self.config.callback_days_ahead);
        let in_hours = new.window_start < new.window_end
            && new.window_start >= at - Duration::from_mins(5)
            && new.window_end <= at + Duration::from_hours(24 * days)
            && covers(&hours_of(&line), &zone, new.window_start, new.window_end);
        if !in_hours {
            return Err(Error::new(
                ErrorKind::Validation,
                "conversations.callback_window_invalid",
                "The call-back window must be within the shop's call-back hours, in the next {days} days.",
            )
            .with_param("days", days));
        }
        crate::service::finish(problems)?;
        if line.recording_enabled && !new.recording_ack {
            return Err(recording_notice_required());
        }
        let phone = self.verified_phone(tenant, customer).await?;
        self.count_call(tenant, customer).await?;
        // Lượt đếm trước khi tạo (không đếm được trong transaction ghi: trên SQLite nó chờ chính transaction này). Không
        // tạo được yêu cầu mới — trùng `client_id`, còn yêu cầu mở, hay lỗi giữa chừng — thì trả lượt vừa đếm: hai lần
        // gửi cùng lúc cùng `client_id` từng tốn hai lượt.
        let created: Result<(Callback, bool), Error> = async {
            let id = Uuid::now_v7();
            let sealed = self.seal_phone(tenant, id, &phone).await?;
            let row = callback::Model {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                org_id: thread.org_id,
                thread_id,
                requester_user_id: Some(customer),
                client_id: client_id.clone(),
                phone_sealed: Some(sealed),
                phone_masked: phone.masked(),
                phone_source: "account".to_owned(),
                window_start: new.window_start,
                window_end: new.window_end,
                recording_ack_at: (line.recording_enabled && new.recording_ack).then_some(at),
                status: "open".to_owned(),
                open_key: Some(thread_id.to_string()),
                assigned_user_id: None,
                attempts: 0,
                last_call_id: None,
                created_at: at,
                updated_at: at,
            };
            let transaction = tenant.db().begin_write().await?;
            // Trùng `client_id` hay còn yêu cầu mở: không chèn (`ON CONFLICT DO NOTHING`, mọi khoá duy nhất).
            let inserted =
                transaction.insert(row.clone()).on_conflict_do_nothing([]).exec().await?;
            if inserted == 0 {
                transaction.rollback().await?;
                if let Some(existing) =
                    self.callback_by_client(tenant, thread_id, &client_id).await?
                {
                    return Ok((existing, false));
                }
                return Err(Error::new(
                    ErrorKind::Conflict,
                    "conversations.callback_pending",
                    "You already have a call-back request waiting.",
                ));
            }
            let event = events::CallbackRequested(Changed::created(
                callback_snapshot(&row),
                audience(&thread),
            ));
            let subject = events::thread_subject(thread_id);
            self.parts
                .outbox
                .record(&transaction, tenant, Actor::user(customer), subject, &event)
                .await?;
            transaction.commit().await?;
            tracing::info!(callback_id = %id, phone = %row.phone_masked, "call-back requested");
            Ok((row, true))
        }
        .await;
        if !matches!(created, Ok((_, true)))
            && let Err(error) = self.refund_call(tenant, customer).await
        {
            tracing::warn!(
                code = error.code(),
                "a call-back request that created nothing kept its call"
            );
        }
        created
    }

    async fn callback_by_client(
        &self,
        tenant: &TenantContext,
        thread_id: Uuid,
        client_id: &str,
    ) -> Result<Option<Callback>, Error> {
        // Bản vừa commit: gửi lại cùng `client_id` ngay sau lần đầu phải thấy yêu cầu vừa tạo — bản sao trễ thì lần gửi
        // lại bị trừ thêm một lượt gọi rồi nhận 409 thay vì yêu cầu cũ.
        tenant
            .db()
            .read_latest()
            .find::<Callback>()
            .filter(callback::Model::THREAD_ID.eq(thread_id))
            .filter(callback::Model::CLIENT_ID.eq(client_id.trim().to_owned()))
            .one()
            .await
    }

    /// Số đã xác thực của tài khoản; không có → 403.
    async fn verified_phone(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<PhoneNumber, Error> {
        let phone = match &self.parts.accounts {
            Some(accounts) => accounts.verified_phone(tenant.id(), user).await?,
            None => None,
        };
        phone.ok_or_else(|| {
            Error::new(
                ErrorKind::Forbidden,
                "conversations.phone_unverified",
                "Verify a phone number on your account to be called back.",
            )
        })
    }

    async fn seal_phone(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        phone: &PhoneNumber,
    ) -> Result<String, Error> {
        let secret = self.parts.secret.as_ref().ok_or_else(|| Error::internal("no secret key"))?;
        let sealer = secret.sealer().await?;
        sealer.seal(tenant.id(), PHONE_PURPOSE, &id.to_string(), phone.as_str().as_bytes())
    }

    async fn open_phone(
        &self,
        tenant: &TenantContext,
        row: &Callback,
    ) -> Result<PhoneNumber, Error> {
        let sealed = row.phone_sealed.as_deref().ok_or_else(|| {
            Error::new(
                ErrorKind::Conflict,
                "conversations.callback_not_found",
                "The phone number of this request was deleted.",
            )
        })?;
        let secret = self.parts.secret.as_ref().ok_or_else(|| Error::internal("no secret key"))?;
        let opened =
            secret.sealer().await?.open(tenant.id(), PHONE_PURPOSE, &row.id.to_string(), sealed)?;
        let raw = String::from_utf8(opened.to_vec()).map_err(Error::internal)?;
        PhoneNumber::parse(&raw, "84")
            .ok_or_else(|| Error::internal("a sealed phone number is not E.164"))
    }

    /// Người mua huỷ yêu cầu gọi lại còn mở của mình.
    pub(crate) async fn cancel_callback(
        &self,
        tenant: &TenantContext,
        customer: Uuid,
        thread_id: Uuid,
        callback_id: Uuid,
    ) -> Result<Callback, Error> {
        // Bản vừa commit: yêu cầu vừa tạo (bản sao trễ chưa có) huỷ được ngay.
        self.get_latest(tenant, Viewer::Customer(customer), thread_id).await?;
        let row = tenant
            .db()
            .read_latest()
            .find::<Callback>()
            .filter(callback::Model::ID.eq(callback_id))
            .filter(callback::Model::THREAD_ID.eq(thread_id))
            .one()
            .await?
            .ok_or_else(|| callback_not_found(callback_id))?;
        self.finish_callback(tenant, Actor::user(customer), &row, "cancelled").await
    }

    /// Nhân viên đóng yêu cầu (đã liên lạc được bằng đường khác…).
    pub(crate) async fn close_callback(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        callback_id: Uuid,
    ) -> Result<Callback, Error> {
        let row = self.staff_callback(tenant, principal, callback_id).await?;
        self.finish_callback(tenant, Actor::from(principal), &row, "done").await
    }

    /// Đổi yêu cầu còn `open` sang trạng thái cuối `to`; đã cuối thì trả nguyên.
    async fn finish_callback(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        row: &Callback,
        to: &str,
    ) -> Result<Callback, Error> {
        if !matches!(row.status.as_str(), "open" | "calling") {
            return Ok(row.clone());
        }
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Callback>()
            .set(callback::Model::STATUS, to.to_owned())
            .set(callback::Model::OPEN_KEY, None)
            .set(callback::Model::UPDATED_AT, at)
            .filter(callback::Model::ID.eq(row.id))
            .filter(callback::Model::STATUS.eq("open".to_owned()))
            .exec()
            .await?;
        let after = transaction
            .find::<Callback>()
            .filter(callback::Model::ID.eq(row.id))
            .one()
            .await?
            .ok_or_else(|| callback_not_found(row.id))?;
        if after.status == "calling" {
            transaction.rollback().await?;
            return Err(callback_taken());
        }
        let _ = actor;
        transaction.commit().await?;
        Ok(after)
    }

    /// Yêu cầu `id` cho nhân viên có `conversations.call` ở nút của nó; ngoài phạm vi → 404.
    async fn staff_callback(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Callback, Error> {
        // Bản vừa commit: mọi chỗ gọi đều ghi, quyền xét theo người được giao (bản sao trễ có thể còn người cũ).
        let row = tenant
            .db()
            .read_latest()
            .find::<Callback>()
            .filter(callback::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| callback_not_found(id))?;
        let read = tenant.db().read();
        let target = autoxide_kernel::access::OrgTarget::owned(
            autoxide_kernel::tenancy::OrgId::from_uuid(row.org_id),
            row.assigned_user_id,
        );
        principal.require_at(&read, &CALL, target).await.map_err(|error| {
            if error.code() == "org_out_of_scope" { callback_not_found(id) } else { error }
        })?;
        // Mọi chỗ gọi (đóng, gọi lại) đều ghi: thấy được (không thì 404 ở trên) còn phải qua luật ghi.
        principal.require_write_at_unlocked(&tenant.db().read(), &CALL, target).await?;
        Ok(row)
    }

    /// Một trang yêu cầu gọi lại trong phạm vi `conversations.call`, sớm trước (mặc định `asc`
    /// của `order` thì cũ trước).
    pub(crate) async fn callbacks(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &CallbackFilter,
        page: &PageRequest,
    ) -> Result<Page<Callback>, Error> {
        let scope = principal.scope(
            &CALL,
            callback::Model::ORG_ID,
            Some(callback::Model::ASSIGNED_USER_ID),
        )?;
        let mut condition = Cond::all().with(scope);
        if let Some(status) = &filter.status {
            condition = condition.with(callback::Model::STATUS.eq(status.clone()));
        }
        if let Some(org) = filter.org_id {
            condition = condition.with(callback::Model::ORG_ID.eq(org));
        }
        if let Some(from) = filter.from {
            condition = condition.with(callback::Model::WINDOW_END.gte(from));
        }
        if let Some(to) = filter.to {
            condition = condition.with(callback::Model::WINDOW_START.lte(to));
        }
        tenant
            .db()
            .read()
            .find::<Callback>()
            .filter(condition)
            .page(callback::Model::ID, page)
            .await
    }

    /// Nhân viên gọi lại cho người mua. Hai người bấm cùng lúc → một cuộc gọi, người sau 409.
    pub(crate) async fn call_back(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        callback_id: Uuid,
    ) -> Result<call::Model, Error> {
        let row = self.staff_callback(tenant, principal, callback_id).await?;
        let line = self.line_of(tenant, row.org_id).await?.ok_or_else(voice_unavailable)?;
        let provider = self.provider(&line.provider).ok_or_else(voice_unavailable)?;
        let thread = self.reload(tenant, row.thread_id).await?;
        let at = now();
        let call_id = Uuid::now_v7();
        let transaction = tenant.db().begin_write().await?;
        let locked = transaction
            .find::<Callback>()
            .for_update()
            .filter(callback::Model::ID.eq(callback_id))
            .one()
            .await?
            .ok_or_else(|| callback_not_found(callback_id))?;
        if locked.status != "open" {
            transaction.rollback().await?;
            return Err(if locked.status == "calling" {
                callback_taken()
            } else {
                callback_not_found(callback_id)
            });
        }
        transaction
            .update::<Callback>()
            .set(callback::Model::STATUS, "calling".to_owned())
            .set(callback::Model::ASSIGNED_USER_ID, Some(principal.user_id()))
            .set(callback::Model::LAST_CALL_ID, Some(call_id))
            .set(callback::Model::UPDATED_AT, at)
            .filter(callback::Model::ID.eq(callback_id))
            .exec()
            .await?;
        let record = line.recording_enabled && locked.recording_ack_at.is_some();
        let new_call = call::Model {
            id: call_id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: row.org_id,
            thread_id: row.thread_id,
            callback_id: Some(callback_id),
            direction: "outbound".to_owned(),
            status: CallStatus::Queued.as_str().to_owned(),
            provider: line.provider.clone(),
            provider_call_id: None,
            agent_user_id: Some(principal.user_id()),
            caller_user_id: None,
            started_at: Some(at),
            answered_at: None,
            ended_at: None,
            duration_seconds: None,
            recording_enabled: record,
            recording_ack_at: locked.recording_ack_at,
            provider_recording_id: None,
            recording_ref: None,
            recording_expires_at: None,
            created_at: at,
            updated_at: at,
        };
        transaction.insert(new_call.clone()).exec().await?;
        self.record_call(&transaction, tenant, Actor::from(principal), &thread, None, &new_call)
            .await?;
        transaction.commit().await?;
        // Ngoài transaction ghi: gọi nhà cung cấp. Số đầy đủ chỉ mở ra ngay đây.
        let outbound = async {
            let to = self.open_phone(tenant, &locked).await?;
            let from = PhoneNumber::parse(&line.hotline, "84")
                .ok_or_else(|| Error::internal("the hotline is not E.164"))?;
            let notice = record.then(|| self.recording_notice(thread.locale.as_deref()));
            provider
                .place_call(
                    tenant.id(),
                    &OutboundCall::new(call_id, from, to, principal.user_id().to_string())
                        .record(record)
                        .recording_notice(notice),
                )
                .await
        };
        match outbound.await {
            Ok(placed) => {
                let transaction = tenant.db().begin_write().await?;
                transaction
                    .update::<call::Model>()
                    .set(call::Model::PROVIDER_CALL_ID, Some(placed.provider_call_id))
                    .filter(call::Model::ID.eq(call_id))
                    .filter(call::Model::PROVIDER_CALL_ID.is_null())
                    .exec()
                    .await?;
                transaction.commit().await?;
                self.call(tenant, call_id).await
            }
            Err(error) => {
                tracing::warn!(call_id = %call_id, code = error.code(), "call-back could not be placed");
                self.advance(tenant, call_id, CallStatus::Failed, None, None, None, None, at)
                    .await?;
                Err(error)
            }
        }
    }

    /// Job: yêu cầu còn mở quá `window_end` + 2 giờ → `expired`, báo người mua một lần.
    pub(crate) async fn expire_callbacks(&self, tenant: &TenantContext) -> Result<u64, Error> {
        let before = now() - EXPIRE_AFTER;
        // Bản vừa commit: danh sách dẫn tới lần ghi (job quyết "hết việc").
        let expired = tenant
            .db()
            .read_latest()
            .find::<Callback>()
            .filter(callback::Model::STATUS.eq("open".to_owned()))
            .filter(callback::Model::WINDOW_END.lt(before))
            .all()
            .await?;
        let mut count = 0;
        for row in expired {
            let transaction = tenant.db().begin_write().await?;
            let changed = transaction
                .update::<Callback>()
                .set(callback::Model::STATUS, "expired".to_owned())
                .set(callback::Model::OPEN_KEY, None)
                .set(callback::Model::UPDATED_AT, now())
                .filter(callback::Model::ID.eq(row.id))
                .filter(callback::Model::STATUS.eq("open".to_owned()))
                .exec()
                .await?;
            transaction.commit().await?;
            if changed == 0 {
                continue;
            }
            count += 1;
            if let (Some(notifier), Some(user)) = (&self.parts.notifier, row.requester_user_id) {
                let notice = autoxide_notifications::api::Notification::new(
                    crate::notify::CALLBACK_EXPIRED.key(),
                    autoxide_notifications::api::Recipient::User(user),
                    json!({}),
                    format!("conversations.callback_expired:{}", row.id),
                )
                .link(format!("/conversations/me/threads/{}", row.thread_id));
                notifier.notify(tenant.id(), notice).await?;
            }
        }
        Ok(count)
    }
}

/// Job quét yêu cầu quá hạn của mọi khách có yêu cầu trên database của job.
pub(crate) struct ExpireCallbacks(
    pub std::sync::Arc<ConversationsService>,
    pub autoxide_kernel::unstable::tenancy::TenantDirectory,
);

#[autoxide_kernel::async_trait]
impl JobHandler for ExpireCallbacks {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // tenant-scope: lịch chạy một lần cho cả database, tìm khách còn yêu cầu mở; mỗi khách sau đó xử lý qua
        // `TenantContext` của đúng khách. `read_latest()`: bản sao đọc trễ có thể bỏ sót khách, job tưởng hết việc.
        let reason = &crate::cross_tenant::EXPIRE_CALLBACKS;
        let tenants: Vec<(TenantKey,)> = job
            .sweep_all_tenants(reason)?
            .read_latest()
            .find::<Callback>()
            .filter(callback::Model::STATUS.eq("open".to_owned()))
            .select((callback::Model::TENANT_ID,))
            .group_by(callback::Model::TENANT_ID)
            .all()
            .await?;
        for (tenant,) in tenants {
            let tenant = tenant.as_uuid();
            let id = autoxide_kernel::tenancy::TenantId::from_uuid(tenant);
            let context = match self.1.open_other_tenant(id, reason).await {
                Ok(context) => context,
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant, code = error.code(), "call-back sweep skipped a tenant");
                    continue;
                }
            };
            self.0.expire_callbacks(&context).await?;
        }
        Ok(())
    }
}

/// Những gì event cần biết về một yêu cầu — không số điện thoại.
pub(crate) fn callback_snapshot(row: &Callback) -> events::CallbackSnapshot {
    events::CallbackSnapshot {
        id: row.id,
        org_id: row.org_id,
        thread_id: row.thread_id,
        status: row.status.clone(),
        window_start: row.window_start,
        window_end: row.window_end,
        attempts: row.attempts,
    }
}

pub(crate) fn callback_not_found(id: Uuid) -> Error {
    Error::not_found(
        "conversations.callback_not_found",
        "There is no call-back request `{id}` you can see.",
    )
    .with_param("id", id)
}

pub(crate) fn callback_taken() -> Error {
    Error::new(
        ErrorKind::Conflict,
        "conversations.callback_taken",
        "Another agent is already handling this call-back request.",
    )
}

pub(crate) fn recording_notice_required() -> Error {
    Error::new(
        ErrorKind::Validation,
        "conversations.recording_notice_required",
        "Confirm you know the call is recorded (`recording_ack: true`) before calling.",
    )
}
