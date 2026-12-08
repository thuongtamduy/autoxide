//! Cuộc gọi: người mua gọi cửa hàng từ trình duyệt, phiên của nhân viên, dòng thời gian,
//! webhook của nhà cung cấp (ghi nguyên văn + job áp trạng thái, không lùi trạng thái), tin hệ thống
//! tóm tắt cuộc gọi đúng một lần.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Expr, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::phone::PhoneNumber;
use autoxide_kernel::unstable::voice::{
    BrowserSession, BrowserSessionRequest, CallStatus, SessionRole,
};
use serde::{Deserialize, Serialize};

use uuid::Uuid;

use super::callbacks::recording_notice_required;
use super::lines::{Line, voice_unavailable};
use crate::entity::{call, callback, voice_event, voice_line};
use crate::events::{self, Changed};
use crate::messages::NewMessage;
use crate::permissions::CALL;
use crate::service::{AuthorKind, CLOSED, ConversationsService, Thread, Viewer, audience, now};

pub(crate) type Call = call::Model;

pub(crate) const PROCESS_VOICE_EVENT: &str = "conversations.process_voice_event";

/// Câu mẫu dịch qua `text:<câu>` của `locales/vi.json`. Macro chỉ trả lại chuỗi; tên `answer_text!` là
/// dấu để `cargo xtask check` thấy câu và đòi bản dịch (như `shipping`).
macro_rules! answer_text {
    ($text:literal) => {
        $text
    };
}

/// Thông tin người mua cần trước khi gọi.
#[derive(Debug, Clone)]
pub(crate) struct VoiceInfo {
    pub available: bool,
    pub browser_calls: bool,
    pub callbacks: bool,
    pub recording: bool,
    pub recording_notice: Option<String>,
    pub line: Option<Line>,
}

/// Một thông báo đã đọc từ webhook, lưu trong `conversations_voice_events.notification`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredNotification {
    pub provider_call_id: String,
    pub call_id: Option<Uuid>,
    pub status: String,
    pub agent_identity: Option<String>,
    pub occurred_at: Timestamp,
    pub duration_seconds: Option<u32>,
    pub provider_recording_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ProcessVoiceEvent {
    pub event_id: Uuid,
}

impl Job for ProcessVoiceEvent {
    const KIND: &'static str = PROCESS_VOICE_EVENT;
}

pub(crate) struct ProcessEvents(pub std::sync::Arc<ConversationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ProcessEvents {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else {
            return Ok(());
        };
        let payload: ProcessVoiceEvent =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.process_voice_event(tenant, payload.event_id).await
    }
}

impl ConversationsService {
    /// Câu thông báo ghi âm theo ngôn ngữ `locale`.
    pub(crate) fn recording_notice(&self, locale: Option<&str>) -> String {
        let language = locale.and_then(Language::from_tag).unwrap_or(Language::Vi);
        // Câu dịch qua `text:` của module.
        self.parts.translations.describe(
            answer_text!(
                "This call is recorded to keep the quality of our service and to settle disputes."
            ),
            language,
        )
    }

    /// Thông tin gọi điện của cuộc `thread_id` cho người mua.
    pub(crate) async fn voice_info(
        &self,
        tenant: &TenantContext,
        customer: Uuid,
        thread_id: Uuid,
    ) -> Result<VoiceInfo, Error> {
        let thread = self.get(tenant, Viewer::Customer(customer), thread_id).await?;
        let line = self.line_of(tenant, thread.org_id).await?;
        let capabilities =
            line.as_ref().and_then(|line| self.provider(&line.provider)).map(|p| p.capabilities());
        let Some(capabilities) = capabilities else {
            return Ok(VoiceInfo {
                available: false,
                browser_calls: false,
                callbacks: false,
                recording: false,
                recording_notice: None,
                line: None,
            });
        };
        let recording = line.as_ref().is_some_and(|line| line.recording_enabled);
        Ok(VoiceInfo {
            available: true,
            browser_calls: capabilities.browser_calls,
            callbacks: capabilities.outbound,
            recording,
            recording_notice: recording.then(|| self.recording_notice(thread.locale.as_deref())),
            line,
        })
    }

