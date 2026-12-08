//! Bản ghi âm (ghi âm tắt mặc định): job tải về từ nhà cung cấp → lưu vào `Storage` của khách
//! (riêng tư, khoá `conversations/recordings/<call_id>`) → xoá ở nhà cung cấp; nghe (ghi event mỗi lần
//! mở), xoá theo yêu cầu chủ thể, xoá khi quá hạn lưu và khi tài khoản bị xoá.

use autoxide_kernel::time::{Duration, Timestamp};
use std::sync::Arc;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::unstable::storage::{Storage, StoredFile, TenantStorage};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::calls::{Call, call_not_found};
use crate::cross_tenant::PURGE_RECORDINGS as SWEEP;
use crate::entity::{call, callback, thread};
use crate::events::{self, Changed};
use crate::permissions::{RECORDINGS_READ, VOICE_MANAGE};
use crate::service::{ConversationsService, now};

pub(crate) const FETCH_RECORDING: &str = "conversations.fetch_recording";
pub(crate) const PURGE_RECORDINGS: &str = "conversations.purge_recordings";

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FetchRecording {
    pub call_id: Uuid,
}

impl Job for FetchRecording {
    const KIND: &'static str = FETCH_RECORDING;
}

pub(crate) struct Fetcher(pub Arc<ConversationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Fetcher {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else {
            return Ok(());
        };
        let payload: FetchRecording =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.fetch_recording(tenant, payload.call_id).await
    }
}

/// Job mỗi ngày: xoá bản ghi quá hạn của mọi khách trên database của job.
pub(crate) struct Purger(pub Arc<ConversationsService>, pub TenantDirectory);

#[autoxide_kernel::async_trait]
impl JobHandler for Purger {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let days = Some(self.0.config.recording_retention_days);
        purge_expired(&RecordingEraser::Service(&self.0), &self.1, job, days).await
    }
}

/// Job `conversations.purge_recordings` khi module đang tắt (chế độ nghỉ, bước 70 P9;
/// `DormantContext::retention_job`): cùng việc với lúc bật, xoá bằng kho dùng chung (đọc lúc chạy) và bộ nối thoại
/// của module đang bật; không ghi event.
pub(crate) struct DormantPurger {
    pub tenants: TenantDirectory,
    pub voice: Vec<Arc<dyn autoxide_kernel::unstable::voice::VoiceProvider>>,
    /// `AUTOXIDE_CONVERSATIONS_RECORDING_RETENTION_DAYS` (thiếu cấu hình: chỉ bản ghi đã có hạn lưu).
    pub retention_days: Option<u32>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for DormantPurger {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let storage = self.tenants.shared_file_store(&SWEEP)?;
        let eraser = RecordingEraser::Dormant { storage, voice: &self.voice };
        purge_expired(&eraser, &self.tenants, job, self.retention_days).await
    }
}

/// Xoá bản ghi quá hạn của mọi khách trên database của `job`.
async fn purge_expired(
    eraser: &RecordingEraser<'_>,
    tenants: &TenantDirectory,
    job: &JobContext,
    retention_days: Option<u32>,
) -> Result<(), Error> {
    let at = now();
    // tenant-scope: lịch chạy một lần cho cả database, tìm khách có bản ghi quá hạn; mỗi khách sau đó xử lý qua
    // `TenantContext` của đúng khách. `read_latest()`: bản sao đọc trễ có thể bỏ sót khách, job tưởng hết việc.
    let due: Vec<(TenantKey,)> = job
        .sweep_all_tenants(&SWEEP)?
        .read_latest()
        .find::<Call>()
        .filter(expired(at, retention_days))
        .select((call::Model::TENANT_ID,))
        .group_by(call::Model::TENANT_ID)
        .all()
        .await?;
    // Một khách lỗi (vd bộ nối nhà cung cấp đang tắt) không chặn các khách sau trên cùng database; báo lỗi đầu
    // tiên ở cuối để job được thử lại.
    let mut failed = None;
    for (id,) in due {
        let id = id.as_uuid();
        let tenant = match tenants.open_other_tenant(TenantId::from_uuid(id), &SWEEP).await {
            Ok(tenant) => tenant,
            Err(error) => {
                tracing::warn!(tenant_id = %id, code = error.code(), "recording purge skipped a tenant");
                continue;
            }
        };
        if let Err(error) = purge_recordings(eraser, &tenant, at, retention_days).await {
            tracing::warn!(tenant_id = %id, code = error.code(), "recording purge failed for a tenant");
            failed.get_or_insert(error);
        }
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Bản ghi quá hạn lưu lúc `at`: hạn đã ghi (`recording_expires_at`) đã qua; hay còn ở nhà cung cấp mà chưa có hạn
/// (job tải về chưa chạy — module tắt giữa chừng, hay job chết) và cuộc gọi kết thúc quá `retention_days` ngày.
fn expired(at: Timestamp, retention_days: Option<u32>) -> Cond<Call> {
    let due = Cond::any().with(call::Model::RECORDING_EXPIRES_AT.lt(Some(at)));
    match retention_days {
        Some(days) => due.with(
            Cond::all()
                .with(call::Model::RECORDING_EXPIRES_AT.is_null())
                .with(call::Model::PROVIDER_RECORDING_ID.is_not_null())
                .with(
                    call::Model::ENDED_AT.lt(Some(at - Duration::from_hours(24 * i64::from(days)))),
                ),
        ),
        None => due,
    }
}

/// Xoá mọi bản ghi quá hạn lưu của khách `tenant`; trả số đã xoá.
async fn purge_recordings(
    eraser: &RecordingEraser<'_>,
    tenant: &TenantContext,
    at: Timestamp,
    retention_days: Option<u32>,
) -> Result<u64, Error> {
    // `read_latest()`: danh sách dẫn tới lần xoá; bản sao đọc trễ có thể trả dòng vừa được tải về hay vừa xoá.
    let expired =
        tenant.db().read_latest().find::<Call>().filter(expired(at, retention_days)).all().await?;
    // Một bản ghi không xoá được (vd bộ nối nhà cung cấp đang tắt) không chặn các bản ghi khác; báo lỗi đầu tiên
    // ở cuối để job được thử lại.
    let mut count = 0;
    let mut failed = None;
    for row in expired {
        match eraser.purge(tenant, &row).await {
            Ok(true) => count += 1,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(call_id = %row.id, code = error.code(), "call recording purge failed");
                failed.get_or_insert(error);
            }
        }
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(count),
    }
}

/// Không có nơi lưu file (module `files` và `AUTOXIDE_FILES_*`): không lưu, không xoá được bản ghi trong kho.
fn storage_unavailable() -> Error {
    Error::unavailable(
        "conversations.storage_unavailable",
        "Call recordings cannot be stored: module `files` is not installed.",
    )
}

fn key_of(call_id: Uuid) -> String {
    format!("conversations/recordings/{call_id}")
}

impl ConversationsService {
    fn store(&self, tenant: &TenantContext) -> Result<TenantStorage, Error> {
        let storage = self.parts.storage.clone().ok_or_else(storage_unavailable)?;
        Ok(TenantStorage::new(storage, tenant))
    }

    /// Tải bản ghi của cuộc gọi `call_id` về `Storage` rồi xoá ở nhà cung cấp. Chạy lại không sao.
    pub(crate) async fn fetch_recording(
        &self,
        tenant: &TenantContext,
        call_id: Uuid,
    ) -> Result<(), Error> {
        // Bản vừa commit: job quyết "hết việc" theo dòng này — bản sao trễ chưa có mã bản ghi (webhook vừa ghi) thì bản
        // ghi không bao giờ được tải về.
        let row = tenant
            .db()
            .read_latest()
            .find::<Call>()
            .filter(call::Model::ID.eq(call_id))
            .one()
            .await?
            .ok_or_else(|| call_not_found(call_id))?;
        let Some(provider_id) = row.provider_recording_id.clone() else {
            return Ok(());
        };
        // Không có bản sao trong nơi lưu mà đã có hạn lưu: bản sao đã bị xoá khi tài khoản bị xoá lúc bộ nối tắt
        // (`defer_provider_copy`) — không tải lại dữ liệu của tài khoản đã xoá; job dọn theo hạn xoá ở nhà cung cấp.
        if row.recording_ref.is_none() && row.recording_expires_at.is_some() {
            return Ok(());
        }
        let provider = self.provider(&row.provider).ok_or_else(super::lines::voice_unavailable)?;
        if row.recording_ref.is_none() {
            // Cuộc trò chuyện đã mất người mua (tài khoản bị xoá khi cuộc gọi còn đang diễn ra) hay đã bị xoá theo hạn
            // lưu: không tải bản ghi về — xoá ở nhà cung cấp và bỏ dấu vết.
            let owner = tenant
                .db()
                .read_latest()
                .find::<thread::Model>()
                .filter(thread::Model::ID.eq(row.thread_id))
                .one()
                .await?
                .and_then(|thread| thread.customer_user_id);
            if owner.is_none() {
                provider.delete_recording(tenant.id(), &provider_id).await?;
                let transaction = tenant.db().begin_write().await?;
                clear_recording(&transaction, call_id).await?;
                return transaction.commit().await;
            }
            // Ngoài transaction ghi: tải từ nhà cung cấp, ghi vào nơi lưu.
            let content = provider.fetch_recording(tenant.id(), &provider_id).await?;
            let key = key_of(call_id);
            let store = self.store(tenant)?;
            store.put(&key, content).await?;
            #[cfg(test)]
            crate::pause::point().await;
            let ended = row.ended_at.unwrap_or_else(now);
            let expires = ended
                + Duration::from_hours(24 * (i64::from(self.config.recording_retention_days)));
            let transaction = tenant.db().begin_write().await?;
            // Chỉ khi dòng vẫn chờ tải đúng bản ghi này: tài khoản bị xoá giữa lúc tải và lúc ghi (bản ghi đã bị xoá ở
            // nhà cung cấp, cột đã dọn) thì không gắn bản vừa tải vào dòng — xoá nó khỏi nơi lưu.
            let stored = transaction
                .update::<Call>()
                .set(call::Model::RECORDING_REF, Some(key.clone()))
                .set(call::Model::RECORDING_EXPIRES_AT, Some(expires))
                .set(call::Model::UPDATED_AT, now())
                .filter(call::Model::ID.eq(call_id))
                .filter(call::Model::PROVIDER_RECORDING_ID.eq(Some(provider_id.clone())))
                .filter(call::Model::RECORDING_REF.is_null())
                .exec()
                .await?;
            transaction.commit().await?;
            if stored == 0 {
                store.delete(&key).await?;
                return Ok(());
            }
        }
        // Đã lưu về: xoá ở nhà cung cấp (xoá lại cái đã xoá vẫn thành công).
        provider.delete_recording(tenant.id(), &provider_id).await?;
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Call>()
            .set(call::Model::PROVIDER_RECORDING_ID, None)
            .filter(call::Model::ID.eq(call_id))
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Mở bản ghi của cuộc gọi `call_id` (`conversations.recordings.read`); ghi event mỗi lần mở.
    pub(crate) async fn open_recording(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        call_id: Uuid,
    ) -> Result<StoredFile, Error> {
        let row = self.scoped_call(tenant, principal, call_id, &RECORDINGS_READ).await?;
        let key = row.recording_ref.clone().ok_or_else(|| recording_not_found(call_id))?;
        let file =
            self.store(tenant)?.get(&key).await?.ok_or_else(|| recording_not_found(call_id))?;
        let transaction = tenant.db().begin_write().await?;
        let event = events::RecordingOpened(Changed::created(
            events::RecordingSnapshot { call_id, org_id: row.org_id, thread_id: row.thread_id },
            Vec::new(),
        ));
        let subject = events::thread_subject(row.thread_id);
        self.parts
            .outbox
            .record(&transaction, tenant, Actor::from(principal), subject, &event)
            .await?;
        transaction.commit().await?;
        Ok(file)
    }

    /// Xoá bản ghi theo yêu cầu (`conversations.voice.manage`).
    pub(crate) async fn delete_recording(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        call_id: Uuid,
    ) -> Result<Call, Error> {
        let row = self.scoped_call(tenant, principal, call_id, &VOICE_MANAGE).await?;
        // Thấy được (không thì 404 ở trên) nhưng xoá là ghi: luật ghi.
        let target = call_target(&row);
        principal.require_write_at_unlocked(&tenant.db().read(), &VOICE_MANAGE, target).await?;
        self.erase_recording(tenant, Actor::from(principal), &row, "request").await?;
        // Cuộc trò chuyện đã bị xoá theo hạn lưu thì dòng đi cùng bản ghi (`clear_recording`): trả dòng đã xoá dấu vết.
        match self.call(tenant, call_id).await {
            Ok(call) => Ok(call),
            Err(_) => Ok(Call {
                recording_ref: None,
                provider_recording_id: None,
                recording_expires_at: None,
                ..row
            }),
        }
    }

    async fn scoped_call(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        call_id: Uuid,
        permission: &autoxide_kernel::access::ScopedPermission,
    ) -> Result<Call, Error> {
        // Bản vừa commit: quyền xét theo nhân viên của cuộc gọi; xoá bản ghi là ghi.
        let row = tenant
            .db()
            .read_latest()
            .find::<Call>()
            .filter(call::Model::ID.eq(call_id))
            .one()
            .await?
            .ok_or_else(|| call_not_found(call_id))?;
        let target = call_target(&row);
        principal.require_at(&tenant.db().read(), permission, target).await.map_err(|error| {
            if error.code() == "org_out_of_scope" { call_not_found(call_id) } else { error }
        })?;
        Ok(row)
    }

    /// Xoá bản ghi của `row` ở nơi lưu và ở nhà cung cấp; ghi event. Không có bản ghi thì thôi.
    async fn erase_recording(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        row: &Call,
        reason: &str,
    ) -> Result<bool, Error> {
        if row.recording_ref.is_none() && row.provider_recording_id.is_none() {
            return Ok(false);
        }
        // Còn bản ghi ở nhà cung cấp mà bộ nối của nhà cung cấp đó không bật: báo lỗi trước khi đụng tới gì, để
        // `provider_recording_id` còn nguyên và lần sau (job thử lại) xoá được — không xoá dấu vết khi bản ghi còn
        // nằm ở nhà cung cấp. Xoá tài khoản không đi đường này khi bộ nối
        // tắt: xem `RecordingEraser::erase`.
        let provider = match &row.provider_recording_id {
            Some(id) => Some((
                id,
                self.provider(&row.provider).ok_or_else(|| provider_unavailable(&row.provider))?,
            )),
            None => None,
        };
        if let Some(key) = &row.recording_ref {
            self.store(tenant)?.delete(key).await?;
        }
        if let Some((id, provider)) = provider {
            provider.delete_recording(tenant.id(), id).await?;
        }
        let transaction = tenant.db().begin_write().await?;
        clear_recording(&transaction, row.id).await?;
        let event = events::RecordingDeleted(Changed::created(
            events::RecordingDeletedSnapshot {
                call_id: row.id,
                org_id: row.org_id,
                thread_id: row.thread_id,
                reason: reason.to_owned(),
            },
            Vec::new(),
        ));
        let subject = events::thread_subject(row.thread_id);
        self.parts.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Xoá mọi bản ghi quá hạn lưu của khách `tenant`; trả số đã xoá (test gọi thẳng, job đi qua `purge_expired`).
    #[cfg(test)]
    pub(crate) async fn purge_recordings(
        &self,
        tenant: &TenantContext,
        at: Timestamp,
    ) -> Result<u64, Error> {
        let days = Some(self.config.recording_retention_days);
        purge_recordings(&RecordingEraser::Service(self), tenant, at, days).await
    }
}

/// Bộ nối của nhà cung cấp thoại `provider` không bật nên chưa xoá được bản ghi ở đó.
fn provider_unavailable(provider: &str) -> Error {
    Error::unavailable(
        "conversations.voice_provider_unavailable",
        "The call recording is still kept by the voice provider `{provider}`, whose connector is not on: \
         turn the connector on so the recording can be deleted there.",
    )
    .with_param("provider", provider)
}

/// Ai xoá bản ghi cuộc gọi khi tài khoản bị xoá: service (module đang bật, ghi cả event), hay phần "nghỉ" của
/// module đang tắt (bước 70 P9) với kho dùng chung và bộ nối thoại của module đang bật.
pub(crate) enum RecordingEraser<'a> {
    Service(&'a ConversationsService),
    Dormant {
        storage: Option<Arc<dyn Storage>>,
        voice: &'a [Arc<dyn autoxide_kernel::unstable::voice::VoiceProvider>],
    },
}

impl RecordingEraser<'_> {
    /// Xoá bản ghi của `row` khi tài khoản bị xoá. Bộ nối của nhà cung cấp giữ bản ghi không bật thì không báo
    /// lỗi cho event (lỗi chặn event ở mọi module đăng ký sau, xem `dispatcher.rs`): xoá bản sao trong nơi lưu, giữ
    /// `provider_recording_id`, đưa hạn lưu về bây giờ để job dọn theo hạn xoá nốt ở nhà cung cấp và báo lỗi (thử
    /// lại, rồi `jobs_dead`) tới khi bộ nối bật lại.
    async fn erase(&self, tenant: &TenantContext, row: &Call) -> Result<(), Error> {
        if row.recording_ref.is_none() && row.provider_recording_id.is_none() {
            return Ok(());
        }
        match self {
            RecordingEraser::Service(service) => {
                if row.provider_recording_id.is_some() && service.provider(&row.provider).is_none()
                {
                    let storage = match row.recording_ref {
                        Some(_) => Some(service.store(tenant)?),
                        None => None,
                    };
                    return defer_provider_copy(tenant, storage, row).await;
                }
                service.erase_recording(tenant, Actor::system(), row, "account_deleted").await?;
            }
            RecordingEraser::Dormant { storage, voice } => {
                erase_dormant(storage, voice, tenant, row, true).await?;
            }
        }
        Ok(())
    }

    /// Xoá bản ghi của `row` đã quá hạn lưu (job dọn theo hạn); trả `false` khi không còn gì để xoá. Bộ nối của nhà
    /// cung cấp giữ bản ghi không bật thì báo lỗi trước khi đụng tới gì: job thử lại tới khi bộ nối bật lại.
    pub(crate) async fn purge(&self, tenant: &TenantContext, row: &Call) -> Result<bool, Error> {
        match self {
            RecordingEraser::Service(service) => {
                service.erase_recording(tenant, Actor::system(), row, "retention").await
            }
            RecordingEraser::Dormant { storage, voice } => {
                erase_dormant(storage, voice, tenant, row, false).await
            }
        }
    }
}

/// Xoá bản ghi của `row` khi module đang tắt: kho dùng chung và bộ nối thoại của module đang bật; trả `false` khi
/// không còn gì để xoá. Thiếu kho mà còn bản sao thì báo lỗi (event hay job được thử lại, không báo xong khi bản
/// sao còn nằm lại). Thiếu bộ nối của nhà cung cấp: `defer` (xoá tài khoản) thì để job dọn theo hạn xoá nốt
/// (`defer_provider_copy`), không thì báo lỗi trước khi đụng tới gì. Không ghi event `recording_deleted`: không ai
/// giao event của module đang tắt.
async fn erase_dormant(
    storage: &Option<Arc<dyn Storage>>,
    voice: &[Arc<dyn autoxide_kernel::unstable::voice::VoiceProvider>],
    tenant: &TenantContext,
    row: &Call,
    defer: bool,
) -> Result<bool, Error> {
    if row.recording_ref.is_none() && row.provider_recording_id.is_none() {
        return Ok(false);
    }
    let storage = match row.recording_ref {
        Some(_) => {
            // Kho riêng của placement trước (`TenantStorage::new` cũng chọn nó), không thì kho chung.
            let storage = tenant
                .own_storage()
                .cloned()
                .or_else(|| storage.clone())
                .ok_or_else(storage_unavailable)?;
            Some(TenantStorage::new(storage, tenant))
        }
        None => None,
    };
    let provider = match &row.provider_recording_id {
        Some(id) => match voice.iter().find(|found| found.provider() == row.provider) {
            Some(provider) => Some((id, provider)),
            None if defer => {
                return defer_provider_copy(tenant, storage, row).await.map(|()| false);
            }
            None => return Err(provider_unavailable(&row.provider)),
        },
        None => None,
    };
    if let (Some(key), Some(storage)) = (&row.recording_ref, &storage) {
        storage.delete(key).await?;
    }
    if let Some((id, provider)) = provider {
        provider.delete_recording(tenant.id(), id).await?;
    }
    let transaction = tenant.db().begin_write().await?;
    clear_recording(&transaction, row.id).await?;
    transaction.commit().await?;
    Ok(true)
}

/// Tài khoản bị xoá mà bộ nối của nhà cung cấp giữ bản ghi của `row` không bật: xoá bản sao trong nơi lưu (nội
/// dung trước, cột sau), giữ `provider_recording_id`, hạn lưu thành bây giờ (hạn sớm hơn thì giữ) để job dọn theo
/// hạn xoá ở nhà cung cấp khi bộ nối bật lại. Không ghi event `recording_deleted`: bản ghi chưa xoá xong — job dọn
/// ghi khi xoá xong.
async fn defer_provider_copy(
    tenant: &TenantContext,
    storage: Option<TenantStorage>,
    row: &Call,
) -> Result<(), Error> {
    if let (Some(key), Some(storage)) = (&row.recording_ref, &storage) {
        storage.delete(key).await?;
    }
    let at = now();
    let expires = row.recording_expires_at.map_or(at, |expires| expires.min(at));
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<Call>()
        .set(call::Model::RECORDING_REF, None)
        .set(call::Model::RECORDING_EXPIRES_AT, Some(expires))
        .set(call::Model::UPDATED_AT, at)
        .filter(call::Model::ID.eq(row.id))
        .exec()
        .await?;
    transaction.commit().await?;
    tracing::warn!(
        tenant_id = %tenant.id(),
        call_id = %row.id,
        provider = %row.provider,
        "call recording of a deleted account is still kept by a voice provider whose connector is not on: \
         left to the retention purge"
    );
    Ok(())
}

/// Tài khoản `user` bị xoá: xoá bản ghi các cuộc gọi của người đó (nội dung trước, cột sau: lỗi thì trả lỗi khi
/// dòng còn nguyên; bộ nối nhà cung cấp tắt thì để job dọn theo hạn, xem `RecordingEraser::erase`), xoá số trong yêu
/// cầu gọi lại.
pub(crate) async fn forget_calls(
    eraser: &RecordingEraser<'_>,
    tenant: &TenantContext,
    user: Uuid,
    threads: &[Uuid],
) -> Result<(), Error> {
    // Bản vừa commit: cuộc gọi vừa kết thúc, mã bản ghi / bản sao vừa ghi (bản sao trễ chưa có) vẫn phải bị xoá —
    // không thì bản ghi âm của người đã xoá tài khoản nằm lại ở nơi lưu hay nhà cung cấp.
    let calls = tenant
        .db()
        .read_latest()
        .find::<Call>()
        .filter(
            Cond::any()
                .with(call::Model::CALLER_USER_ID.eq(Some(user)))
                .with(call::Model::THREAD_ID.is_in(threads.to_vec())),
        )
        .all()
        .await?;
    for row in calls {
        eraser.erase(tenant, &row).await?;
    }
    let at = now();
    let transaction = tenant.db().begin_write().await?;
    // Yêu cầu còn mở của người đó: huỷ (không ai gọi tới số đã xoá).
    transaction
        .update::<callback::Model>()
        .set(callback::Model::STATUS, "cancelled".to_owned())
        .filter(callback::Model::REQUESTER_USER_ID.eq(Some(user)))
        .filter(callback::Model::STATUS.is_in(["open".to_owned(), "calling".to_owned()]))
        .exec()
        .await?;
    transaction
        .update::<callback::Model>()
        .set(callback::Model::PHONE_SEALED, None)
        .set(callback::Model::PHONE_MASKED, String::new())
        .set(callback::Model::REQUESTER_USER_ID, None)
        .set(callback::Model::OPEN_KEY, None)
        .set(callback::Model::UPDATED_AT, at)
        .filter(callback::Model::REQUESTER_USER_ID.eq(Some(user)))
        .exec()
        .await?;
    transaction
        .update::<Call>()
        .set(call::Model::CALLER_USER_ID, None)
        .filter(call::Model::CALLER_USER_ID.eq(Some(user)))
        .exec()
        .await?;
    transaction.commit().await
}

/// Bỏ mọi dấu vết bản ghi của cuộc gọi `id` (nơi lưu, nhà cung cấp, hạn lưu) trong `transaction`.
async fn clear_recording(
    transaction: &autoxide_kernel::db::TenantTx,
    id: Uuid,
) -> Result<(), Error> {
    transaction
        .update::<Call>()
        .set(call::Model::RECORDING_REF, None)
        .set(call::Model::PROVIDER_RECORDING_ID, None)
        .set(call::Model::RECORDING_EXPIRES_AT, None)
        .set(call::Model::UPDATED_AT, now())
        .filter(call::Model::ID.eq(id))
        .exec()
        .await?;
    // Cuộc trò chuyện của cuộc gọi đã bị xoá theo hạn lưu (`privacy::purge` để dòng lại chờ xoá bản ghi): dòng đi theo.
    let threads = transaction.sub(thread::Model::ID);
    transaction
        .delete::<Call>()
        .filter(call::Model::ID.eq(id))
        .filter(!call::Model::THREAD_ID.in_sub(threads))
        .exec()
        .await?;
    Ok(())
}

pub(crate) fn recording_not_found(id: Uuid) -> Error {
    Error::not_found("conversations.recording_not_found", "Call `{id}` has no recording.")
        .with_param("id", id)
}

/// Khách sắp bị xoá vĩnh viễn (`BeforeTenantErased`): xoá ở nhà cung cấp thoại mọi bản ghi còn
/// `provider_recording_id` — kernel xoá dòng và file trong nơi lưu của khách nhưng không với tới nhà cung cấp. Bộ nối
/// của nhà cung cấp giữ bản ghi không bật thì báo 503 `conversations.voice_provider_unavailable` trước khi xoá gì: xoá
/// khách dừng, khách vẫn `suspended`, bật bộ nối rồi xoá lại. Chạy lại không sao (xoá lại cái đã xoá vẫn thành công).
pub(crate) async fn erase_provider_copies(
    voice: &[Arc<dyn autoxide_kernel::unstable::voice::VoiceProvider>],
    tenant: &TenantContext,
) -> Result<u64, Error> {
    // Bản vừa commit: mã bản ghi vừa ghi (bản sao trễ chưa có) cũng phải bị xoá ở nhà cung cấp trước khi xoá khách.
    let held: Vec<(Uuid, String, Option<String>)> = tenant
        .db()
        .read_latest()
        .find::<Call>()
        .filter(call::Model::PROVIDER_RECORDING_ID.is_not_null())
        .select((call::Model::ID, call::Model::PROVIDER, call::Model::PROVIDER_RECORDING_ID))
        .all()
        .await?;
    // Kiểm đủ bộ nối trước khi xoá bản nào: không xoá dở dang khi biết trước sẽ dừng.
    let mut pending = Vec::new();
    for (id, name, recording) in held {
        let Some(recording) = recording else { continue };
        let provider = voice
            .iter()
            .find(|found| found.provider() == name)
            .ok_or_else(|| provider_unavailable(&name))?;
        pending.push((id, recording, provider.clone()));
    }
    let count = pending.len() as u64;
    for (id, recording, provider) in pending {
        provider.delete_recording(tenant.id(), &recording).await?;
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Call>()
            .set(call::Model::PROVIDER_RECORDING_ID, None)
            .filter(call::Model::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await?;
    }
    if count > 0 {
        tracing::info!(tenant_id = %tenant.id(), recordings = count, "provider call recordings deleted before tenant erasure");
    }
    Ok(count)
}

/// Đích kiểm quyền của cuộc gọi: nút của nó, chủ là nhân viên nghe máy.
fn call_target(row: &Call) -> OrgTarget {
    OrgTarget::owned(OrgId::from_uuid(row.org_id), row.agent_user_id)
}