    /// Người mua gọi cửa hàng từ trình duyệt: ghi cuộc gọi `inbound` `queued`, rồi NGOÀI transaction
    /// xin phiên WebRTC của nhà cung cấp.
    pub(crate) async fn start_call(
        &self,
        tenant: &TenantContext,
        customer: Uuid,
        thread_id: Uuid,
        recording_ack: bool,
    ) -> Result<(Call, BrowserSession), Error> {
        // Bản vừa commit: không gọi vào cuộc vừa đóng (bản sao trễ còn thấy mở).
        let thread = self.get_latest(tenant, Viewer::Customer(customer), thread_id).await?;
        if thread.status == CLOSED {
            return Err(crate::messages::thread_closed(thread_id));
        }
        let line = self.line_of(tenant, thread.org_id).await?.ok_or_else(voice_unavailable)?;
        let provider = self.provider(&line.provider).ok_or_else(voice_unavailable)?;
        if !provider.capabilities().browser_calls {
            return Err(voice_unavailable());
        }
        if line.recording_enabled && !recording_ack {
            return Err(recording_notice_required());
        }
        self.guard_customer(tenant, customer, OrgId::from_uuid(thread.org_id)).await?;
        self.count_call(tenant, customer).await?;
        let at = now();
        let id = Uuid::now_v7();
        let row = Call {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: thread.org_id,
            thread_id,
            callback_id: None,
            direction: "inbound".to_owned(),
            status: CallStatus::Queued.as_str().to_owned(),
            provider: line.provider.clone(),
            provider_call_id: None,
            agent_user_id: None,
            caller_user_id: Some(customer),
            started_at: Some(at),
            answered_at: None,
            ended_at: None,
            duration_seconds: None,
            recording_enabled: line.recording_enabled,
            recording_ack_at: line.recording_enabled.then_some(at),
            provider_recording_id: None,
            recording_ref: None,
            recording_expires_at: None,
            created_at: at,
            updated_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction.insert(row.clone()).exec().await?;
        self.record_call(&transaction, tenant, Actor::user(customer), &thread, None, &row).await?;
        transaction.commit().await?;
        let hotline = PhoneNumber::parse(&line.hotline, "84")
            .ok_or_else(|| Error::internal("the hotline is not E.164"))?;
        let request =
            BrowserSessionRequest::new(SessionRole::Customer, customer.to_string(), hotline)
                .call_id(Some(id))
                .recording_notice(
                    line.recording_enabled.then(|| self.recording_notice(thread.locale.as_deref())),
                );
        // Ngoài transaction ghi: gọi nhà cung cấp.
        match provider.browser_session(tenant.id(), &request).await {
            Ok(session) => Ok((row, session)),
            Err(error) => {
                self.advance(tenant, id, CallStatus::Failed, None, None, None, None, at).await?;
                Err(error)
            }
        }
    }

    /// Phiên WebRTC của nhân viên để nghe máy / gọi ra ở đường dây của nút `org`.
    pub(crate) async fn agent_session(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<BrowserSession, Error> {
        let target = OrgTarget::unowned(OrgId::from_uuid(org));
        principal.require_at(&tenant.db().read(), &CALL, target).await?;
        let line = self.line_of(tenant, org).await?.ok_or_else(voice_unavailable)?;
        let provider = self.provider(&line.provider).ok_or_else(voice_unavailable)?;
        let hotline = PhoneNumber::parse(&line.hotline, "84")
            .ok_or_else(|| Error::internal("the hotline is not E.164"))?;
        let request = BrowserSessionRequest::new(
            SessionRole::Agent,
            principal.user_id().to_string(),
            hotline,
        );
        provider.browser_session(tenant.id(), &request).await
    }

    /// Cuộc gọi `id`, đọc bản vừa commit: mọi chỗ gọi đọc lại ngay sau khi ghi (cuộc gọi vừa đặt, bản ghi vừa xoá) —
    /// bản sao trễ chưa có dòng thì trả 404 dù cuộc gọi đã đặt.
    pub(crate) async fn call(&self, tenant: &TenantContext, id: Uuid) -> Result<Call, Error> {
        tenant
            .db()
            .read_latest()
            .find::<Call>()
            .filter(call::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| call_not_found(id))
    }

    /// Cuộc gọi của cuộc trò chuyện `thread_id` (`conversations.call` ở nút của nó), mới trước.
    pub(crate) async fn calls_of(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        thread_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Call>, Error> {
        let thread = self.reload(tenant, thread_id).await?;
        self.require_call(tenant, principal, &thread).await?;
        // Một trang theo id (mới trước mặc định), keyset trong database (index
        // `conversations_calls_thread_page_idx`, m0009).
        tenant
            .db()
            .read()
            .find::<Call>()
            .filter(call::Model::THREAD_ID.eq(thread_id))
            .page(call::Model::ID, page)
            .await
    }

    /// `conversations.call` ở nút của cuộc trò chuyện; ngoài phạm vi → 404 như không có.
    pub(crate) async fn require_call(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        thread: &Thread,
    ) -> Result<(), Error> {
        let target = OrgTarget::owned(OrgId::from_uuid(thread.org_id), thread.assignee_user_id);
        let result = principal.require_at(&tenant.db().read(), &CALL, target).await;
        crate::service::hidden(result, thread.id)
    }

    /// Ghi event của một lần đổi cuộc gọi: `call_updated` (stream), và `call_ended` khi vừa tới trạng
    /// thái cuối. Không số điện thoại, không `recording_ref`.
    pub(crate) async fn record_call(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        thread: &Thread,
        before: Option<&Call>,
        after: &Call,
    ) -> Result<(), Error> {
        let subject = events::thread_subject(thread.id);
        let event = events::CallUpdated(Changed {
            before: before.map(call_snapshot),
            after: Some(call_snapshot(after)),
            audience: audience(thread),
        });
        self.parts.outbox.record(connection, tenant, actor, subject.clone(), &event).await?;
        let was_final = before.is_some_and(|row| is_final(&row.status));
        if is_final(&after.status) && !was_final {
            let ended = events::CallEnded(Changed::created(call_snapshot(after), Vec::new()));
            self.parts.outbox.record(connection, tenant, actor, subject, &ended).await?;
        }
        Ok(())
    }

    /// Đưa cuộc gọi `call_id` tới `status` (không lùi; trạng thái cuối không đổi nữa). Tới trạng thái
    /// cuối: đúng một tin hệ thống tóm tắt, yêu cầu gọi lại đổi theo, xếp job tải bản ghi.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn advance(
        &self,
        tenant: &TenantContext,
        call_id: Uuid,
        status: CallStatus,
        provider_call_id: Option<String>,
        agent_identity: Option<String>,
        duration_seconds: Option<u32>,
        provider_recording_id: Option<String>,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let Some(before) = transaction
            .find::<Call>()
            .for_update()
            .filter(call::Model::ID.eq(call_id))
            .one()
            .await?
        else {
            transaction.rollback().await?;
            return Ok(false);
        };
        let current = CallStatus::parse(&before.status).unwrap_or(CallStatus::Queued);
        if current.is_final() || status.rank() <= current.rank() {
            transaction.rollback().await?;
            return Ok(false);
        }
        // Chỉ ghi cột được đổi (như `ActiveModel` trước đây).
        let mut row = transaction
            .update::<Call>()
            .set(call::Model::STATUS, status.as_str().to_owned())
            .set(call::Model::UPDATED_AT, now())
            .filter(call::Model::ID.eq(call_id));
        if before.provider_call_id.is_none()
            && let Some(id) = provider_call_id
        {
            row = row.set(call::Model::PROVIDER_CALL_ID, Some(id));
        }
        if let Some(agent) = agent_identity.as_deref().and_then(|raw| raw.parse::<Uuid>().ok())
            && before.direction == "inbound"
        {
            row = row.set(call::Model::AGENT_USER_ID, Some(agent));
        }
        if status == CallStatus::InProgress {
            row = row.set(call::Model::ANSWERED_AT, Some(at));
        }
        if status.is_final() {
            row = row.set(call::Model::ENDED_AT, Some(at)).set(
                call::Model::DURATION_SECONDS,
                duration_seconds.map(|seconds| i32::try_from(seconds).unwrap_or(i32::MAX)),
            );
            if before.recording_enabled {
                row = row.set(call::Model::PROVIDER_RECORDING_ID, provider_recording_id.clone());
            }
        }
        let after =
            row.returning().await?.into_iter().next().ok_or_else(|| call_not_found(call_id))?;
        let thread = transaction
            .find::<Thread>()
            .filter(crate::entity::thread::Model::ID.eq(after.thread_id))
            .one()
            .await?
            .ok_or_else(|| crate::service::not_found(after.thread_id))?;
        if status.is_final() {
            self.summarize(&transaction, tenant, &thread, &after).await?;
            if let Some(callback_id) = after.callback_id {
                let (next, attempt) = match status {
                    CallStatus::Completed => ("done", 0),
                    CallStatus::NoAnswer | CallStatus::Busy => ("open", 1),
                    _ => ("open", 0),
                };
                let open_key = (next == "open").then(|| after.thread_id.to_string());
                transaction
                    .update::<callback::Model>()
                    .set(callback::Model::STATUS, next.to_owned())
                    .set(callback::Model::OPEN_KEY, open_key)
                    .set_expr(
                        callback::Model::ATTEMPTS,
                        callback::Model::ATTEMPTS.expr() + Expr::value(attempt),
                    )
                    .set(callback::Model::UPDATED_AT, now())
                    .filter(callback::Model::ID.eq(callback_id))
                    .filter(callback::Model::STATUS.eq("calling".to_owned()))
                    .exec()
                    .await?;
            }
            if after.recording_enabled && after.provider_recording_id.is_some() {
                let job = super::recordings::FetchRecording { call_id };
                let options = EnqueueOptions::default().unique_key(format!("recording:{call_id}"));
                self.parts.jobs.enqueue(&transaction, tenant, &job, options).await?;
            }
        }
        self.record_call(&transaction, tenant, Actor::system(), &thread, Some(&before), &after)
            .await?;
        transaction.commit().await?;
        tracing::info!(call_id = %call_id, status = status.as_str(), "call status changed");
        Ok(true)
    }

    /// Tin hệ thống tóm tắt cuộc gọi (`client_id = call:<id>`: nhận lại webhook không thêm tin thứ hai).
    async fn summarize(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        thread: &Thread,
        row: &Call,
    ) -> Result<(), Error> {
        let language =
            thread.locale.as_deref().and_then(Language::from_tag).unwrap_or(Language::Vi);
        let duration = row.duration_seconds.unwrap_or(0).to_string();
        let body = self.parts.translations.describe_with(
            answer_text!("Call ({direction}): {outcome}, {duration} seconds."),
            &[("direction", &row.direction), ("outcome", &row.status), ("duration", &duration)],
            language,
        );
        let new = NewMessage {
            body: String::new(),
            client_id: format!("call:{}", row.id),
            media_ids: Vec::new(),
        };
        let at = row.ended_at.unwrap_or_else(now);
        let inserted = self
            .insert_row(
                connection,
                tenant,
                thread,
                AuthorKind::System,
                None,
                body,
                &new,
                false,
                Some(row.id),
                at,
            )
            .await?;
        if let Some(message) = inserted {
            let event = events::MessageCreated(Changed::created(
                crate::service::message_snapshot(&message, thread.org_id),
                audience(thread),
            ));
            let subject = events::thread_subject(thread.id);
            self.parts.outbox.record(connection, tenant, Actor::system(), subject, &event).await?;
        }
        Ok(())
    }

    /// Nhận webhook của nhà cung cấp `provider` cho đường dây có token `token`: kiểm chữ ký (sai →
    /// 401, không lưu), rồi MỘT transaction ghi nguyên văn từng thông báo (trùng thì bỏ) và xếp job.
    pub(crate) async fn receive_voice_webhook(
        &self,
        tenant: &TenantContext,
        provider_name: &str,
        token: &str,
        headers: &autoxide_kernel::http::Headers,
        body: &[u8],
    ) -> Result<usize, Error> {
        if body.len() > self.config.voice_webhook_max_bytes {
            return Err(Error::new(
                autoxide_kernel::error::ErrorKind::PayloadTooLarge,
                "conversations.voice_webhook_too_large",
                "The notification is larger than {max} bytes.",
            )
            .with_param("max", self.config.voice_webhook_max_bytes));
        }
        // Bản vừa commit: token vừa xoay thì token cũ bị từ chối ngay, đường dây vừa tạo nhận webhook ngay.
        let line = tenant
            .db()
            .read_latest()
            .find::<Line>()
            .filter(voice_line::Model::LINE_TOKEN_HASH.eq(sha256(token)))
            .filter(voice_line::Model::PROVIDER.eq(provider_name.to_owned()))
            .one()
            .await?;
        let (Some(_line), Some(provider)) = (line, self.provider(provider_name)) else {
            return Err(voice_unavailable());
        };
        let notifications = match provider.verify_webhook(tenant.id(), headers, body) {
            Ok(notifications) => notifications,
            Err(error) => {
                let label = if self.provider(provider_name).is_some() {
                    provider.provider()
                } else {
                    "unknown"
                };
                metrics::counter!("conversations_voice_webhook_rejected_total", "provider" => label).increment(1);
                tracing::warn!(provider = label, "voice webhook rejected: bad signature");
                return Err(error);
            }
        };
        let raw = String::from_utf8_lossy(body).into_owned();
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let mut stored = 0;
        for notification in notifications {
            let id = Uuid::now_v7();
            let parsed = StoredNotification {
                provider_call_id: notification.provider_call_id.clone(),
                call_id: notification.call_id,
                status: notification.status.as_str().to_owned(),
                agent_identity: notification.agent_identity.clone(),
                occurred_at: notification.occurred_at,
                duration_seconds: notification.duration_seconds,
                provider_recording_id: notification.provider_recording_id.clone(),
            };
            let row = voice_event::Model {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                provider: provider_name.to_owned(),
                provider_event_id: notification.provider_event_id.clone(),
                call_id: notification.call_id,
                notification: serde_json::to_string(&parsed).map_err(Error::internal)?,
                body: raw.clone(),
                status: "received".to_owned(),
                received_at: at,
            };
            let inserted = transaction
                .insert(row)
                .on_conflict_do_nothing([
                    voice_event::Model::TENANT_ID.key(),
                    voice_event::Model::PROVIDER.key(),
                    voice_event::Model::PROVIDER_EVENT_ID.key(),
                ])
                .exec()
                .await?;
            if inserted == 0 {
                continue;
            }
            stored += 1;
            let options = EnqueueOptions::default()
                .unique_key(format!("voice:{provider_name}:{}", notification.provider_event_id));
            self.parts
                .jobs
                .enqueue(&transaction, tenant, &ProcessVoiceEvent { event_id: id }, options)
                .await?;
        }
        transaction.commit().await?;
        Ok(stored)
    }

    /// Job: áp một thông báo đã lưu. Chạy lại không sao.
    pub(crate) async fn process_voice_event(
        &self,
        tenant: &TenantContext,
        event_id: Uuid,
    ) -> Result<(), Error> {
        // Bản vừa commit: thông báo vừa lưu (bản sao trễ chưa có) thì job tưởng hết việc, thông báo không bao giờ được áp.
        let read = tenant.db().read_latest();
        let Some(row) = read
            .find::<voice_event::Model>()
            .filter(voice_event::Model::ID.eq(event_id))
            .one()
            .await?
        else {
            return Ok(());
        };
        if row.status == "processed" {
            return Ok(());
        }
        let parsed: StoredNotification =
            serde_json::from_str(&row.notification).map_err(Error::internal)?;
        // Ghép cuộc gọi bằng mã phía mình; không có thì bằng mã của nhà cung cấp — không bao giờ bằng số.
        let call = match parsed.call_id {
            Some(id) => read.find::<Call>().filter(call::Model::ID.eq(id)).one().await?,
            None => {
                read.find::<Call>()
                    .filter(call::Model::PROVIDER.eq(row.provider.clone()))
                    .filter(call::Model::PROVIDER_CALL_ID.eq(Some(parsed.provider_call_id.clone())))
                    .one()
                    .await?
            }
        };
        let outcome = match (call, CallStatus::parse(&parsed.status)) {
            (Some(call), Some(status)) => self
                .advance(
                    tenant,
                    call.id,
                    status,
                    Some(parsed.provider_call_id.clone()),
                    parsed.agent_identity.clone(),
                    parsed.duration_seconds,
                    parsed.provider_recording_id.clone(),
                    parsed.occurred_at,
                )
                .await
                .map(|_| ()),
            _ => Ok(()),
        };
        let status = if outcome.is_ok() { "processed" } else { "failed" };
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<voice_event::Model>()
            .set(voice_event::Model::STATUS, status.to_owned())
            .filter(voice_event::Model::ID.eq(event_id))
            .exec()
            .await?;
        transaction.commit().await?;
        outcome
    }
}

pub(crate) fn is_final(status: &str) -> bool {
    CallStatus::parse(status).is_some_and(CallStatus::is_final)
}

/// Những gì event cần biết về một cuộc gọi — không số điện thoại, không khoá bản ghi.
pub(crate) fn call_snapshot(row: &Call) -> events::CallSnapshot {
    events::CallSnapshot {
        id: row.id,
        thread_id: row.thread_id,
        org_id: row.org_id,
        callback_id: row.callback_id,
        direction: row.direction.clone(),
        status: row.status.clone(),
        agent_user_id: row.agent_user_id,
        duration_seconds: row.duration_seconds,
        recording_enabled: row.recording_enabled,
        recorded: row.recording_ref.is_some() || row.provider_recording_id.is_some(),
    }
}

pub(crate) fn call_not_found(id: Uuid) -> Error {
    Error::not_found("conversations.call_not_found", "There is no call `{id}` you can see.")
        .with_param("id", id)
}
